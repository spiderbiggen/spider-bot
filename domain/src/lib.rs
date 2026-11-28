use jiff::Timestamp;
use std::fmt::Display;
use std::num::NonZeroU64;
use std::ops::RangeInclusive;

#[derive(Debug, Clone, PartialEq)]
pub struct Episode {
    pub number: u32,
    pub decimal: Option<u32>,
    pub version: Option<u32>,
    pub extra: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Download {
    pub published_date: Timestamp,
    pub resolution: u16,
    pub comments: String,
    pub torrent: String,
    pub file_name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DownloadCollection {
    pub title: String,
    pub variant: DownloadVariant,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub downloads: Vec<Download>,
    /// The show these downloads belong to, when the service could match the title.
    pub show: Option<Show>,
    /// Where the release is on TMDB, when the service could tell. It can change between reads, so
    /// it must not be used to identify a release.
    pub tmdb: Option<TmdbMatch>,
}

impl DownloadCollection {
    /// The bracketed numbering to show: TMDB's season and episodes when there is a match for this
    /// kind of release, and the release's own numbering otherwise.
    #[must_use]
    pub fn numbering(&self) -> String {
        let Some(TmdbMatch { season, episodes }) = &self.tmdb else {
            return self.variant.to_string();
        };
        let season = Some(season.number);
        match (&self.variant, episodes) {
            (DownloadVariant::Episode(release), TmdbEpisodes::Episode { number, .. }) => {
                episode_label(season, *number, release)
            }
            (DownloadVariant::Batch(_), TmdbEpisodes::Batch(range)) => batch_label(season, range),
            _ => self.variant.to_string(),
        }
    }
}

/// A release's position on TMDB, whose numbering can differ from the release's own.
#[derive(Debug, Clone, PartialEq)]
pub struct TmdbMatch {
    pub season: TmdbSeason,
    pub episodes: TmdbEpisodes,
}

impl TmdbMatch {
    /// The episode's title, when this matches a single episode that has one.
    #[must_use]
    pub fn episode_name(&self) -> Option<&str> {
        match &self.episodes {
            TmdbEpisodes::Episode { name, .. } => name.as_deref(),
            TmdbEpisodes::Batch(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TmdbSeason {
    pub number: u32,
    pub poster_url: Option<String>,
}

/// Episodes numbered within their TMDB season.
#[derive(Debug, Clone, PartialEq)]
pub enum TmdbEpisodes {
    Episode { number: u32, name: Option<String> },
    Batch(RangeInclusive<u32>),
}

/// Show metadata the anime service matched to a release title.
#[derive(Debug, Clone, PartialEq)]
pub struct Show {
    pub tmdb_id: u32,
    pub tvdb_id: Option<u32>,
    pub name: String,
    /// The name romanized, when the service knows it.
    pub romaji_name: Option<String>,
    /// The name in the original language, when the service knows it.
    pub original_name: Option<String>,
    pub poster_url: Option<String>,
    pub backdrop_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DownloadVariant {
    Batch(RangeInclusive<u32>),
    Episode(Episode),
    Movie,
}

impl Display for DownloadVariant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DownloadVariant::Batch(range) => f.write_str(&batch_label(None, range)),
            DownloadVariant::Episode(episode) => {
                f.write_str(&episode_label(None, episode.number, episode))
            }
            DownloadVariant::Movie => f.write_str("[Movie]"),
        }
    }
}

/// The decimal, version and extra always come from the release, while `number` can be the
/// release's own or TMDB's.
fn episode_label(season: Option<u32>, number: u32, release: &Episode) -> String {
    let season = season_prefix(season);
    let decimal = release.decimal.map(|decimal| format!(".{decimal}"));
    let version = release.version.map(|version| format!("v{version}"));
    format!(
        "[{season}Ep {number}{}{}{}]",
        decimal.unwrap_or_default(),
        version.unwrap_or_default(),
        release.extra.as_deref().unwrap_or_default()
    )
}

fn batch_label(season: Option<u32>, range: &RangeInclusive<u32>) -> String {
    let season = season_prefix(season);
    format!("[{season}Batch ({}-{})]", range.start(), range.end())
}

fn season_prefix(season: Option<u32>) -> String {
    season.map_or_default(|season| format!("S{season} "))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Subscribed<T: Clone + PartialEq> {
    pub content: T,
    pub subscribers: Vec<Subscriber>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Subscriber {
    User(NonZeroU64),
    Channel {
        channel_id: NonZeroU64,
        guild_id: NonZeroU64,
    },
}

pub struct UserBalance {
    pub user_id: u64,
    pub balance: i64,
}
