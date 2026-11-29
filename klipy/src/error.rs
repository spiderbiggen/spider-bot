#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Request failed: {0}")]
    Request(#[source] reqwest::Error),
    #[error("Failed to parse response: {0}")]
    DeserializeJson(#[from] serde_json::Error),
    #[error("Failed to parse response: {0}")]
    Url(#[from] url::ParseError),
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        // The request URL contains the API key, and errors end up in logs.
        Self::Request(error.without_url())
    }
}
