//! Content scrapers (plan.md section 4): providers behind a common HTTP
//! trait, with rate limits, credential redaction and recorded fixtures.

pub mod anilist;
pub mod anime_map;
pub mod error;
pub mod http;
pub mod image;
pub mod limit;
pub mod local_series;
pub mod nfo;
pub mod omdb;
pub mod score;
pub mod tmdb;

pub use error::ProviderError;
pub use http::{Http, Record, Replay, Reqwest};
pub use score::Candidate;
