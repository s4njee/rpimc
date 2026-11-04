use std::time::Duration;

/// How a provider call failed, sorted by what the job runner should do.
#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    /// A bad or missing key (HTTP 401): stop this provider and tell the user.
    #[error("{provider} refused the API key")]
    Auth { provider: &'static str },
    /// HTTP 429 or a quota message: pause this provider, keep the job.
    #[error("{provider} asked to slow down (retry in {}s)", retry_after.as_secs())]
    RateLimited {
        provider: &'static str,
        retry_after: Duration,
    },
    /// The thing asked for does not exist.
    #[error("not found")]
    NotFound,
    /// Network trouble: retry later with backoff.
    #[error("{0}")]
    Transport(String),
    /// An answer we could not use: not worth retrying soon.
    #[error("{0}")]
    Bad(String),
}

impl ProviderError {
    pub fn retryable(&self) -> bool {
        matches!(self, Self::RateLimited { .. } | Self::Transport(_))
    }
}
