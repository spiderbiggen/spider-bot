use super::refresh_gif_cache_for_query;
use crate::cache::{GifCacheReader, GifCacheWriter};
use crate::context::{Context, GamesClientExt, GifContextExt, PopularGamesExt};
use crate::interactions::gifs::{GifError, MAX_AUTOCOMPLETE_RESULTS, get_cached_gif};
use games::Game;
use klipy::Klipy;
use klipy::models::Format;
use rand::RngExt;
use rustc_hash::FxHashSet;
use rustrict::CensorStr;
use serenity::all::{AutocompleteChoice, CreateAutocompleteResponse};
use std::borrow::Cow;
use std::fmt::Write;
use std::sync::Arc;
use url::Url;

static PLAY_FALLBACK: &str = "games";

/// Longest name Discord accepts for a suggestion.
const MAX_CHOICE_CHARS: usize = 100;
/// Searching the games service needs a few characters to be useful and fast. Shorter input is
/// answered from what is already known.
const MIN_SEARCH_CHARS: usize = 3;
/// The size of a page of search results, which is also the most that can be suggested.
const SEARCH_LIMIT: u16 = 25;
/// How many of the most popular games get their GIFs cached ahead of time.
const WARMED_POPULAR_GAMES: usize = 25;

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

/// Suggests games: the built-in ones that match first, then popular ones, and finally whatever
/// the games service finds for what was typed so far.
pub async fn autocomplete<'a>(
    ctx: Context<'_>,
    partial: &'a str,
) -> CreateAutocompleteResponse<'a> {
    let partial_lower = partial.trim().to_lowercase();
    let mut names = local_suggestions(&partial_lower, &ctx.popular_games().get());

    if names.len() < MAX_AUTOCOMPLETE_RESULTS
        && partial_lower.chars().count() >= MIN_SEARCH_CHARS
        && let Some(client) = ctx.games_client()
    {
        match client.search(partial.trim(), SEARCH_LIMIT).await {
            Ok(found) => names = merge_suggestions(names, found),
            Err(error) => tracing::warn!("Failed to search games: {error}"),
        }
    }

    let choices: Vec<_> = names
        .into_iter()
        .map(|name| AutocompleteChoice::new(name.clone(), name))
        .collect();
    CreateAutocompleteResponse::new().set_choices(choices)
}

/// Suggestions that need no request: built-in games matching by name or alias, then popular games
/// whose name contains `partial_lower`.
fn local_suggestions(partial_lower: &str, popular: &[Game]) -> Vec<String> {
    let overrides = GAME_OVERRIDES
        .iter()
        .filter(|GameQuery { matches, .. }| matches.iter().any(|s| s.starts_with(partial_lower)))
        .map(|&GameQuery { name, .. }| name.to_owned());
    let popular = popular
        .iter()
        .filter(|game| game.name.to_lowercase().contains(partial_lower))
        .map(|game| game.name.clone());
    unique_choices(overrides.chain(popular))
}

/// Appends the games the service found to `names`.
fn merge_suggestions(names: Vec<String>, found: Vec<Game>) -> Vec<String> {
    unique_choices(
        names
            .into_iter()
            .chain(found.into_iter().map(|game| game.name)),
    )
}

/// Keeps the names that Discord accepts as a suggestion, without repeating a name that only
/// differs in case, up to the number of suggestions Discord shows.
fn unique_choices(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut seen = FxHashSet::default();
    names
        .filter(|name| !name.is_empty() && name.chars().count() <= MAX_CHOICE_CHARS)
        .filter(|name| seen.insert(name.to_lowercase()))
        .take(MAX_AUTOCOMPLETE_RESULTS)
        .collect()
}

pub async fn get_command_output(
    context: &(impl GifContextExt + PopularGamesExt),
    mention: &str,
    game: Option<&str>,
) -> Result<CommandOutput, GifError> {
    let (klipy, gif_cache, gif_cache_writer) = context.gif_context();
    let gif = match game {
        None => get_cached_gif(gif_cache, PLAY_FALLBACK)?,
        Some(game) => {
            let popular = context.popular_games().get();
            get_game_gif(klipy, gif_cache, gif_cache_writer, game, &popular).await?
        }
    };
    let mut message = format!("{mention}! Let's play ");
    if let Some(game) = game {
        write!(message, "some {game}!").expect("writing to string should not fail");
    } else {
        write!(message, "a game!").expect("writing to string should not fail");
    }
    Ok(CommandOutput { message, gif })
}

async fn get_game_gif(
    klipy: &Klipy<'_>,
    reader: &GifCacheReader,
    writer: &GifCacheWriter,
    game: &str,
    popular: &[Game],
) -> Result<Arc<Url>, GifError> {
    let query = transform_query(game, popular)?;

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
        None if popular.iter().any(|game| game.name == input) => {
            Ok(Cow::Owned(transform_game_to_gif_query(input)))
        }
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

    fn game(id: u32, name: &str) -> Game {
        Game {
            id,
            name: name.into(),
        }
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
    fn found_games_come_after_known_ones_without_repeats() {
        let names = vec!["Rimworld".to_owned(), "Halo Infinite".to_owned()];
        let found = vec![
            game(1, "RIMWORLD"),
            game(2, "Rim of the World"),
            game(3, "Rimworld"),
        ];

        assert_eq!(
            merge_suggestions(names, found),
            ["Rimworld", "Halo Infinite", "Rim of the World"]
        );
    }

    #[test]
    fn found_games_cannot_exceed_the_limit() {
        let names: Vec<_> = (0..20).map(|i| format!("Known {i}")).collect();
        let found: Vec<_> = (0..20).map(|i| game(i, &format!("Found {i}"))).collect();

        let merged = merge_suggestions(names, found);

        assert_eq!(merged.len(), MAX_AUTOCOMPLETE_RESULTS);
        assert_eq!(merged[19], "Known 19");
        assert_eq!(merged[20], "Found 0");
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
            "mass_effect:_andromeda_cum_laude"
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
    fn warmed_queries_are_unique_and_limited() {
        let mut popular: Vec<_> = (0..100).map(|i| game(i, &format!("Game {i}"))).collect();
        popular.insert(0, game(1000, "Overwatch 2"));
        popular.insert(1, game(1001, "Game 3"));

        let queries = warmed_queries(&popular);

        // The built-in search for Overwatch 2 is used once and the repeated Game 3 is dropped,
        // which leaves two of the warmed popular games unused.
        assert_eq!(queries.iter().filter(|q| *q == "overwatch").count(), 1);
        assert_eq!(queries.iter().filter(|q| *q == "game_3").count(), 1);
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
