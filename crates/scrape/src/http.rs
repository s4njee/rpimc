//! HTTP for providers, behind a trait so tests replay recorded responses and
//! never touch the network (plan.md 4.1).

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Clone)]
pub struct Request {
    /// May carry a credential in its query (OMDb, a TMDB v3 key): log only
    /// [`redact`]ed copies.
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// A JSON body makes this a POST (AniList's GraphQL); None is a GET.
    pub body: Option<String>,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("url", &redact(&self.url))
            .field("method", &if self.body.is_some() { "POST" } else { "GET" })
            .finish()
    }
}

impl Request {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            headers: Vec::new(),
            body: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Response {
    pub status: u16,
    /// Seconds from a Retry-After header.
    pub retry_after: Option<u64>,
    pub body: Vec<u8>,
}

pub trait Http: Send + Sync {
    /// A transport failure is `Err` with a message that holds no credential.
    fn get(&self, req: Request) -> BoxFuture<'_, Result<Response, String>>;
}

/// The real network.
pub struct Reqwest(reqwest::Client);

impl Reqwest {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .user_agent(concat!("rpimc/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(20))
            .build()
            .expect("building the HTTP client");
        Self(client)
    }
}

impl Default for Reqwest {
    fn default() -> Self {
        Self::new()
    }
}

impl Http for Reqwest {
    fn get(&self, req: Request) -> BoxFuture<'_, Result<Response, String>> {
        Box::pin(async move {
            let mut builder = match &req.body {
                Some(body) => self
                    .0
                    .post(&req.url)
                    .header("content-type", "application/json")
                    .body(body.clone()),
                None => self.0.get(&req.url),
            };
            for (k, v) in &req.headers {
                builder = builder.header(k, v);
            }
            // reqwest errors print the URL: strip it, it may hold a key.
            let res = builder
                .send()
                .await
                .map_err(|e| e.without_url().to_string())?;
            let status = res.status().as_u16();
            let retry_after = res
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse().ok());
            let body = res
                .bytes()
                .await
                .map_err(|e| e.without_url().to_string())?
                .to_vec();
            Ok(Response {
                status,
                retry_after,
                body,
            })
        })
    }
}

/// Query parameters that carry credentials.
const SECRET_PARAMS: &[&str] = &["api_key", "apikey", "key", "token", "access_token"];

/// The URL with credential values replaced, safe for logs and fixture names.
pub fn redact(url: &str) -> String {
    let Some((base, query)) = url.split_once('?') else {
        return url.to_owned();
    };
    let parts: Vec<String> = query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((k, _)) if SECRET_PARAMS.contains(&k.to_ascii_lowercase().as_str()) => {
                format!("{k}=REDACTED")
            }
            _ => pair.to_owned(),
        })
        .collect();
    format!("{base}?{}", parts.join("&"))
}

/// One recorded exchange. The URL is redacted; the body is kept as JSON when
/// it parses, so fixtures stay readable and diffable.
#[derive(Debug, Deserialize, Serialize)]
struct Fixture {
    url: String,
    status: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retry_after: Option<u64>,
    body: serde_json::Value,
}

/// The URL without credential parameters at all, so a fixture recorded
/// with a TMDB v3 key (in the query) replays under a v4 token (a header).
fn without_secrets(url: &str) -> String {
    let Some((base, query)) = url.split_once('?') else {
        return url.to_owned();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            let key = pair.split('=').next().unwrap_or("").to_ascii_lowercase();
            !SECRET_PARAMS.contains(&key.as_str())
        })
        .collect();
    if kept.is_empty() {
        base.to_owned()
    } else {
        format!("{base}?{}", kept.join("&"))
    }
}

/// File name for a request: a readable slug of the URL without its
/// credentials plus a stable hash of it (FNV-1a, which unlike std's hasher
/// never changes).
pub fn fixture_name(url: &str) -> String {
    fixture_name_with_body(url, None)
}

/// As [`fixture_name`], with a POST body folded into the hash so two
/// GraphQL queries to one endpoint get two fixtures.
pub fn fixture_name_for(req: &Request) -> String {
    fixture_name_with_body(&req.url, req.body.as_deref())
}

fn fixture_name_with_body(url: &str, body: Option<&str>) -> String {
    let redacted = without_secrets(url);
    let without_scheme = redacted
        .split_once("://")
        .map_or(redacted.as_str(), |(_, rest)| rest);
    let mut slug: String = without_scheme
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    slug.truncate(80);
    let hashed = match body {
        Some(b) => format!("{redacted}\n{b}"),
        None => redacted.clone(),
    };
    let hash = hashed.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    });
    format!("{}-{:08x}.json", slug.trim_matches('-'), hash as u32)
}

/// Replays fixtures from a directory. A request with no fixture fails as a
/// transport error naming the file to record.
pub struct Replay {
    dir: PathBuf,
}

impl Replay {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }
}

impl Http for Replay {
    fn get(&self, req: Request) -> BoxFuture<'_, Result<Response, String>> {
        let path = self.dir.join(fixture_name_for(&req));
        Box::pin(async move {
            let text = tokio::fs::read_to_string(&path)
                .await
                .map_err(|_| format!("no fixture {} for {}", path.display(), redact(&req.url)))?;
            let fixture: Fixture =
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            let body = match fixture.body {
                serde_json::Value::String(s) => s.into_bytes(),
                other => serde_json::to_vec(&other).unwrap_or_default(),
            };
            Ok(Response {
                status: fixture.status,
                retry_after: fixture.retry_after,
                body,
            })
        })
    }
}

/// Passes requests to `inner` and writes each JSON response as a fixture.
pub struct Record {
    inner: Arc<dyn Http>,
    dir: PathBuf,
}

impl Record {
    pub fn new(inner: Arc<dyn Http>, dir: impl Into<PathBuf>) -> Self {
        Self {
            inner,
            dir: dir.into(),
        }
    }
}

impl Http for Record {
    fn get(&self, req: Request) -> BoxFuture<'_, Result<Response, String>> {
        Box::pin(async move {
            let url = req.url.clone();
            let name = fixture_name_for(&req);
            let res = self.inner.get(req).await?;
            // Images and other binary bodies are not worth keeping.
            if let Ok(body) = serde_json::from_slice::<serde_json::Value>(&res.body) {
                let fixture = Fixture {
                    url: redact(&url),
                    status: res.status,
                    retry_after: res.retry_after,
                    body,
                };
                let path = self.dir.join(name);
                let text = serde_json::to_string_pretty(&fixture).map_err(|e| e.to_string())?;
                tokio::fs::create_dir_all(&self.dir)
                    .await
                    .map_err(|e| e.to_string())?;
                tokio::fs::write(&path, text + "\n")
                    .await
                    .map_err(|e| e.to_string())?;
            }
            Ok(res)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_are_redacted() {
        assert_eq!(
            redact("https://www.omdbapi.com/?i=tt0113277&apikey=abc123"),
            "https://www.omdbapi.com/?i=tt0113277&apikey=REDACTED"
        );
        assert_eq!(
            redact("https://api.themoviedb.org/3/movie/949?api_key=s3cret&language=en-US"),
            "https://api.themoviedb.org/3/movie/949?api_key=REDACTED&language=en-US"
        );
        assert_eq!(redact("https://example.com/a"), "https://example.com/a");
        let mut req = Request::get("https://example.com/?api_key=secret-query");
        req.headers
            .push(("authorization".into(), "Bearer secret-header".into()));
        assert!(!format!("{req:?}").contains("secret-"));
    }

    #[test]
    fn fixture_names_never_hold_a_key_and_are_stable() {
        let a = fixture_name("https://www.omdbapi.com/?i=tt0113277&apikey=abc123");
        let b = fixture_name("https://www.omdbapi.com/?i=tt0113277&apikey=different");
        assert_eq!(a, b, "the key must not affect the name");
        assert!(!a.contains("abc123"));
        assert_eq!(
            a,
            fixture_name("https://www.omdbapi.com/?i=tt0113277"),
            "nor whether it was there"
        );
        assert_eq!(a, "www-omdbapi-com-i-tt0113277-2ad3d763.json");
    }

    #[tokio::test]
    async fn replay_serves_recorded_bodies() {
        let dir = std::env::temp_dir().join(format!("rpimc-replay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let url = "https://api.example.com/x?q=1";
        let fixture = r#"{"url":"https://api.example.com/x?q=1","status":200,"body":{"ok":true}}"#;
        std::fs::write(dir.join(fixture_name(url)), fixture).unwrap();
        let res = Replay::new(&dir).get(Request::get(url)).await.unwrap();
        assert_eq!(res.status, 200);
        assert_eq!(res.body, br#"{"ok":true}"#);
        let missing = Replay::new(&dir)
            .get(Request::get("https://api.example.com/y"))
            .await;
        assert!(missing.unwrap_err().contains("no fixture"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
