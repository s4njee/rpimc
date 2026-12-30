//! OMDb (omdbapi.com): IMDb, Rotten Tomatoes and Metacritic scores by IMDb
//! id, which TMDB does not have (plan.md 4.3, as Atrium's K13.1).

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use ts_rs::TS;

use crate::error::ProviderError;
use crate::http::{Http, Request, redact};
use crate::limit::RateLimit;

const API: &str = "https://www.omdbapi.com/";
const PROVIDER: &str = "OMDb";

#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct Rating {
    /// "imdb", "rotten_tomatoes", "metacritic" or "tmdb".
    pub source: String,
    pub value: f64,
    /// The scale `value` is on: 10 or 100.
    pub max: f64,
    pub votes: Option<u32>,
}

pub struct Omdb {
    http: Arc<dyn Http>,
    key: String,
    limit: RateLimit,
    pub daily_limit: u32,
}

impl Omdb {
    pub fn new(http: Arc<dyn Http>, key: &str) -> Self {
        Self::with_daily_limit(http, key, 1000)
    }

    pub fn with_daily_limit(http: Arc<dyn Http>, key: &str, daily_limit: u32) -> Self {
        // The free tier allows 1,000 a day; one a second is plenty.
        Self {
            http,
            key: key.trim().to_owned(),
            limit: RateLimit::per_second(1),
            daily_limit,
        }
    }

    pub async fn ratings(&self, imdb_id: &str) -> Result<Vec<Rating>, ProviderError> {
        if imdb_id.len() <= 2
            || !imdb_id.starts_with("tt")
            || !imdb_id[2..].bytes().all(|b| b.is_ascii_digit())
        {
            return Err(ProviderError::Bad(format!("not an IMDb id: {imdb_id}")));
        }
        // OMDb only takes its key in the query: the URL is never logged raw.
        let url = format!("{API}?i={imdb_id}&apikey={}", self.key);
        self.limit.wait().await;
        let res = self
            .http
            .get(Request::get(url.clone()))
            .await
            .map_err(ProviderError::Transport)?;
        if res.status == 401 {
            return Err(ProviderError::Auth { provider: PROVIDER });
        }
        if res.status == 429 {
            return self
                .pause(Duration::from_secs(res.retry_after.unwrap_or(3600)))
                .await;
        }
        let json: Value = serde_json::from_slice(&res.body)
            .map_err(|e| ProviderError::Bad(format!("{}: {e}", redact(&url))))?;
        match parse(res.status, &json) {
            Err(ProviderError::RateLimited { retry_after, .. }) => self.pause(retry_after).await,
            result => result,
        }
    }

    async fn pause(&self, retry_after: Duration) -> Result<Vec<Rating>, ProviderError> {
        self.limit.pause(retry_after).await;
        Err(ProviderError::RateLimited {
            provider: PROVIDER,
            retry_after,
        })
    }

    pub async fn pause_for_quota(&self, retry_after: Duration) -> ProviderError {
        self.limit.pause(retry_after).await;
        ProviderError::RateLimited {
            provider: PROVIDER,
            retry_after,
        }
    }

    pub async fn is_paused(&self) -> bool {
        self.limit.is_paused().await
    }
}

pub fn parse(status: u16, json: &Value) -> Result<Vec<Rating>, ProviderError> {
    if json["Response"] != "True" {
        let error = json["Error"].as_str().unwrap_or("");
        return Err(match error {
            e if e.contains("API key") => ProviderError::Auth { provider: PROVIDER },
            e if e.contains("limit") => ProviderError::RateLimited {
                provider: PROVIDER,
                // The daily quota resets within a day.
                retry_after: Duration::from_secs(6 * 3600),
            },
            e if e.contains("not found") || e.contains("Incorrect IMDb") => ProviderError::NotFound,
            _ if status == 401 => ProviderError::Auth { provider: PROVIDER },
            _ => ProviderError::Bad(format!("{PROVIDER} lookup failed (HTTP {status})")),
        });
    }
    let votes = json["imdbVotes"]
        .as_str()
        .and_then(|v| v.replace(',', "").parse().ok());
    let mut out = Vec::new();
    for r in json["Ratings"].as_array().into_iter().flatten() {
        let value = r["Value"].as_str().unwrap_or("");
        let parsed = match r["Source"].as_str().unwrap_or("") {
            "Internet Movie Database" => value
                .strip_suffix("/10")
                .and_then(|v| v.parse().ok())
                .map(|v| ("imdb", v, 10.0, votes)),
            "Rotten Tomatoes" => value
                .strip_suffix('%')
                .and_then(|v| v.parse().ok())
                .map(|v| ("rotten_tomatoes", v, 100.0, None)),
            "Metacritic" => value
                .strip_suffix("/100")
                .and_then(|v| v.parse().ok())
                .map(|v| ("metacritic", v, 100.0, None)),
            _ => None,
        };
        if let Some((source, value, max, votes)) = parsed {
            out.push(Rating {
                source: source.into(),
                value,
                max,
                votes,
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn three_scores() {
        let r = parse(
            200,
            &json!({
                "Response": "True", "imdbVotes": "723,456",
                "Ratings": [
                    {"Source": "Internet Movie Database", "Value": "8.3/10"},
                    {"Source": "Rotten Tomatoes", "Value": "88%"},
                    {"Source": "Metacritic", "Value": "76/100"}
                ]
            }),
        )
        .unwrap();
        assert_eq!(
            r[0],
            Rating {
                source: "imdb".into(),
                value: 8.3,
                max: 10.0,
                votes: Some(723_456)
            }
        );
        assert_eq!(
            (r[1].source.as_str(), r[1].value),
            ("rotten_tomatoes", 88.0)
        );
        assert_eq!((r[2].source.as_str(), r[2].value), ("metacritic", 76.0));
    }

    #[test]
    fn errors() {
        let e = |msg: &str| parse(200, &json!({"Response": "False", "Error": msg})).unwrap_err();
        assert!(matches!(e("Invalid API key!"), ProviderError::Auth { .. }));
        assert!(matches!(
            e("Request limit reached!"),
            ProviderError::RateLimited { .. }
        ));
        assert!(matches!(e("Incorrect IMDb ID."), ProviderError::NotFound));
        assert!(matches!(
            parse(
                401,
                &json!({"Response": "False", "Error": "No API key provided."})
            )
            .unwrap_err(),
            ProviderError::Auth { .. }
        ));
    }

    #[test]
    fn unusable_values_are_skipped() {
        let r = parse(200, &json!({"Response": "True", "Ratings": [{"Source": "Rotten Tomatoes", "Value": "N/A"}]})).unwrap();
        assert!(r.is_empty());
    }

    #[tokio::test]
    async fn rejects_ids_that_are_not_imdb_ids() {
        let omdb = Omdb::new(Arc::new(crate::http::Replay::new("/nonexistent")), "k");
        assert!(matches!(
            omdb.ratings("tt12;x").await,
            Err(ProviderError::Bad(_))
        ));
    }
}
