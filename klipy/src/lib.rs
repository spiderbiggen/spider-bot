use const_fnv1a_hash::fnv1a_hash_str_128;
use const_format::formatc;
use itertools::Itertools;
use std::borrow::Cow;
use std::fmt::{Debug, Formatter};
use url::Url;

use error::Error;

use crate::models::{ContentFilter, Format, Gif, Response};

pub mod error;
pub mod models;

const API_URL: &str = "https://api.klipy.com/api/v1";

static DEFAULT_CUSTOMER_ID: &str = formatc!("{:X}", fnv1a_hash_str_128(env!("CARGO_PKG_NAME")));

#[derive(Clone)]
pub struct Klipy<'config> {
    api_key: &'config str,
    customer_id: &'config str,
    reqwest: reqwest::Client,
    base_config: Option<Config<'config>>,
}

// Not derived, so that the API key can't end up in logs.
impl Debug for Klipy<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Klipy")
            .field("customer_id", &self.customer_id)
            .field("base_config", &self.base_config)
            .finish_non_exhaustive()
    }
}

impl<'config> Klipy<'config> {
    #[must_use]
    pub fn new(api_key: &'config str) -> Klipy<'config> {
        Self::with_config(api_key, None, None)
    }

    #[must_use]
    pub fn with_customer_id(api_key: &'config str, customer_id: &'config str) -> Klipy<'config> {
        Self::with_config(api_key, Some(customer_id), None)
    }

    #[must_use]
    pub fn with_config(
        api_key: &'config str,
        customer_id: Option<&'config str>,
        config: Option<Config<'config>>,
    ) -> Klipy<'config> {
        let customer_id = customer_id.unwrap_or(DEFAULT_CUSTOMER_ID);
        Klipy {
            api_key,
            customer_id,
            reqwest: reqwest::Client::new(),
            base_config: config,
        }
    }

    fn build_query<'a: 'config>(
        &'a self,
        query: &'a str,
        config: Option<Config<'a>>,
    ) -> Vec<(&'static str, Cow<'config, str>)> {
        match self.merge_config(config) {
            None => vec![
                ("q", Cow::Borrowed(query)),
                ("customer_id", Cow::Borrowed(self.customer_id)),
            ],

            Some(cfg) => {
                // always overallocate to maximum capacity
                let mut params: Vec<(&str, Cow<'_, str>)> = Vec::with_capacity(7);
                params.push(("q", Cow::Borrowed(query)));
                params.push(("customer_id", Cow::Borrowed(self.customer_id)));
                if let Some(locale) = cfg.locale {
                    params.push(("locale", Cow::Borrowed(locale)));
                }
                if let Some(content_filter) = cfg.content_filter {
                    let filter = content_filter.into();
                    params.push(("content_filter", filter));
                }
                if let Some(format_filter) = cfg.format_filter {
                    let filter = format_filter
                        .iter()
                        .map(Into::<&'static str>::into)
                        .join(",");
                    params.push(("format_filter", Cow::Owned(filter)));
                }
                if let Some(per_page) = cfg.per_page {
                    params.push(("per_page", Cow::Owned(per_page.to_string())));
                }
                if let Some(page) = cfg.page {
                    params.push(("page", Cow::Owned(page.to_string())));
                }
                params
            }
        }
    }

    /// Search for GIFs with the given query.
    ///
    /// # Errors
    ///
    /// Returns an error when klipy cannot be reached or an error is returned from the api.
    pub async fn search(&self, query: &str, config: Option<Config<'_>>) -> Result<Vec<Gif>, Error> {
        self.search_at(API_URL, query, config).await
    }

    async fn search_at(
        &self,
        api_url: &str,
        query: &str,
        config: Option<Config<'_>>,
    ) -> Result<Vec<Gif>, Error> {
        let query = self.build_query(query, config);
        let url = format!("{api_url}/{}/gifs/search", self.api_key);
        let url = Url::parse_with_params(&url, &query)?;
        let result: Response<Gif> = self.reqwest.get(url).send().await?.json().await?;
        Ok(result.data.data)
    }

    fn merge_config<'a: 'config>(&self, config: Option<Config<'a>>) -> Option<Config<'config>> {
        match (self.base_config, config) {
            (None, None) => None,
            (cfg, None) | (None, cfg) => cfg,
            (Some(base_cfg), Some(other)) => Some(base_cfg.merge(other)),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Config<'config> {
    /// Strongly recommended
    locale: Option<&'config str>,
    /// Strongly recommended
    content_filter: Option<ContentFilter>,
    /// Strongly recommended
    format_filter: Option<&'config [Format]>,
    per_page: Option<u8>,
    page: Option<u32>,
}

impl<'config> Config<'config> {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            locale: None,
            content_filter: None,
            format_filter: None,
            per_page: None,
            page: None,
        }
    }

    #[must_use]
    pub const fn locale(mut self, country: &'config str) -> Self {
        self.locale = Some(country);
        self
    }

    #[must_use]
    pub const fn content_filter(mut self, content_filter: ContentFilter) -> Self {
        self.content_filter = Some(content_filter);
        self
    }

    #[must_use]
    pub const fn format_filter(mut self, format_filter: &'config [Format]) -> Self {
        self.format_filter = Some(format_filter);
        self
    }

    #[must_use]
    pub const fn per_page(mut self, limit: u8) -> Self {
        self.per_page = Some(limit);
        self
    }

    #[must_use]
    pub const fn page(mut self, position: u32) -> Self {
        self.page = Some(position);
        self
    }

    #[must_use]
    pub fn merge(mut self, other: Self) -> Self {
        if let Some(locale) = other.locale {
            self.locale.replace(locale);
        }
        if let Some(content_filter) = other.content_filter {
            self.content_filter.replace(content_filter);
        }
        if let Some(format_filter) = other.format_filter {
            self.format_filter.replace(format_filter);
        }
        if let Some(limit) = other.per_page {
            self.per_page.replace(limit);
        }
        if let Some(position) = other.page {
            self.page.replace(position);
        }
        self
    }
}

impl Default for Config<'static> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as _;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const API_KEY: &str = "secret-api-key";

    /// Everything that logging an error can show: both formats of it and of each of its sources.
    fn rendered(error: &Error) -> String {
        let mut output = format!("{error} {error:?}");
        let mut source = error.source();
        while let Some(cause) = source {
            output = format!("{output} {cause} {cause:?}");
            source = cause.source();
        }
        output
    }

    /// Serves a single response and returns the base URL to reach it.
    async fn serve(response: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        });
        url
    }

    async fn search_error(api_url: &str) -> Error {
        Klipy::new(API_KEY)
            .search_at(api_url, "query", None)
            .await
            .unwrap_err()
    }

    #[tokio::test]
    async fn failed_connection_does_not_expose_the_api_key() {
        // Dropping the listener leaves a port that nothing accepts connections on.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);

        let error = search_error(&url).await;

        assert!(matches!(error, Error::Request(_)), "{error:?}");
        assert!(!rendered(&error).contains(API_KEY), "{}", rendered(&error));
    }

    #[tokio::test]
    async fn dropped_response_does_not_expose_the_api_key() {
        let url = serve("").await;

        let error = search_error(&url).await;

        assert!(matches!(error, Error::Request(_)), "{error:?}");
        assert!(!rendered(&error).contains(API_KEY), "{}", rendered(&error));
    }

    #[tokio::test]
    async fn undecodable_response_does_not_expose_the_api_key() {
        let url = serve(
            "HTTP/1.1 500 Internal Server Error
content-length: 8
connection: close

not json",
        )
        .await;

        let error = search_error(&url).await;

        assert!(matches!(error, Error::Request(_)), "{error:?}");
        assert!(!rendered(&error).contains(API_KEY), "{}", rendered(&error));
    }

    #[test]
    fn debug_output_does_not_expose_the_api_key() {
        let klipy = Klipy::with_config(API_KEY, Some("customer"), Some(Config::new()));

        let output = format!("{klipy:?} {klipy:#?}");

        assert!(!output.contains(API_KEY), "{output}");
        assert!(output.contains("customer"), "{output}");
    }
}
