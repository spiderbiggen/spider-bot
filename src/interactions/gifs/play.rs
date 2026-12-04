use super::refresh_gif_cache_for_query;
use crate::cache::{GifCacheReader, GifCacheWriter};
use crate::context::{Context, GamesClientExt, GifContextExt, PopularGamesExt};
use crate::interactions::gifs::{GifError, MAX_AUTOCOMPLETE_RESULTS, get_cached_gif};
use games::{Game, GamesClient, SearchResult};
use klipy::Klipy;
use klipy::models::Format;
use rand::RngExt;
use rustc_hash::FxHashSet;
use rustrict::CensorStr;
use serenity::all::{AutocompleteChoice, CreateAutocompleteResponse};
use std::borrow::Cow;
use std::sync::Arc;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
use url::Url;

static PLAY_FALLBACK: &str = "games";

/// Longest name Discord accepts for a suggestion.
const MAX_CHOICE_CHARS: usize = 100;
/// How many search results are asked for, which is also the most that can be suggested.
const SEARCH_LIMIT: u16 = 25;
/// How many of the most popular games get their GIFs cached ahead of time.
const WARMED_POPULAR_GAMES: usize = 25;
/// How many games of the same name are checked to see whether the service lists a picked game.
const LISTING_CHECK_LIMIT: u16 = 50;
const SERIES_VALUE: &str = "collection:";
const GAME_VALUE: &str = "game:";

/// A game with a name, aliases or GIF search of its own, on top of what the games service knows.
struct GameQuery {
    name: &'static str,
    query: &'static str,
    matches: &'static [&'static str],
}

static GAME_OVERRIDES: &[GameQuery] = &[
    GameQuery {
        name: "Apex Legends",
        query: "apex legends",
        matches: &["apex legends"],
    },
    GameQuery {
        name: "Battlefield",
        query: "battlefield",
        matches: &["battlefield"],
    },
    GameQuery {
        name: "Call of Duty",
        query: "call of duty",
        matches: &["warzone", "cod", "call of duty"],
    },
    GameQuery {
        name: "Chivalry 2",
        query: "chivalry 2",
        matches: &["chivalry 2"],
    },
    GameQuery {
        name: "Halo Infinite",
        query: "halo",
        matches: &["halo infinite"],
    },
    GameQuery {
        name: "League of Legends",
        query: "league of legends",
        matches: &["lol", "league of legends"],
    },
    GameQuery {
        name: "Lethal Company",
        query: "lethal company",
        matches: &["lethal company"],
    },
    GameQuery {
        name: "Overwatch 2",
        query: "overwatch",
        matches: &["overwatch", "ow"],
    },
    GameQuery {
        name: "Phasmophobia",
        query: "phasmophobia",
        matches: &["phasmophobia"],
    },
    GameQuery {
        name: "Rimworld",
        query: "rimworld",
        matches: &["rimworld"],
    },
    GameQuery {
        name: "Sid Meier's Civilization VII",
        query: "sid meier's civilization",
        matches: &[
            "civilization",
            "sid meier's civilization vii",
            "sid meier's civilization 7",
        ],
    },
];

pub struct CommandOutput {
    pub message: String,
    pub gif: Arc<Url>,
}

/// A series or game of the games service, as picked from the suggestions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Series(u32),
    Game(u32),
}

impl Pick {
    /// Reads the value of a suggestion. Anything else, such as a typed name, is not a pick.
    pub fn parse(value: &str) -> Option<Self> {
        let id = |prefix| value.strip_prefix(prefix)?.parse().ok();
        id(SERIES_VALUE)
            .map(Self::Series)
            .or_else(|| id(GAME_VALUE).map(Self::Game))
    }

    /// The value of a suggestion for this pick. Ids of series and games overlap, so it names both.
    fn value(self) -> String {
        match self {
            Self::Series(id) => format!("{SERIES_VALUE}{id}"),
            Self::Game(id) => format!("{GAME_VALUE}{id}"),
        }
    }
}

/// What Discord shows for a suggestion, and what the command receives when it is picked.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Suggestion {
    label: String,
    value: String,
}

impl Suggestion {
    /// A game that the command knows by its name.
    fn named(name: &str) -> Self {
        Self {
            label: name.to_owned(),
            value: name.to_owned(),
        }
    }

    /// A series or game of the service. Only its name is shown, whichever of the two it is.
    fn picked(name: &str, pick: Pick) -> Self {
        Self {
            label: shortened(name, MAX_CHOICE_CHARS),
            value: pick.value(),
        }
    }
}

fn shortened(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        let mut short: String = text.chars().take(max_chars - 1).collect();
        short.push('…');
        short
    }
}

/// Suggests series and games for what was typed so far. See [`suggest`].
pub async fn autocomplete<'a>(
    ctx: Context<'_>,
    partial: &'a str,
) -> CreateAutocompleteResponse<'a> {
    let mut found = Vec::new();
    if let Some(client) = ctx.games_client() {
        // Blank input is answered by the client without a request.
        match client.search(partial.trim(), SEARCH_LIMIT).await {
            Ok(results) => found = results,
            Err(error) => tracing::warn!("Failed to search games: {error}"),
        }
    }

    let choices: Vec<_> = suggest(partial, &ctx.popular_games().get(), &found)
        .into_iter()
        .map(|Suggestion { label, value }| AutocompleteChoice::new(label, value))
        .collect();
    CreateAutocompleteResponse::new().set_choices(choices)
}

/// Lowercases and removes accents, so that typing "pokemon" finds "Pokémon". Both the typed text
/// and the names it is compared with have to be folded.
fn fold(text: &str) -> String {
    text.trim()
        .nfd()
        .filter(|&c| !is_combining_mark(c))
        .flat_map(char::to_lowercase)
        .collect()
}

/// How well a name matches what was typed. The best match comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum MatchQuality {
    Exact,
    Prefix,
    Contains,
}

impl MatchQuality {
    /// Compares a folded `partial` with a folded `name`.
    fn of(partial: &str, name: &str) -> Self {
        if name == partial {
            Self::Exact
        } else if name.starts_with(partial) {
            Self::Prefix
        } else {
            Self::Contains
        }
    }
}

fn built_in_named(name: &str) -> Option<&'static GameQuery> {
    let name = name.to_lowercase();
    GAME_OVERRIDES
        .iter()
        .find(|game| game.name.to_lowercase() == name)
}

/// The built-in and popular games matching `partial`, with the best matches first. Built-in games
/// match by the start of a name or alias, popular games anywhere in their name. Case and accents
/// are ignored. Equally good matches keep that order, which puts the better known games first.
fn local_matches<'a>(partial: &str, popular: &'a [Game]) -> Vec<(&'a str, MatchQuality)> {
    let partial = fold(partial);
    let built_in = GAME_OVERRIDES
        .iter()
        .filter_map(|&GameQuery { name, matches, .. }| {
            matches
                .iter()
                .map(|alias| fold(alias))
                .filter(|alias| alias.starts_with(&partial))
                .map(|alias| MatchQuality::of(&partial, &alias))
                .min()
                .map(|quality| (name, quality))
        });
    let popular = popular
        .iter()
        .map(|game| game.name.as_str())
        .filter(|name| fold(name).contains(&partial))
        .map(|name| (name, MatchQuality::of(&partial, &fold(name))));

    let mut matches: Vec<_> = built_in.chain(popular).collect();
    // Stable, so equally good matches stay in the order they were found.
    matches.sort_by_key(|&(_, quality)| quality);
    matches
}

fn found_suggestion(result: &SearchResult) -> (&str, Suggestion) {
    match result {
        SearchResult::Collection(series) => (
            &series.name,
            Suggestion::picked(&series.name, Pick::Series(series.id)),
        ),
        SearchResult::Game(game) => (
            &game.name,
            // A built-in game keeps its own name and GIF search.
            built_in_named(&game.name).map_or_else(
                || Suggestion::picked(&game.name, Pick::Game(game.id)),
                |built_in| Suggestion::named(built_in.name),
            ),
        ),
    }
}

/// What to suggest for `partial`: the search results in the service's order, preceded by built-in
/// games of which a name or alias was typed in full, since the service doesn't know aliases. Other
/// local matches fill what is left, and are all there is without search results.
///
/// A name is suggested once. A series and a game of the same name search the same GIFs, so only
/// the first is kept.
fn suggest(partial: &str, popular: &[Game], found: &[SearchResult]) -> Vec<Suggestion> {
    let local = local_matches(partial, popular);
    let from_local = |name: &'_ str| {
        let usable = !name.is_empty() && name.chars().count() <= MAX_CHOICE_CHARS;
        usable.then(|| (name.to_lowercase(), Suggestion::named(name)))
    };

    let typed_in_full = local
        .iter()
        .filter(|&&(name, quality)| {
            !found.is_empty() && quality == MatchQuality::Exact && built_in_named(name).is_some()
        })
        .filter_map(|&(name, _)| from_local(name));
    let results = found
        .iter()
        .map(found_suggestion)
        .filter(|(name, _)| !name.is_empty())
        .map(|(name, suggestion)| (name.to_lowercase(), suggestion));
    let rest = local.iter().filter_map(|&(name, _)| from_local(name));

    let mut seen = FxHashSet::default();
    typed_in_full
        .chain(results)
        .chain(rest)
        .filter(|(key, _)| seen.insert(key.clone()))
        .map(|(_, suggestion)| suggestion)
        .take(MAX_AUTOCOMPLETE_RESULTS)
        .collect()
}

/// What `/play` was asked to play.
#[derive(Debug, PartialEq, Eq)]
struct Choice {
    title: String,
    gif_query: Cow<'static, str>,
}

impl Choice {
    /// Something the games service knows by `name`.
    fn from_service(name: String) -> Self {
        Self {
            gif_query: service_gif_query(&name),
            title: name,
        }
    }
}

/// Turns the value of the game option into something to play. The value can be anything someone
/// typed, so a pick is only believed after looking up its id.
async fn resolve(
    input: &str,
    popular: &[Game],
    client: Option<&GamesClient>,
) -> Result<Choice, GifError> {
    let Some(pick) = Pick::parse(input) else {
        return Ok(Choice {
            title: input.to_owned(),
            gif_query: transform_query(input, popular)?,
        });
    };
    let client = client.ok_or(GifError::GamesUnavailable)?;
    match pick {
        Pick::Series(id) => resolve_series(client, id).await,
        Pick::Game(id) => resolve_game(client, id, popular).await,
    }
}

async fn resolve_series(client: &GamesClient, id: u32) -> Result<Choice, GifError> {
    let series = client
        .collection(id)
        .await
        .map_err(|error| unavailable(&error))?
        .ok_or(GifError::UnknownGame)?;
    Ok(Choice::from_service(series.name))
}

async fn resolve_game(client: &GamesClient, id: u32, popular: &[Game]) -> Result<Choice, GifError> {
    let game = client
        .game(id)
        .await
        .map_err(|error| unavailable(&error))?
        .ok_or(GifError::UnknownGame)?;
    // Real names can trip the profanity filter. Those are accepted when the service lists the
    // game, which it doesn't do for adult games, although it does return them by id.
    if transform_query(&game.name, popular).is_err() {
        let listed = client
            .games_named(&game.name, LISTING_CHECK_LIMIT)
            .await
            .map_err(|error| unavailable(&error))?;
        if !listed.iter().any(|other| other.id == id) {
            return Err(GifError::RestrictedQuery(game.name));
        }
    }
    Ok(Choice::from_service(game.name))
}

/// Logs why the games service couldn't be used. Users aren't told, as the error names its address.
fn unavailable(error: &games::Error) -> GifError {
    tracing::warn!("Failed to look up a game: {error}");
    GifError::GamesUnavailable
}

/// The GIF search for the name of a series or game known to the service. Popular games and picked
/// suggestions share it, so that picking a popular game finds the GIFs cached for it.
fn service_gif_query(name: &str) -> Cow<'static, str> {
    // Spaces are kept: Klipy finds nothing for many names joined with underscores.
    built_in_named(name).map_or_else(
        || Cow::Owned(name.to_lowercase()),
        |game| Cow::Borrowed(game.query),
    )
}

pub async fn get_command_output(
    context: &(impl GifContextExt + PopularGamesExt + GamesClientExt),
    mention: &str,
    game: Option<&str>,
) -> Result<CommandOutput, GifError> {
    let (klipy, gif_cache, gif_cache_writer) = context.gif_context();
    let Some(game) = game else {
        return Ok(CommandOutput {
            message: format!("{mention}! Let's play a game!"),
            gif: get_cached_gif(gif_cache, PLAY_FALLBACK)?,
        });
    };
    let popular = context.popular_games().get();
    let choice = resolve(game, &popular, context.games_client()).await?;
    let gif = get_game_gif(klipy, gif_cache, gif_cache_writer, choice.gif_query).await?;
    let message = format!("{mention}! Let's play some {}!", choice.title);
    Ok(CommandOutput { message, gif })
}

async fn get_game_gif(
    klipy: &Klipy<'_>,
    reader: &GifCacheReader,
    writer: &GifCacheWriter,
    query: Cow<'static, str>,
) -> Result<Arc<Url>, GifError> {
    // Cache hit — return immediately without a network call.
    if let Some(gif) = reader.get_random(&*query) {
        return Ok(gif);
    }

    // Cache miss: fetch from the API directly so we can return a result in
    // this request without waiting for the writer task to apply the insert.
    let gifs = klipy.search(&query, None).await?;
    let urls: Box<[Arc<Url>]> = gifs
        .into_iter()
        .filter_map(|gif| gif.into_media(Format::Gif))
        .map(Arc::new)
        .collect();

    if urls.is_empty() {
        return Err(GifError::NoGifs);
    }

    let gif = Arc::clone(&urls[rand::rng().random_range(0..urls.len())]);

    // Fire-and-forget: populate the cache for future requests.
    writer.insert_with_duration(query, urls, crate::consts::LONG_CACHE_LIFETIME);

    Ok(gif)
}

#[tracing::instrument(skip_all)]
pub async fn refresh_play_gifs(klipy: &Klipy<'_>, writer: &GifCacheWriter, popular: &[Game]) {
    refresh_gif_cache_for_query(klipy, writer, PLAY_FALLBACK, None).await;

    for query in warmed_queries(popular) {
        refresh_gif_cache_for_query(klipy, writer, &query, None).await;
    }
}

/// The GIF searches to cache ahead of time: those of the built-in games and of the most popular
/// games, each once.
fn warmed_queries(popular: &[Game]) -> Vec<Cow<'static, str>> {
    let overrides = GAME_OVERRIDES
        .iter()
        .map(|&GameQuery { query, .. }| Cow::Borrowed(query));
    let popular = popular
        .iter()
        .take(WARMED_POPULAR_GAMES)
        .filter_map(|game| transform_query(&game.name, popular).ok());
    let mut seen = FxHashSet::default();
    overrides
        .chain(popular)
        .filter(|query| seen.insert(query.clone()))
        .collect()
}

/// The GIF search for a game. Built-in and popular games are trusted by their exact name. Anything
/// else is free text, which has to pass the profanity filter.
fn transform_query(input: &str, popular: &[Game]) -> Result<Cow<'static, str>, GifError> {
    let built_in = GAME_OVERRIDES
        .iter()
        .find(|GameQuery { name, .. }| name == &input);
    match built_in {
        Some(GameQuery { query, .. }) => Ok(Cow::Borrowed(query)),
        None if popular.iter().any(|game| game.name == input) => Ok(service_gif_query(input)),
        None if input.is_inappropriate() => Err(GifError::RestrictedQuery(input.to_string())),
        None => Ok(Cow::Owned(transform_game_to_gif_query(input))),
    }
}

fn transform_game_to_gif_query(game: &str) -> String {
    game.to_lowercase().replace(' ', "_")
}

#[cfg(test)]
mod tests {
    use super::*;
    use games::Collection;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn game(id: u32, name: &str) -> Game {
        Game {
            id,
            name: name.into(),
        }
    }

    fn collection(id: u32, name: &str) -> SearchResult {
        SearchResult::Collection(Collection {
            id,
            name: name.into(),
        })
    }

    fn found_game(id: u32, name: &str) -> SearchResult {
        SearchResult::Game(game(id, name))
    }

    fn labels(partial: &str, popular: &[Game], found: &[SearchResult]) -> Vec<String> {
        suggest(partial, popular, found)
            .into_iter()
            .map(|suggestion| suggestion.label)
            .collect()
    }

    fn values(partial: &str, found: &[SearchResult]) -> Vec<String> {
        suggest(partial, &[], found)
            .into_iter()
            .map(|suggestion| suggestion.value)
            .collect()
    }

    /// The suggestions when there are no search results.
    fn local_suggestions(partial: &str, popular: &[Game]) -> Vec<String> {
        labels(partial, popular, &[])
    }

    #[test]
    fn built_in_games_match_by_name_and_alias() {
        for partial in ["lol", "league", "cod", "warzone", "ow"] {
            let names = local_suggestions(partial, &[]);
            assert!(!names.is_empty(), "{partial}");
        }
        assert_eq!(local_suggestions("lol", &[]), ["League of Legends"]);
        assert_eq!(local_suggestions("cod", &[]), ["Call of Duty"]);
    }

    #[test]
    fn popular_games_match_anywhere_in_the_name_ignoring_case() {
        let popular = [
            game(1, "Counter-Strike 2"),
            game(2, "Dota 2"),
            game(3, "Apex"),
        ];

        assert_eq!(local_suggestions("strike", &popular), ["Counter-Strike 2"]);
        assert_eq!(
            local_suggestions("2", &popular),
            ["Counter-Strike 2", "Dota 2"]
        );
    }

    #[test]
    fn accents_and_case_are_ignored_when_matching_popular_games() {
        let popular = [
            game(1, "Pokémon Unite"),
            game(2, "Pokemon GO"),
            game(3, "Dota 2"),
        ];

        // Typed without the accent, with it, in capitals and as part of the name.
        for partial in ["pokemon", "pokémon", "POKÉMON", "okemo"] {
            assert_eq!(
                local_suggestions(partial, &popular),
                ["Pokémon Unite", "Pokemon GO"],
                "{partial}"
            );
        }
    }

    #[test]
    fn decomposed_accents_match_too() {
        // "e" followed by a combining acute accent, as some keyboards send it.
        let popular = [game(1, "Pokémon Unite")];

        assert_eq!(local_suggestions("pokemon", &popular), ["Pokémon Unite"]);
        assert_eq!(
            local_suggestions("poke\u{301}mon", &popular),
            ["Pokémon Unite"]
        );
    }

    #[test]
    fn accents_in_what_is_typed_do_not_stop_aliases_from_matching() {
        assert_eq!(local_suggestions("lõl", &[]), ["League of Legends"]);
        assert_eq!(local_suggestions("HALO", &[]), ["Halo Infinite"]);
    }

    #[test]
    fn folding_leaves_other_scripts_alone() {
        let popular = [game(1, "ポケモン"), game(2, "Pokémon")];

        assert_eq!(local_suggestions("ポケ", &popular), ["ポケモン"]);
        assert_eq!(local_suggestions("zzz", &popular), Vec::<String>::new());
    }

    #[test]
    fn typed_text_is_trimmed_and_folded() {
        assert_eq!(fold("  Pokémon  "), "pokemon");
        assert_eq!(fold(""), "");
        // A decomposed accent doesn't count as a character of its own.
        assert_eq!(fold("e\u{301}e").chars().count(), 2);
    }

    #[test]
    fn empty_input_lists_built_in_games_before_popular_ones() {
        let popular = [game(1, "Counter-Strike 2")];

        let names = local_suggestions("", &popular);

        assert_eq!(names.first().map(String::as_str), Some("Apex Legends"));
        assert_eq!(names.last().map(String::as_str), Some("Counter-Strike 2"));
    }

    #[test]
    fn a_popular_game_that_is_also_built_in_is_suggested_once() {
        let popular = [game(1, "overwatch 2"), game(2, "Apex Legends")];

        let names = local_suggestions("", &popular);

        assert_eq!(
            names
                .iter()
                .filter(|n| n.to_lowercase() == "overwatch 2")
                .count(),
            1
        );
        assert_eq!(
            names
                .iter()
                .filter(|n| n.as_str() == "Apex Legends")
                .count(),
            1
        );
    }

    #[test]
    fn suggestions_are_limited_to_what_discord_shows() {
        let popular: Vec<_> = (0..100).map(|i| game(i, &format!("Game {i}"))).collect();

        assert_eq!(
            local_suggestions("", &popular).len(),
            MAX_AUTOCOMPLETE_RESULTS
        );
    }

    #[test]
    fn names_that_are_too_long_are_not_suggested() {
        let long = "x".repeat(MAX_CHOICE_CHARS + 1);
        let exact = "y".repeat(MAX_CHOICE_CHARS);
        let popular = [game(1, &long), game(2, &exact), game(3, "")];

        let names = local_suggestions("", &popular);

        assert!(!names.contains(&long));
        assert!(names.contains(&exact));
        assert!(!names.contains(&String::new()));
    }

    #[test]
    fn local_names_starting_with_the_text_come_before_names_containing_it() {
        let popular = [game(1, "Twitch Dates Pokemon"), game(2, "Pokemon Go")];

        assert_eq!(
            local_suggestions("pokemon", &popular),
            ["Pokemon Go", "Twitch Dates Pokemon"]
        );
    }

    #[test]
    fn an_alias_that_is_typed_in_full_beats_names_that_start_with_it() {
        let popular = [game(1, "Lollipop Chainsaw")];

        assert_eq!(
            local_suggestions("lol", &popular),
            ["League of Legends", "Lollipop Chainsaw"]
        );
    }

    #[test]
    fn search_results_keep_the_order_of_the_service() {
        let popular = [game(1, "Pokémon Go")];
        let found = [
            collection(314, "Pokémon"),
            found_game(2, "Twitch Dates Pokemon"),
            found_game(1, "Pokémon Go"),
        ];

        let suggestions = suggest("pokémon", &popular, &found);

        let pairs: Vec<_> = suggestions
            .iter()
            .map(|s| (s.label.as_str(), s.value.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("Pokémon", "collection:314"),
                ("Twitch Dates Pokemon", "game:2"),
                ("Pokémon Go", "game:1"),
            ]
        );
    }

    #[test]
    fn a_typed_alias_comes_before_the_search_results() {
        let found = [found_game(1, "Lollipop Chainsaw")];

        assert_eq!(
            labels("lol", &[], &found),
            ["League of Legends", "Lollipop Chainsaw"]
        );
    }

    #[test]
    fn partly_typed_aliases_follow_the_search_results() {
        let found = [found_game(1, "Warzoned")];

        assert_eq!(labels("warz", &[], &found), ["Warzoned", "Call of Duty"]);
    }

    #[test]
    fn a_found_built_in_game_is_suggested_by_its_name() {
        let found = [found_game(1, "RIMWORLD")];

        assert_eq!(
            suggest("rimw", &[], &found),
            [Suggestion::named("Rimworld")]
        );
    }

    #[test]
    fn a_name_is_suggested_once_as_whatever_comes_first() {
        let found = [
            found_game(1, "Doom"),
            collection(2, "Quake"),
            collection(1, "DOOM"),
            found_game(3, "quake"),
        ];

        assert_eq!(values("zzz", &found), ["game:1", "collection:2"]);
    }

    #[test]
    fn a_series_named_like_a_typed_built_in_game_is_not_listed_twice() {
        let found = [collection(2, "League of Legends")];

        for partial in ["lol", "league of legends"] {
            assert_eq!(values(partial, &found), ["League of Legends"], "{partial}");
        }
        assert_eq!(values("league", &found), ["collection:2"]);
    }

    #[test]
    fn search_results_are_limited_and_shortened_to_what_discord_accepts() {
        let long = "é".repeat(MAX_CHOICE_CHARS + 20);
        let mut found = vec![
            collection(u32::MAX, &long),
            found_game(1, &format!("{long}!")),
            found_game(2, ""),
        ];
        found.extend((10..60).map(|i| found_game(i, &format!("Game {i}"))));

        let labels = labels("é", &[], &found);

        assert_eq!(labels.len(), MAX_AUTOCOMPLETE_RESULTS);
        assert!(labels[0].ends_with('…'));
        assert_eq!(labels[0].chars().count(), MAX_CHOICE_CHARS);
        assert_eq!(labels[1].chars().count(), MAX_CHOICE_CHARS);
        assert_eq!(labels[2], "Game 10");
    }

    #[test]
    fn picks_are_read_back_from_their_values() {
        for pick in [Pick::Series(314), Pick::Game(u32::MAX)] {
            assert_eq!(Pick::parse(&pick.value()), Some(pick));
        }
        for input in ["314", "game:", "game:abc", "game:-1", "Doom", "series:1"] {
            assert_eq!(Pick::parse(input), None, "{input}");
        }
    }

    #[test]
    fn service_names_are_searched_with_spaces() {
        assert_eq!(service_gif_query("Grand Theft Auto"), "grand theft auto");
        assert_eq!(service_gif_query("overwatch 2"), "overwatch");
    }

    /// A games service that answers one request with each of `responses`, in order.
    async fn service(responses: Vec<(&'static str, String)>) -> GamesClient {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        tokio::spawn(async move {
            for (status, body) in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let read = socket.read(&mut buf).await.unwrap();
                assert!(read > 0);
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });
        GamesClient::new(url).unwrap()
    }

    /// A name the profanity filter refuses.
    const FLAGGED: &str = "Mass Effect: Andromeda cum laude";

    fn ok(body: impl Into<String>) -> (&'static str, String) {
        ("200 OK", body.into())
    }

    fn failure(status: &'static str) -> (&'static str, String) {
        (status, String::new())
    }

    fn flagged_game() -> (&'static str, String) {
        ok(format!(r#"{{"id":7,"name":"{FLAGGED}"}}"#))
    }

    const SERIES: &str = r#"{"id":314,"name":"Pokémon","game_count":3}"#;

    #[tokio::test]
    async fn a_picked_series_is_played_by_its_name() {
        let client = service(vec![ok(SERIES)]).await;

        let choice = resolve("collection:314", &[], Some(&client)).await.unwrap();

        assert_eq!(choice.title, "Pokémon");
        assert_eq!(choice.gif_query, "pokémon");
    }

    #[tokio::test]
    async fn a_listed_game_is_trusted_despite_the_filter() {
        assert!(FLAGGED.is_inappropriate());
        let listing = format!(r#"{{"games":[{{"id":7,"name":"{FLAGGED}"}}]}}"#);
        let client = service(vec![flagged_game(), ok(listing)]).await;

        let choice = resolve("game:7", &[], Some(&client)).await.unwrap();

        assert_eq!(choice.title, FLAGGED);
    }

    #[tokio::test]
    async fn a_flagged_game_that_is_not_listed_is_refused() {
        let client = service(vec![flagged_game(), ok(r#"{"games":[]}"#)]).await;

        let error = resolve("game:7", &[], Some(&client)).await.unwrap_err();

        assert!(matches!(error, GifError::RestrictedQuery(_)), "{error:?}");
    }

    #[tokio::test]
    async fn picks_that_cannot_be_looked_up_are_not_played() {
        for input in ["game:1", "collection:1"] {
            let client = service(vec![failure("404 Not Found")]).await;
            let error = resolve(input, &[], Some(&client)).await.unwrap_err();
            assert!(matches!(error, GifError::UnknownGame), "{error:?}");

            let client = service(vec![failure("500 Internal Server Error")]).await;
            let error = resolve(input, &[], Some(&client)).await.unwrap_err();
            assert!(matches!(error, GifError::GamesUnavailable), "{error:?}");

            let error = resolve(input, &[], None).await.unwrap_err();
            assert!(matches!(error, GifError::GamesUnavailable), "{error:?}");
        }
    }

    #[tokio::test]
    async fn typed_names_need_no_service() {
        let choice = resolve("Some Game", &[], None).await.unwrap();

        assert_eq!(choice.title, "Some Game");
        assert_eq!(choice.gif_query, "some_game");
    }

    #[test]
    fn built_in_games_use_their_own_gif_search() {
        assert_eq!(transform_query("Halo Infinite", &[]).unwrap(), "halo");
        // Even when the games service has the same game, the built-in search wins.
        let popular = [game(1, "Halo Infinite")];
        assert_eq!(transform_query("Halo Infinite", &popular).unwrap(), "halo");
    }

    #[test]
    fn popular_games_are_trusted_and_use_their_name() {
        // A profanity false positive that would be refused as free text.
        let name = "Mass Effect: Andromeda cum laude";
        assert!(name.is_inappropriate());
        assert!(transform_query(name, &[]).is_err());

        let popular = [game(1, name)];
        assert_eq!(
            transform_query(name, &popular).unwrap(),
            "mass effect: andromeda cum laude"
        );
    }

    #[test]
    fn free_text_still_goes_through_the_filter() {
        let popular = [game(1, "Dota 2")];

        assert_eq!(transform_query("Some Game", &popular).unwrap(), "some_game");
        // Only an exact name is trusted.
        assert_eq!(transform_query("dota 2", &popular).unwrap(), "dota_2");
        assert!(matches!(
            transform_query("fuck", &popular),
            Err(GifError::RestrictedQuery(_))
        ));
    }

    #[test]
    fn picking_a_popular_game_searches_what_was_warmed() {
        let popular = [game(1, "Grand Theft Auto V")];

        let warmed = warmed_queries(&popular);

        assert!(warmed.contains(&service_gif_query("Grand Theft Auto V")));
    }

    #[test]
    fn warmed_queries_are_unique_and_limited() {
        let mut popular: Vec<_> = (0..100).map(|i| game(i, &format!("Game {i}"))).collect();
        popular.insert(0, game(1000, "Overwatch 2"));
        popular.insert(1, game(1001, "Game 3"));

        let queries = warmed_queries(&popular);

        // The built-in search for Overwatch 2 is used once and the repeated Game 3 is dropped,
        // which leaves two of the warmed popular games unused.
        assert_eq!(queries.iter().filter(|q| *q == "overwatch").count(), 1);
        assert_eq!(queries.iter().filter(|q| *q == "game 3").count(), 1);
        assert_eq!(
            queries.len(),
            GAME_OVERRIDES.len() + WARMED_POPULAR_GAMES - 2
        );
    }

    #[test]
    fn warmed_queries_without_popular_games_are_the_built_in_ones() {
        assert_eq!(warmed_queries(&[]).len(), GAME_OVERRIDES.len());
    }
}
