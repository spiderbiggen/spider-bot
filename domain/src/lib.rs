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

impl Episode {
    /// Writes what follows the episode number: the decimal, version and extra.
    fn fmt_suffix(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(decimal) = self.decimal {
            write!(f, ".{decimal}")?;
        }
        if let Some(version) = self.version {
            write!(f, "v{version}")?;
        }
        if let Some(extra) = &self.extra {
            write!(f, "{extra}")?;
        }
        Ok(())
    }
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
    pub fn numbering(&self) -> impl Display + '_ {
        Numbering(self)
    }
}

struct Numbering<'a>(&'a DownloadCollection);

impl Display for Numbering<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let DownloadCollection { variant, tmdb, .. } = self.0;
        let Some(TmdbMatch { season, episodes }) = tmdb else {
            return variant.fmt(f);
        };
        match (variant, episodes) {
            (DownloadVariant::Episode(release), TmdbEpisodes::Episode { number, .. }) => {
                write!(f, "[S{} Ep {number}", season.number)?;
                release.fmt_suffix(f)?;
                write!(f, "]")
            }
            (DownloadVariant::Batch(_), TmdbEpisodes::Batch(range)) => write!(
                f,
                "[S{} Batch ({}-{})]",
                season.number,
                range.start(),
                range.end()
            ),
            _ => variant.fmt(f),
        }
    }
}

/// A release's position on TMDB, whose numbering can differ from the release's own.
#[derive(Debug, Clone, PartialEq)]
pub struct TmdbMatch {
    pub season: TmdbSeason,
    pub episodes: TmdbEpisodes,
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
            DownloadVariant::Batch(range) => {
                write!(f, "[Batch ({}-{})]", range.start(), range.end())
            }
            DownloadVariant::Episode(episode) => {
                write!(f, "[Ep {}", episode.number)?;
                episode.fmt_suffix(f)?;
                write!(f, "]")
            }
            DownloadVariant::Movie => write!(f, "[Movie]"),
        }
    }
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
