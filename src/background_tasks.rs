use std::sync::Arc;
use std::time::Duration;

use jiff::{Timestamp as JiffTimestamp, ToSpan};
use klipy::Klipy;
use serenity::Client as Serenity;
use serenity::all::{
    CacheHttp, CreateEmbed, CreateEmbedFooter, CreateMessage, Message, Timestamp, UserId,
};
use serenity::cache::Cache;
use serenity::http::Http;
use serenity::model::id::GuildId;
use serenity::model::prelude::ChannelId;
use tokio::sync::mpsc::{Receiver, channel};
use tokio::time::{Instant, Interval, interval_at};
use tracing::instrument;

use db::BotDatabase;
use domain::{Download, DownloadCollection, Subscribed, Subscriber, TmdbEpisodes};

use crate::cache::GifCacheWriter;
use crate::consts::SHORT_CACHE_LIFETIME;
use crate::interactions::gifs;

fn interval_at_previous_period(period: Duration) -> anyhow::Result<Interval> {
    anyhow::ensure!(
        !period.is_zero() && period.subsec_nanos() == 0,
        "interval period must be a positive whole number of seconds"
    );
    let start = Instant::now();
    let seconds = u64::try_from(JiffTimestamp::now().as_second())?;
    let offset = Duration::from_secs(seconds % period.as_secs());
    let best_effort_start = start.checked_sub(offset).unwrap_or(start);
    Ok(interval_at(best_effort_start, period))
}

pub(crate) fn start_gif_updater(
    klipy: Klipy<'static>,
    gif_cache_writer: GifCacheWriter,
) -> anyhow::Result<()> {
    let mut interval = interval_at_previous_period(Duration::try_from(6.hours())?)?;
    tokio::spawn(async move {
        loop {
            interval.tick().await;
            gifs::refresh_global_gif_cache(&klipy, &gif_cache_writer).await;
        }
    });
    Ok(())
}

/// Launch periodic trim of the GIF cache.
///
/// ### Arguments
///
/// - `gif_cache_writer` - the cache writer handle
pub(crate) fn start_cache_trim(gif_cache_writer: GifCacheWriter) {
    let mut interval = tokio::time::interval(SHORT_CACHE_LIFETIME);
    tokio::spawn(async move {
        loop {
            interval.tick().await;
            gif_cache_writer.trim();
        }
    });
}

#[derive(Clone)]
pub(crate) struct DiscordApi(Arc<Http>, Arc<Cache>);

impl From<&Serenity> for DiscordApi {
    fn from(value: &Serenity) -> Self {
        Self(Arc::clone(&value.http), Arc::clone(&value.cache))
    }
}

impl DiscordApi {
    /// Subscribe to announcements of new anime episodes from the anime api.
    ///
    /// ### Arguments
    ///
    /// - `db` - the database connection
    /// - `url` - the base url of the anime api
    pub(crate) fn publish_anime_updates(self, db: BotDatabase, url: &'static str) {
        let (tx, rx) = channel(16);

        tokio::spawn(otaku::subscribe(url, db, tx));
        tokio::spawn(self.embed_sender(rx));
    }

    async fn embed_sender(self, mut rx: Receiver<Subscribed<DownloadCollection>>) {
        while let Some(message) = rx.recv().await {
            self.process_downloads_subscription(message).await;
        }
    }

    #[instrument(skip_all, fields(title))]
    async fn process_downloads_subscription(&self, message: Subscribed<DownloadCollection>) {
        let embed = match build_embed(message.content) {
            Ok(embed) => embed,
            Err(err) => {
                tracing::error!("Failed to create timestamp, {err}");
                return;
            }
        };

        let channel_ids = channel_ids(&message.subscribers);
        tracing::info!("Notifying {} channels", channel_ids.len());
        for channel_id in channel_ids {
            if let Err(err) = channel_id.send_embed(&self.0, embed.clone()).await {
                tracing::error!(
                    channel_id = channel_id.format(&self.1),
                    "Failed to send embed, {err}",
                );
            }
        }
    }
}

#[derive(Debug, Copy, Clone)]
enum MessageChannelId {
    User(UserId),
    Guild(GuildId, ChannelId),
}

impl MessageChannelId {
    async fn send_message(
        self,
        cache_http: impl CacheHttp,
        builder: CreateMessage<'_>,
    ) -> Result<Message, serenity::Error> {
        match self {
            MessageChannelId::User(id) => id.direct_message(&cache_http, builder).await,
            MessageChannelId::Guild(_guild_id, channel_id) => {
                builder.execute(cache_http.http(), channel_id.into()).await
            }
        }
    }

    async fn send_embed(
        self,
        cache_http: impl CacheHttp,
        embed: CreateEmbed<'_>,
    ) -> Result<Message, serenity::Error> {
        self.send_message(cache_http, CreateMessage::new().embed(embed))
            .await
    }

    fn format(self, cache: &Cache) -> String {
        match self {
            MessageChannelId::User(id) => id.to_string(),
            MessageChannelId::Guild(guild_id, channel_id) => {
                let Some(guild) = cache.guild(guild_id) else {
                    return format!("{guild_id} #{channel_id}");
                };
                let Some(channel) = guild.channels.get(&channel_id) else {
                    return format!("{} #{channel_id}", guild.name);
                };
                format!("{} #{}", guild.name, channel.base.name)
            }
        }
    }
}

// Discord's embed limits, in characters.
const MAX_TITLE_CHARS: usize = 256;
const MAX_FOOTER_CHARS: usize = 2048;
const MAX_FIELDS: usize = 25;
/// Longest episode name shown, well within Discord's limit for descriptions.
const MAX_EPISODE_NAME_CHARS: usize = 200;

fn build_embed(
    collection: DownloadCollection,
) -> Result<CreateEmbed<'static>, serenity::model::timestamp::InvalidTimestamp> {
    let timestamp = Timestamp::from_millis(collection.created_at.as_millisecond())?;
    let numbering = collection.numbering().to_string();
    let show = collection.show;
    // The show name is cleaner than the release title, but only exists when the title was matched.
    let name = show
        .as_ref()
        .map(|show| show.name.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or(&collection.title)
        .to_owned();
    let title = embed_title(&name, &numbering);
    tracing::Span::current().record("title", &title);

    let mut embed = CreateEmbed::new().title(title).timestamp(timestamp).fields(
        download_fields(collection.downloads)
            .into_iter()
            .take(MAX_FIELDS),
    );

    let mut season_poster_url = None;
    if let Some(tmdb) = collection.tmdb {
        season_poster_url = tmdb.season.poster_url;
        if let TmdbEpisodes::Episode {
            name: Some(episode_name),
            ..
        } = tmdb.episodes
        {
            let episode_name = truncate(&episode_name, MAX_EPISODE_NAME_CHARS);
            embed = embed.description(format!("**{}**", escape_markdown(&episode_name)));
        }
    }
    let show_poster_url = show.as_ref().and_then(|show| show.poster_url.clone());
    if let Some(poster_url) = season_poster_url.or(show_poster_url) {
        embed = embed.thumbnail(poster_url, None);
    }

    if let Some(show) = show {
        let names = alternative_names(&name, &collection.title, &show);
        if !names.is_empty() {
            let footer = fit(&names.join(" · "), MAX_FOOTER_CHARS);
            embed = embed.footer(CreateEmbedFooter::new(footer));
        }
        if let Some(backdrop_url) = show.backdrop_url {
            embed = embed.image(backdrop_url, None);
        }
    }
    Ok(embed)
}

/// Joins the name and numbering, shortening the name first so the numbering stays readable.
fn embed_title(name: &str, numbering: &str) -> String {
    // One character is needed for the space in between.
    let name_room = MAX_TITLE_CHARS.saturating_sub(numbering.chars().count() + 1);
    let name = fit(name, name_room.max(1));
    // The numbering contains free text from the release, so it can be too long on its own.
    fit(&format!("{name} {numbering}"), MAX_TITLE_CHARS)
}

/// The other names of a show (release title, romaji, original), without repeating the displayed
/// `name` or each other.
fn alternative_names<'a>(
    name: &str,
    release_title: &'a str,
    show: &'a domain::Show,
) -> Vec<&'a str> {
    let candidates = [
        Some(release_title),
        show.romaji_name.as_deref(),
        show.original_name.as_deref(),
    ];
    let mut names: Vec<&str> = Vec::new();
    for candidate in candidates.into_iter().flatten().map(str::trim) {
        let is_new = |other: &str| !other.eq_ignore_ascii_case(candidate);
        if !candidate.is_empty() && is_new(name) && names.iter().all(|other| is_new(other)) {
            names.push(candidate);
        }
    }
    names
}

/// Returns the text unchanged when it has at most `max_chars` characters, and truncates it
/// otherwise.
fn fit(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        truncate(text, max_chars)
    }
}

/// Collapses whitespace and cuts the text to `max_chars` (at least 1) on a word boundary.
fn truncate(text: &str, max_chars: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= max_chars {
        return text;
    }
    // Room for the ellipsis, so the result never exceeds the limit.
    let end = text
        .char_indices()
        .nth(max_chars - 1)
        .map_or(text.len(), |(index, _)| index);
    let cut = &text[..end];
    // Prefer ending at a word boundary, unless that would throw away most of the text.
    let cut = match cut.rfind(' ') {
        Some(space) if space >= end / 2 => &cut[..space],
        _ => cut,
    };
    format!(
        "{}…",
        cut.trim_end_matches(|c: char| c.is_whitespace() || ",.;:-".contains(c))
    )
}

/// Escapes the characters Discord would read as formatting, links or mentions.
fn escape_markdown(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if r"\*_~`|[]<>".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

fn download_fields<I>(downloads: I) -> impl IntoIterator<Item = (String, String, bool)>
where
    I: IntoIterator<Item = Download>,
{
    downloads.into_iter().map(|download| {
        (
            format!("{}p", download.resolution),
            format!(
                "[torrent]({})\n[comments]({})",
                download.torrent, download.comments
            ),
            true,
        )
    })
}

fn channel_ids(subscribers: &[Subscriber]) -> impl ExactSizeIterator<Item = MessageChannelId> + '_ {
    subscribers.iter().map(|&s| match s {
        Subscriber::User(id) => MessageChannelId::User(UserId::new(id.get())),
        Subscriber::Channel {
            guild_id,
            channel_id,
        } => MessageChannelId::Guild(
            GuildId::new(guild_id.get()),
            ChannelId::new(channel_id.get()),
        ),
    })
}

#[cfg(test)]
mod embed_tests {
    use super::*;
    use domain::{DownloadVariant, Episode, Show, TmdbMatch, TmdbSeason};
    use serde_json::Value;

    fn collection(show: Option<Show>) -> DownloadCollection {
        DownloadCollection {
            title: "Release Title S2".into(),
            variant: DownloadVariant::Episode(Episode {
                number: 7,
                decimal: None,
                version: None,
                extra: None,
            }),
            created_at: "2026-11-20T16:02:24Z".parse().unwrap(),
            updated_at: "2026-11-20T16:02:28Z".parse().unwrap(),
            downloads: vec![Download {
                published_date: "2026-11-20T16:02:28Z".parse().unwrap(),
                resolution: 1080,
                comments: "https://nyaa.si/view/1".into(),
                torrent: "https://nyaa.si/download/1.torrent".into(),
                file_name: "f".into(),
            }],
            show,
            tmdb: None,
        }
    }

    fn show() -> Show {
        Show {
            tmdb_id: 1,
            tvdb_id: None,
            name: "Show Name".into(),
            romaji_name: None,
            original_name: None,
            poster_url: Some("https://p/x.jpg".into()),
            backdrop_url: Some("https://b/x.jpg".into()),
        }
    }

    fn embed(show: Option<Show>) -> Value {
        serde_json::to_value(build_embed(collection(show)).unwrap()).unwrap()
    }

    #[test]
    fn without_show_or_tmdb_uses_release_title_and_no_extras() {
        let embed = embed(None);
        assert_eq!(embed["title"], "Release Title S2 [Ep 7]");
        assert_eq!(embed["fields"][0]["name"], "1080p");
        for key in ["description", "image", "thumbnail", "footer"] {
            assert!(embed.get(key).is_none(), "{key}");
        }
    }

    #[test]
    fn with_show_adds_name_thumbnail_and_image() {
        let embed = embed(Some(show()));
        assert_eq!(embed["title"], "Show Name [Ep 7]");
        assert_eq!(embed["thumbnail"]["url"], "https://p/x.jpg");
        assert_eq!(embed["image"]["url"], "https://b/x.jpg");
        // Only the release title differs from the show name here.
        assert_eq!(embed["footer"]["text"], "Release Title S2");
    }

    #[test]
    fn footer_lists_distinct_alternative_names() {
        let embed = embed(Some(Show {
            romaji_name: Some("Romaji Name".into()),
            original_name: Some("オリジナル".into()),
            ..show()
        }));
        assert_eq!(
            embed["footer"]["text"],
            "Release Title S2 · Romaji Name · オリジナル"
        );
    }

    #[test]
    fn footer_skips_names_equal_to_the_name_or_each_other() {
        let embed = embed(Some(Show {
            romaji_name: Some("show name".into()),
            original_name: Some("Release title s2".into()),
            ..show()
        }));
        // The romaji equals the name and the original equals the release title.
        assert_eq!(embed["footer"]["text"], "Release Title S2");
    }

    #[test]
    fn partial_show_only_adds_what_is_present() {
        let embed = embed(Some(Show {
            poster_url: None,
            ..show()
        }));
        assert!(embed.get("thumbnail").is_none());
        assert_eq!(embed["image"]["url"], "https://b/x.jpg");
    }

    #[test]
    fn blank_show_name_falls_back_to_release_title() {
        let embed = embed(Some(Show {
            name: "  ".into(),
            ..show()
        }));
        assert_eq!(embed["title"], "Release Title S2 [Ep 7]");
    }

    const SEASON_POSTER: &str = "https://p/season.jpg";

    fn episode_tmdb(season: u32, number: u32, name: Option<&str>) -> TmdbMatch {
        TmdbMatch {
            season: TmdbSeason {
                number: season,
                poster_url: Some(SEASON_POSTER.into()),
            },
            episodes: TmdbEpisodes::Episode {
                number,
                name: name.map(Into::into),
            },
        }
    }

    fn to_json(collection: DownloadCollection) -> Value {
        serde_json::to_value(build_embed(collection).unwrap()).unwrap()
    }

    fn chars(value: &Value) -> usize {
        value.as_str().unwrap().chars().count()
    }

    #[test]
    fn single_episode_with_every_field() {
        let embed = to_json(DownloadCollection {
            variant: DownloadVariant::Episode(Episode {
                number: 9,
                decimal: Some(5),
                version: Some(2),
                extra: Some("END".into()),
            }),
            tmdb: Some(episode_tmdb(2, 9, Some("Episode title"))),
            ..collection(Some(Show {
                tvdb_id: Some(424_242),
                romaji_name: Some("Romaji Name".into()),
                original_name: Some("オリジナル".into()),
                ..show()
            }))
        });
        assert_eq!(embed["title"], "Show Name [S2 Ep 9.5v2END]");
        assert_eq!(embed["description"], "**Episode title**");
        assert_eq!(embed["thumbnail"]["url"], SEASON_POSTER);
        assert_eq!(embed["image"]["url"], "https://b/x.jpg");
        assert_eq!(
            embed["footer"]["text"],
            "Release Title S2 · Romaji Name · オリジナル"
        );
    }

    #[test]
    fn tmdb_numbering_replaces_the_release_numbering() {
        let embed = to_json(DownloadCollection {
            tmdb: Some(episode_tmdb(1, 38, None)),
            ..collection(Some(show()))
        });
        assert_eq!(embed["title"], "Show Name [S1 Ep 38]");
        // The release's own season stays visible through its title.
        assert_eq!(embed["footer"]["text"], "Release Title S2");
    }

    #[test]
    fn season_with_only_a_number_falls_back_to_the_show_poster() {
        let mut tmdb = episode_tmdb(2, 7, Some("Episode title"));
        tmdb.season.poster_url = None;
        let embed = to_json(DownloadCollection {
            tmdb: Some(tmdb),
            ..collection(Some(show()))
        });
        assert_eq!(embed["title"], "Show Name [S2 Ep 7]");
        assert_eq!(embed["thumbnail"]["url"], "https://p/x.jpg");
    }

    #[test]
    fn episode_without_a_name_has_no_description() {
        let embed = to_json(DownloadCollection {
            tmdb: Some(episode_tmdb(2, 7, None)),
            ..collection(Some(show()))
        });
        assert_eq!(embed["title"], "Show Name [S2 Ep 7]");
        assert!(embed.get("description").is_none());
    }

    #[test]
    fn batch_shows_the_tmdb_range() {
        let embed = to_json(DownloadCollection {
            variant: DownloadVariant::Batch(1..=12),
            tmdb: Some(TmdbMatch {
                season: TmdbSeason {
                    number: 3,
                    poster_url: None,
                },
                episodes: TmdbEpisodes::Batch(13..=24),
            }),
            ..collection(Some(show()))
        });
        assert_eq!(embed["title"], "Show Name [S3 Batch (13-24)]");
        assert!(embed.get("description").is_none());
    }

    #[test]
    fn movie_has_no_numbering_or_description() {
        let embed = to_json(DownloadCollection {
            variant: DownloadVariant::Movie,
            ..collection(Some(show()))
        });
        assert_eq!(embed["title"], "Show Name [Movie]");
        assert!(embed.get("description").is_none());
        assert_eq!(embed["thumbnail"]["url"], "https://p/x.jpg");
    }

    #[test]
    fn without_tmdb_the_release_numbering_is_kept() {
        let embed = embed(Some(show()));
        assert_eq!(embed["title"], "Show Name [Ep 7]");
        assert_eq!(embed["thumbnail"]["url"], "https://p/x.jpg");
        assert!(embed.get("description").is_none());
    }

    #[test]
    fn tmdb_without_show_still_adds_numbering_name_and_poster() {
        let embed = to_json(DownloadCollection {
            tmdb: Some(episode_tmdb(2, 19, Some("Episode title"))),
            ..collection(None)
        });
        assert_eq!(embed["title"], "Release Title S2 [S2 Ep 19]");
        assert_eq!(embed["description"], "**Episode title**");
        assert_eq!(embed["thumbnail"]["url"], SEASON_POSTER);
        assert!(embed.get("image").is_none());
        assert!(embed.get("footer").is_none());
    }

    #[test]
    fn tmdb_numbering_keeps_decimal_version_and_extra() {
        let embed = to_json(DownloadCollection {
            variant: DownloadVariant::Episode(Episode {
                number: 10,
                decimal: Some(5),
                version: Some(2),
                extra: Some("END".into()),
            }),
            tmdb: Some(episode_tmdb(2, 22, None)),
            ..collection(None)
        });
        assert_eq!(embed["title"], "Release Title S2 [S2 Ep 22.5v2END]");
    }

    #[test]
    fn episode_name_markdown_is_escaped() {
        let embed = to_json(DownloadCollection {
            tmdb: Some(episode_tmdb(1, 1, Some("**a**_b\\ [c](d) <@1>\n`e`"))),
            ..collection(None)
        });
        assert_eq!(
            embed["description"],
            r"**\*\*a\*\*\_b\\ \[c\](d) \<@1\> \`e\`**"
        );
    }

    #[test]
    fn long_non_ascii_text_stays_within_the_limits() {
        let long = "長い題名🎬".repeat(1000);
        let embed = to_json(DownloadCollection {
            title: long.clone(),
            tmdb: Some(episode_tmdb(2, 19, Some(&long))),
            ..collection(Some(Show {
                name: long.clone(),
                romaji_name: Some(format!("romaji {long}")),
                ..show()
            }))
        });
        assert_eq!(chars(&embed["title"]), MAX_TITLE_CHARS);
        let title = embed["title"].as_str().unwrap();
        assert!(title.ends_with("… [S2 Ep 19]"), "{title}");
        // The truncated name and the bold markers around it.
        assert_eq!(chars(&embed["description"]), MAX_EPISODE_NAME_CHARS + 4);
        assert_eq!(chars(&embed["footer"]["text"]), MAX_FOOTER_CHARS);
    }

    #[test]
    fn oversized_release_extra_cannot_overflow_the_title() {
        let embed = to_json(DownloadCollection {
            variant: DownloadVariant::Episode(Episode {
                number: 1,
                decimal: None,
                version: None,
                extra: Some("é".repeat(500)),
            }),
            ..collection(None)
        });
        assert!(chars(&embed["title"]) <= MAX_TITLE_CHARS);
    }

    #[test]
    fn no_more_fields_than_discord_allows() {
        let mut many = collection(None);
        many.downloads = vec![many.downloads[0].clone(); 30];
        assert_eq!(
            to_json(many)["fields"].as_array().unwrap().len(),
            MAX_FIELDS
        );
    }

    #[test]
    fn short_text_is_kept_and_whitespace_collapsed() {
        assert_eq!(truncate("one\n\ntwo   three", 20), "one two three");
        let exact = "a".repeat(20);
        assert_eq!(truncate(&exact, 20), exact);
    }

    #[test]
    fn long_text_is_cut_at_a_word_boundary() {
        let result = truncate(&"word ".repeat(40), 120);
        assert!(result.ends_with("word…"), "{result}");
        assert!(result.chars().count() <= 120);
    }

    #[test]
    fn long_text_without_spaces_and_multibyte_is_cut_safely() {
        let result = truncate(&"é".repeat(300), 120);
        assert_eq!(result.chars().count(), 120);
        assert!(result.ends_with('…'));
    }
}
