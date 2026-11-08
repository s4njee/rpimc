//! The scrape queues worked through (plan.md section 4): films matched on
//! TMDB after any NFO beside them, ratings from OMDb, shows on TMDB, anime
//! on AniList. rpimc runs it beside its server; mpimc, on a phone, runs the
//! same [`Scraper`] over its own library.

mod anime_scrape;
mod scrape_task;
mod series_scrape;

pub use scrape_task::{Scraper, local_metadata, provider_metadata};

/// What the scraper tells whoever shows the library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Films or series changed: refetch the list.
    Library,
    /// Items still waiting for a provider (0 when matching is done): films
    /// under the provider's name ("tmdb"), series under "series:<provider>".
    Matching { provider: String, pending: u32 },
    /// A provider stopped working until the owner acts (e.g. a refused key).
    ProviderProblem { provider: String, message: String },
}
