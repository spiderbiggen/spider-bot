//! Client for the games service, which mirrors IGDB's games.

use reqwest::{Response, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::time::Duration;
use url::Url;

/// The service never lists more games per request than this.
pub const MAX_LIMIT: u16 = 500;
/// The service never returns more search results than this.
pub const MAX_SEARCH_LIMIT: u16 = 50;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Searches run while someone is typing, so a slow answer is no use.
const SEARCH_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The request failed, timed out or the response could not be decoded.
    #[error("Request failed: {0}")]
    Request(#[from] reqwest::Error),
    #[error("Unexpected response status: {0}")]
    Status(StatusCode),
}

/// A game, reduced to what the bot needs. The service sends more fields, which are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Game {
    pub id: u32,
    pub name: String,
}

/// A series of games, such as all Pokémon games. Its ids are separate from those of games.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Collection {
    pub id: u32,
    pub name: String,
}

/// One result of a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchResult {
    Collection(Collection),
    Game(Game),
}

#[derive(Debug, Deserialize)]
struct GamesResponse {
    games: Vec<Game>,
}

#[derive(Debug, Deserialize)]
struct SearchResponse {
    results: Vec<WireResult>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireResult {
    Collection(Collection),
    Game(Game),
    /// A kind of result this version of the bot doesn't know.
    #[serde(other)]
    Unknown,
}

/// Client for version 1 of the games service's API.
#[derive(Debug, Clone)]
pub struct GamesClient {
    base: Url,
    client: reqwest::Client,
    search_timeout: Duration,
}

impl GamesClient {
    /// Creates a client for the games service at `base`, for example `http://host:8000`. The
    /// versioned API paths are added to any path `base` has.
    ///
    /// # Errors
    ///
    /// Returns an error when the HTTP client cannot be created.
    pub fn new(base: Url) -> Result<Self, Error> {
        Ok(Self {
            base,
            client: reqwest::Client::builder().build()?,
            search_timeout: SEARCH_TIMEOUT,
        })
    }

    /// The most popular multiplayer games, most popular first.
    ///
    /// # Errors
    ///
    /// Returns an error when the service cannot be reached or doesn't answer with games.
    pub async fn popular_multiplayer(&self, limit: u16) -> Result<Vec<Game>, Error> {
        let mut url = self.endpoint(&["games"]);
        url.query_pairs_mut()
            .append_pair("sort_by", "popularity")
            .append_pair("multiplayer", "true")
            .append_pair("limit", &limit.min(MAX_LIMIT).to_string());
        self.list(url).await
    }

    /// Games whose name contains `name`, best match first. Games the service hides, such as those
    /// with an erotic theme, are never among them.
    ///
    /// # Errors
    ///
    /// Returns an error when the service cannot be reached or doesn't answer with games.
    pub async fn games_named(&self, name: &str, limit: u16) -> Result<Vec<Game>, Error> {
        let mut url = self.endpoint(&["games"]);
        url.query_pairs_mut()
            .append_pair("name", name)
            .append_pair("sort_by", "popularity")
            .append_pair("limit", &limit.min(MAX_LIMIT).to_string());
        self.list(url).await
    }

    /// The game with this id, if there is one. This includes games that listings and searches hide.
    ///
    /// # Errors
    ///
    /// Returns an error when the service cannot be reached or answers with neither a game nor 404.
    pub async fn game(&self, id: u32) -> Result<Option<Game>, Error> {
        self.find(self.endpoint(&["games", &id.to_string()])).await
    }

    /// The series with this id, if there is one.
    ///
    /// # Errors
    ///
    /// Returns an error when the service cannot be reached or answers with neither a series nor 404.
    pub async fn collection(&self, id: u32) -> Result<Option<Collection>, Error> {
        self.find(self.endpoint(&["collections", &id.to_string()]))
            .await
    }

    /// Series and games whose name contains `name`, in the service's order of relevance. Results
    /// of unknown kinds are left out, and a blank `name` finds nothing. Gives up quickly, so it
    /// can be used while someone is typing.
    ///
    /// # Errors
    ///
    /// Returns an error when the service cannot be reached in time or doesn't answer with results.
    pub async fn search(&self, name: &str, limit: u16) -> Result<Vec<SearchResult>, Error> {
        // The service rejects a blank name.
        if name.trim().is_empty() {
            return Ok(Vec::new());
        }
        let mut url = self.endpoint(&["search"]);
        url.query_pairs_mut()
            .append_pair("name", name)
            .append_pair("limit", &limit.min(MAX_SEARCH_LIMIT).to_string());
        let response: SearchResponse = self.send(url, self.search_timeout).await?.json().await?;
        Ok(response
            .results
            .into_iter()
            .filter_map(|result| match result {
                WireResult::Collection(collection) => Some(SearchResult::Collection(collection)),
                WireResult::Game(game) => Some(SearchResult::Game(game)),
                WireResult::Unknown => None,
            })
            .collect())
    }

    async fn list(&self, url: Url) -> Result<Vec<Game>, Error> {
        let response: GamesResponse = self.send(url, REQUEST_TIMEOUT).await?.json().await?;
        Ok(response.games)
    }

    async fn find<T: DeserializeOwned>(&self, url: Url) -> Result<Option<T>, Error> {
        match self.send(url, REQUEST_TIMEOUT).await {
            Ok(response) => Ok(Some(response.json().await?)),
            // Decided by the status alone: not every error of the service has a body.
            Err(Error::Status(StatusCode::NOT_FOUND)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn send(&self, url: Url, timeout: Duration) -> Result<Response, Error> {
        let response = self.client.get(url).timeout(timeout).send().await?;
        let status = response.status();
        if status.is_success() {
            Ok(response)
        } else {
            Err(Error::Status(status))
        }
    }

    /// The URL of an endpoint of version 1 of the API.
    fn endpoint(&self, segments: &[&str]) -> Url {
        let mut url = self.base.clone();
        // Only URLs that cannot be a base, like `mailto:`, have no segments, and requesting one
        // fails anyway.
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty().push("v1").extend(segments);
        }
        url
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn response(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    /// Answers one request with `response`, and returns the client for it together with the
    /// request target it receives.
    async fn serve(response: String) -> (GamesClient, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let read = socket.read(&mut buf).await.unwrap();
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
            let request = String::from_utf8_lossy(&buf[..read]).into_owned();
            request.split_whitespace().nth(1).unwrap().to_owned()
        });
        (GamesClient::new(url).unwrap(), handle)
    }

    fn query_of(target: &str) -> Vec<(String, String)> {
        query_at(target, "/v1/games")
    }

    fn query_at(target: &str, path: &str) -> Vec<(String, String)> {
        let url = Url::parse(&format!("http://localhost{target}")).unwrap();
        assert_eq!(url.path(), path);
        url.query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|&(k, v)| (k.to_owned(), v.to_owned()))
            .collect()
    }

    #[test]
    fn api_paths_are_added_to_the_base_url() {
        for (base, expected) in [
            ("http://host:8000", "http://host:8000/v1/games"),
            ("http://host:8000/", "http://host:8000/v1/games"),
            ("https://host/mirror", "https://host/mirror/v1/games"),
            ("https://host/mirror/", "https://host/mirror/v1/games"),
        ] {
            let client = GamesClient::new(Url::parse(base).unwrap()).unwrap();

            assert_eq!(client.endpoint(&["games"]).as_str(), expected, "{base}");
        }
    }

    const TWO_GAMES: &str = r#"{"games":[
        {"id":1,"kind":0,"slug":"a","name":"Game A","genre_ids":[1],"total_rating":null},
        {"id":2,"name":"Game B","unknown":{"nested":true}}
    ]}"#;

    #[tokio::test]
    async fn popular_multiplayer_requests_and_parses_games() {
        let (client, request) = serve(response("200 OK", TWO_GAMES)).await;

        let games = client.popular_multiplayer(100).await.unwrap();

        assert_eq!(
            games,
            [
                Game {
                    id: 1,
                    name: "Game A".into()
                },
                Game {
                    id: 2,
                    name: "Game B".into()
                },
            ]
        );
        assert_eq!(
            query_of(&request.await.unwrap()),
            pairs(&[
                ("sort_by", "popularity"),
                ("multiplayer", "true"),
                ("limit", "100")
            ])
        );
    }

    #[tokio::test]
    async fn games_named_sends_the_name_as_text() {
        let (client, request) = serve(response("200 OK", r#"{"games":[]}"#)).await;

        let games = client.games_named("100%_a & b=c", 25).await.unwrap();

        assert_eq!(games, Vec::<Game>::new());
        assert_eq!(
            query_of(&request.await.unwrap()),
            pairs(&[
                ("name", "100%_a & b=c"),
                ("sort_by", "popularity"),
                ("limit", "25")
            ])
        );
    }

    #[tokio::test]
    async fn search_keeps_the_order_and_skips_unknown_kinds() {
        let body = r#"{"results":[
            {"type":"collection","id":314,"name":"Pokémon","slug":"pokemon","game_count":86},
            {"type":"company","id":1,"name":"Nintendo"},
            {"type":"game","id":314,"kind":0,"slug":"a","name":"Pokémon Go",
             "first_release_date":"2016-07-06T00:00:00Z",
             "created_at":"2016-07-06T00:00:00Z","updated_at":"2016-07-06T00:00:00Z"}
        ]}"#;
        let (client, request) = serve(response("200 OK", body)).await;

        let results = client.search("pokemon & co", 25).await.unwrap();

        assert_eq!(
            results,
            [
                SearchResult::Collection(Collection {
                    id: 314,
                    name: "Pokémon".into()
                }),
                SearchResult::Game(Game {
                    id: 314,
                    name: "Pokémon Go".into()
                }),
            ]
        );
        assert_eq!(
            query_at(&request.await.unwrap(), "/v1/search"),
            pairs(&[("name", "pokemon & co"), ("limit", "25")])
        );
    }

    #[tokio::test]
    async fn search_can_find_nothing() {
        let (client, request) = serve(response("200 OK", r#"{"results":[]}"#)).await;

        let results = client.search("zzz", u16::MAX).await.unwrap();

        assert_eq!(results, Vec::<SearchResult>::new());
        let query = query_at(&request.await.unwrap(), "/v1/search");
        assert_eq!(query[1], ("limit".to_owned(), MAX_SEARCH_LIMIT.to_string()));
    }

    #[tokio::test]
    async fn blank_search_makes_no_request() {
        // Nothing listens here, so a request would fail.
        let client = GamesClient::new(Url::parse("http://127.0.0.1:9").unwrap()).unwrap();

        for name in ["", "   "] {
            assert_eq!(
                client.search(name, 10).await.unwrap(),
                Vec::<SearchResult>::new()
            );
        }
    }

    #[tokio::test]
    async fn rejected_search_without_a_body_is_a_status_error() {
        let (client, _) = serve(response("400 Bad Request", "")).await;

        let error = client.search("abc", 5).await.unwrap_err();

        assert!(
            matches!(error, Error::Status(StatusCode::BAD_REQUEST)),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn a_game_is_fetched_by_id() {
        // Only the fields that are always present.
        let body = r#"{"id":7,"kind":0,"slug":"a","name":"Game A",
            "first_release_date":"2016-07-06T00:00:00Z",
            "created_at":"2016-07-06T00:00:00Z","updated_at":"2016-07-06T00:00:00Z"}"#;
        let (client, request) = serve(response("200 OK", body)).await;

        let game = client.game(7).await.unwrap();

        assert_eq!(
            game,
            Some(Game {
                id: 7,
                name: "Game A".into()
            })
        );
        assert_eq!(request.await.unwrap(), "/v1/games/7");
    }

    #[tokio::test]
    async fn a_collection_is_fetched_by_id() {
        let body = r#"{"id":314,"name":"Pokémon","slug":"pokemon","game_count":86}"#;
        let (client, request) = serve(response("200 OK", body)).await;

        let collection = client.collection(314).await.unwrap();

        assert_eq!(
            collection,
            Some(Collection {
                id: 314,
                name: "Pokémon".into()
            })
        );
        assert_eq!(request.await.unwrap(), "/v1/collections/314");
    }

    #[tokio::test]
    async fn unknown_ids_are_not_errors() {
        // With and without the body the service sends for errors it reports itself.
        for body in ["", r#"{"error":"Not Found"}"#] {
            let (client, _) = serve(response("404 Not Found", body)).await;
            assert_eq!(client.game(1).await.unwrap(), None);

            let (client, _) = serve(response("404 Not Found", body)).await;
            assert_eq!(client.collection(1).await.unwrap(), None);
        }
    }

    #[tokio::test]
    async fn other_statuses_of_lookups_are_errors() {
        let (client, _) = serve(response("503 Service Unavailable", "")).await;

        let error = client.game(1).await.unwrap_err();

        assert!(
            matches!(error, Error::Status(StatusCode::SERVICE_UNAVAILABLE)),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn limit_is_capped_at_what_the_service_allows() {
        let (client, request) = serve(response("200 OK", r#"{"games":[]}"#)).await;

        client.popular_multiplayer(u16::MAX).await.unwrap();

        let limit = query_of(&request.await.unwrap())
            .into_iter()
            .find(|(key, _)| key == "limit")
            .unwrap();
        assert_eq!(limit.1, MAX_LIMIT.to_string());
    }

    #[tokio::test]
    async fn error_status_is_reported() {
        let (client, _) = serve(response("500 Internal Server Error", "")).await;

        let error = client.popular_multiplayer(10).await.unwrap_err();

        assert!(
            matches!(error, Error::Status(StatusCode::INTERNAL_SERVER_ERROR)),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn undecodable_body_is_an_error() {
        for body in [
            "not json",
            r#"{"games":"nope"}"#,
            r#"{"games":[{"id":1}]}"#,
            "{}",
        ] {
            let (client, _) = serve(response("200 OK", body)).await;

            let error = client.games_named("abc", 5).await.unwrap_err();

            assert!(
                matches!(&error, Error::Request(e) if e.is_decode()),
                "{body}: {error:?}"
            );
        }
    }

    #[tokio::test]
    async fn unreachable_service_is_an_error() {
        // Dropping the listener leaves a port that nothing accepts connections on.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/games", listener.local_addr().unwrap())).unwrap();
        drop(listener);

        let error = GamesClient::new(url)
            .unwrap()
            .search("abc", 5)
            .await
            .unwrap_err();

        assert!(matches!(error, Error::Request(_)), "{error:?}");
    }

    #[tokio::test]
    async fn slow_search_times_out() {
        // Accepts the connection but never answers.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/games", listener.local_addr().unwrap())).unwrap();
        let _held = tokio::spawn(async move {
            let socket = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(30)).await;
            drop(socket);
        });
        let mut client = GamesClient::new(url).unwrap();
        client.search_timeout = Duration::from_millis(50);

        let error = client.search("abc", 5).await.unwrap_err();

        assert!(
            matches!(&error, Error::Request(e) if e.is_timeout()),
            "{error:?}"
        );
    }
}
