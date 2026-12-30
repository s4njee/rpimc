//! TMDB (themoviedb.org) for films (plan.md 4.3).

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use ts_rs::TS;

use crate::error::ProviderError;
use crate::http::{Http, Request, redact};
use crate::limit::RateLimit;
use crate::score::Candidate;

const API: &str = "https://api.themoviedb.org/3";
const IMAGES: &str = "https://image.tmdb.org/t/p";
const PROVIDER: &str = "TMDB";

#[derive(Clone, Debug, Default, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct CastMember {
    pub name: String,
    pub character: String,
}

/// What rpimc keeps of a film's TMDB record.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MovieDetails {
    pub id: u64,
    pub title: String,
    pub original_title: String,
    pub overview: String,
    pub tagline: String,
    pub runtime_min: Option<u32>,
    pub release_date: Option<String>,
    pub year: Option<u16>,
    pub genres: Vec<String>,
    pub collection: Option<String>,
    pub imdb_id: Option<String>,
    pub vote_average: Option<f64>,
    pub vote_count: u32,
    pub certification: Option<String>,
    pub cast: Vec<CastMember>,
    pub directors: Vec<String>,
    pub writers: Vec<String>,
    /// Image paths (append to an image base URL with a size).
    pub poster: Option<String>,
    pub backdrop: Option<String>,
    pub logo: Option<String>,
}

/// A TV series' TMDB record.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TvDetails {
    pub id: u64,
    pub name: String,
    pub original_name: String,
    pub overview: String,
    pub first_air_date: Option<String>,
    pub year: Option<u16>,
    /// "Returning Series", "Ended", "Canceled"…
    pub status: Option<String>,
    pub genres: Vec<String>,
    pub imdb_id: Option<String>,
    pub certification: Option<String>,
    /// 0–10, when anyone has voted.
    pub vote_average: Option<f64>,
    /// The next episode to air (its number in its season) and its date.
    pub next_episode: Option<u32>,
    pub next_air_date: Option<String>,
    /// (season number, episode count) for every season TMDB lists.
    pub seasons: Vec<(u32, u32)>,
    pub season_dates: Vec<(u32, String)>,
    pub cast: Vec<CastMember>,
    pub poster: Option<String>,
    pub backdrop: Option<String>,
    pub logo: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TvEpisode {
    pub season: u32,
    pub episode: u32,
    pub name: String,
    pub overview: String,
    pub air_date: Option<String>,
    /// Image path for a still (append to an image base URL with a size).
    pub still: Option<String>,
    pub runtime_min: Option<u32>,
}

pub struct Tmdb {
    http: Arc<dyn Http>,
    credential: Credential,
    /// UI language, e.g. "en-US".
    language: String,
    /// Country whose certification is shown, e.g. "US".
    region: String,
    limit: RateLimit,
}

enum Credential {
    /// A v4 read access token, sent as a header: never in a URL.
    Bearer(String),
    /// A v3 API key, which TMDB only accepts in the query.
    ApiKey(String),
}

/// Cast kept per film.
const CAST: usize = 15;

impl Tmdb {
    pub fn new(http: Arc<dyn Http>, key: &str, language: &str, region: &str) -> Self {
        Self::with_rate(http, key, language, region, 20)
    }

    pub fn with_rate(
        http: Arc<dyn Http>,
        key: &str,
        language: &str,
        region: &str,
        requests_per_second: u32,
    ) -> Self {
        let key = key.trim();
        // v4 tokens are JWTs; v3 keys are 32 hex digits.
        let credential = if key.starts_with("eyJ") {
            Credential::Bearer(key.to_owned())
        } else {
            Credential::ApiKey(key.to_owned())
        };
        Self {
            http,
            credential,
            language: language.to_owned(),
            region: region.to_owned(),
            // TMDB allows about 50 requests a second; stay well under it.
            limit: RateLimit::per_second(requests_per_second.clamp(1, 20)),
        }
    }

    pub async fn is_paused(&self) -> bool {
        self.limit.is_paused().await
    }

    pub fn image_url(path: &str, size: &str) -> String {
        format!("{IMAGES}/{size}{path}")
    }

    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value, ProviderError> {
        let mut url = reqwest::Url::parse(&format!("{API}{path}"))
            .map_err(|e| ProviderError::Bad(e.to_string()))?;
        {
            let mut q = url.query_pairs_mut();
            for (k, v) in query {
                q.append_pair(k, v);
            }
            if let Credential::ApiKey(key) = &self.credential {
                q.append_pair("api_key", key);
            }
        }
        let mut headers = vec![("accept".to_owned(), "application/json".to_owned())];
        if let Credential::Bearer(token) = &self.credential {
            headers.push(("authorization".to_owned(), format!("Bearer {token}")));
        }
        self.limit.wait().await;
        let url = url.to_string();
        let res = self
            .http
            .get(Request {
                url: url.clone(),
                headers,
                body: None,
            })
            .await
            .map_err(ProviderError::Transport)?;
        match res.status {
            200 => serde_json::from_slice(&res.body)
                .map_err(|e| ProviderError::Bad(format!("{}: {e}", redact(&url)))),
            401 => Err(ProviderError::Auth { provider: PROVIDER }),
            404 => Err(ProviderError::NotFound),
            429 => {
                let retry_after = Duration::from_secs(res.retry_after.unwrap_or(10));
                self.limit.pause(retry_after).await;
                Err(ProviderError::RateLimited {
                    provider: PROVIDER,
                    retry_after,
                })
            }
            s if s >= 500 => Err(ProviderError::Transport(format!(
                "{PROVIDER} answered {s} for {}",
                redact(&url)
            ))),
            s => Err(ProviderError::Bad(format!(
                "{PROVIDER} answered {s} for {}",
                redact(&url)
            ))),
        }
    }

    /// Films named `title`; with a year first, then without it when that
    /// finds nothing (file names and release years disagree now and then).
    pub async fn search_movie(
        &self,
        title: &str,
        year: Option<u16>,
    ) -> Result<Vec<Candidate>, ProviderError> {
        let mut query = vec![
            ("query", title.to_owned()),
            ("include_adult", "false".to_owned()),
            ("language", self.language.clone()),
        ];
        if let Some(y) = year {
            query.push(("year", y.to_string()));
        }
        let found = parse_search(&self.get("/search/movie", &query).await?);
        if found.is_empty() && year.is_some() {
            query.pop();
            return Ok(parse_search(&self.get("/search/movie", &query).await?));
        }
        Ok(found)
    }

    /// TV series named `title`; with the first-air year, then without.
    pub async fn search_tv(
        &self,
        title: &str,
        year: Option<u16>,
    ) -> Result<Vec<Candidate>, ProviderError> {
        let mut query = vec![
            ("query", title.to_owned()),
            ("include_adult", "false".to_owned()),
            ("language", self.language.clone()),
        ];
        if let Some(y) = year {
            query.push(("first_air_date_year", y.to_string()));
        }
        let found = parse_tv_search(&self.get("/search/tv", &query).await?);
        if found.is_empty() && year.is_some() {
            query.pop();
            return Ok(parse_tv_search(&self.get("/search/tv", &query).await?));
        }
        Ok(found)
    }

    pub async fn tv(&self, id: u64) -> Result<TvDetails, ProviderError> {
        let lang = self.language.split('-').next().unwrap_or("en").to_owned();
        let query = [
            ("language", self.language.clone()),
            (
                "append_to_response",
                "external_ids,images,content_ratings,credits".to_owned(),
            ),
            ("include_image_language", format!("{lang},null,en")),
        ];
        let json = self.get(&format!("/tv/{id}"), &query).await?;
        Ok(parse_tv(&json, &lang, &self.region))
    }

    /// One season's episodes.
    pub async fn season(&self, id: u64, season: u32) -> Result<Vec<TvEpisode>, ProviderError> {
        let json = self
            .get(
                &format!("/tv/{id}/season/{season}"),
                &[("language", self.language.clone())],
            )
            .await?;
        Ok(parse_season(&json))
    }

    pub async fn episode_group(
        &self,
        id: &str,
        show: u64,
    ) -> Result<Vec<Vec<TvEpisode>>, ProviderError> {
        if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(ProviderError::Bad("invalid TMDB episode group ID".into()));
        }
        let json = self
            .get(
                &format!("/tv/episode_group/{id}"),
                &[("language", self.language.clone())],
            )
            .await?;
        parse_episode_group(&json, show)
    }

    /// The TMDB film for an IMDb id (from an NFO that names only that).
    pub async fn find_by_imdb(&self, imdb_id: &str) -> Result<Option<u64>, ProviderError> {
        let json = self
            .get(
                &format!("/find/{imdb_id}"),
                &[("external_source", "imdb_id".to_owned())],
            )
            .await?;
        Ok(json["movie_results"].get(0).and_then(|m| m["id"].as_u64()))
    }

    pub async fn movie(&self, id: u64) -> Result<MovieDetails, ProviderError> {
        let lang = self.language.split('-').next().unwrap_or("en").to_owned();
        let query = [
            ("language", self.language.clone()),
            (
                "append_to_response",
                "credits,images,release_dates,external_ids".to_owned(),
            ),
            // Images in the UI language, without text, and English.
            ("include_image_language", format!("{lang},null,en")),
        ];
        let json = self.get(&format!("/movie/{id}"), &query).await?;
        Ok(parse_movie(&json, &lang, &self.region))
    }
}

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

fn year_of(date: &Value) -> Option<u16> {
    date.as_str()
        .and_then(|d| d.get(..4))
        .and_then(|y| y.parse().ok())
}

pub fn parse_search(json: &Value) -> Vec<Candidate> {
    json["results"]
        .as_array()
        .map(|results| {
            results
                .iter()
                .filter_map(|r| {
                    Some(Candidate {
                        id: r["id"].as_u64()?,
                        title: str_of(&r["title"]),
                        original_title: str_of(&r["original_title"]),
                        year: year_of(&r["release_date"]),
                        popularity: r["popularity"].as_f64().unwrap_or(0.0),
                        poster_path: r["poster_path"].as_str().map(str::to_owned),
                        alt_titles: Vec::new(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The best image of a kind: languages in order of preference, then votes.
fn pick_image(images: &Value, kind: &str, languages: &[Option<&str>]) -> Option<String> {
    let list = images[kind].as_array()?;
    languages.iter().find_map(|want| {
        list.iter()
            .filter(|i| i["iso_639_1"].as_str() == *want)
            .max_by(|a, b| {
                a["vote_average"]
                    .as_f64()
                    .unwrap_or(0.0)
                    .total_cmp(&b["vote_average"].as_f64().unwrap_or(0.0))
            })
            .and_then(|i| i["file_path"].as_str().map(str::to_owned))
    })
}

/// A certification for `region`: theatrical release first, any release
/// type after that.
fn certification(json: &Value, region: &str) -> Option<String> {
    let releases = json["release_dates"]["results"]
        .as_array()?
        .iter()
        .find(|r| r["iso_3166_1"] == region)?["release_dates"]
        .as_array()?;
    let rated = |r: &&Value| !r["certification"].as_str().unwrap_or("").is_empty();
    releases
        .iter()
        .filter(rated)
        .find(|r| r["type"] == 3)
        .or_else(|| releases.iter().find(rated))
        .map(|r| str_of(&r["certification"]))
}

pub fn parse_tv_search(json: &Value) -> Vec<Candidate> {
    json["results"]
        .as_array()
        .map(|results| {
            results
                .iter()
                .filter_map(|r| {
                    Some(Candidate {
                        id: r["id"].as_u64()?,
                        title: str_of(&r["name"]),
                        original_title: str_of(&r["original_name"]),
                        year: year_of(&r["first_air_date"]),
                        popularity: r["popularity"].as_f64().unwrap_or(0.0),
                        poster_path: r["poster_path"].as_str().map(str::to_owned),
                        alt_titles: Vec::new(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_tv(json: &Value, lang: &str, region: &str) -> TvDetails {
    let images = &json["images"];
    let ui = Some(lang);
    TvDetails {
        id: json["id"].as_u64().unwrap_or(0),
        name: str_of(&json["name"]),
        original_name: str_of(&json["original_name"]),
        overview: str_of(&json["overview"]),
        first_air_date: json["first_air_date"]
            .as_str()
            .filter(|d| !d.is_empty())
            .map(str::to_owned),
        year: year_of(&json["first_air_date"]),
        status: json["status"].as_str().map(str::to_owned),
        vote_average: json["vote_average"]
            .as_f64()
            .filter(|_| json["vote_count"].as_u64().unwrap_or(0) > 0),
        next_episode: json["next_episode_to_air"]["episode_number"]
            .as_u64()
            .map(|n| n as u32),
        next_air_date: json["next_episode_to_air"]["air_date"]
            .as_str()
            .map(str::to_owned),
        genres: json["genres"]
            .as_array()
            .map(|g| g.iter().map(|g| str_of(&g["name"])).collect())
            .unwrap_or_default(),
        imdb_id: json["external_ids"]["imdb_id"]
            .as_str()
            .filter(|i| i.starts_with("tt"))
            .map(str::to_owned),
        certification: json["content_ratings"]["results"]
            .as_array()
            .and_then(|r| r.iter().find(|r| r["iso_3166_1"] == region))
            .and_then(|r| r["rating"].as_str())
            .filter(|r| !r.is_empty())
            .map(str::to_owned),
        seasons: json["seasons"]
            .as_array()
            .map(|s| {
                s.iter()
                    .filter_map(|s| {
                        Some((
                            s["season_number"].as_u64()? as u32,
                            s["episode_count"].as_u64().unwrap_or(0) as u32,
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        season_dates: json["seasons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|season| {
                Some((
                    season["season_number"].as_u64()? as u32,
                    season["air_date"].as_str()?.to_owned(),
                ))
            })
            .collect(),
        cast: parse_cast(json),
        poster: pick_image(images, "posters", &[ui, None, Some("en")])
            .or_else(|| json["poster_path"].as_str().map(str::to_owned)),
        backdrop: pick_image(images, "backdrops", &[None, ui, Some("en")])
            .or_else(|| json["backdrop_path"].as_str().map(str::to_owned)),
        logo: pick_image(images, "logos", &[ui, Some("en"), None]),
    }
}

fn parse_episode_group(json: &Value, show: u64) -> Result<Vec<Vec<TvEpisode>>, ProviderError> {
    let mut groups: Vec<_> = json["groups"].as_array().into_iter().flatten().collect();
    groups.sort_by_key(|g| g["order"].as_u64().unwrap_or(u64::MAX));
    let mut seasons = Vec::new();
    let mut season = 1;
    for group in groups {
        let mut episodes: Vec<_> = group["episodes"].as_array().into_iter().flatten().collect();
        if episodes.is_empty() {
            continue;
        }
        if episodes
            .iter()
            .any(|e| e["show_id"].as_u64().is_some_and(|id| id != show))
        {
            return Err(ProviderError::Bad(
                "TMDB episode group is for another show".into(),
            ));
        }
        episodes.sort_by_key(|e| e["order"].as_u64().unwrap_or(u64::MAX));
        let number = if episodes
            .iter()
            .all(|e| e["season_number"].as_u64() == Some(0))
        {
            0
        } else {
            let number = season;
            season += 1;
            number
        };
        seasons.push(
            (1..)
                .zip(episodes)
                .map(|(episode, e)| parse_episode(e, number, episode))
                .collect(),
        );
    }
    Ok(seasons)
}

pub fn parse_season(json: &Value) -> Vec<TvEpisode> {
    json["episodes"]
        .as_array()
        .map(|eps| {
            eps.iter()
                .filter_map(|e| {
                    Some(parse_episode(
                        e,
                        e["season_number"].as_u64()? as u32,
                        e["episode_number"].as_u64()? as u32,
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_episode(e: &Value, season: u32, episode: u32) -> TvEpisode {
    TvEpisode {
        season,
        episode,
        name: str_of(&e["name"]),
        overview: str_of(&e["overview"]),
        air_date: e["air_date"]
            .as_str()
            .filter(|d| !d.is_empty())
            .map(str::to_owned),
        still: e["still_path"].as_str().map(str::to_owned),
        runtime_min: e["runtime"].as_u64().filter(|&r| r > 0).map(|r| r as u32),
    }
}

pub fn parse_movie(json: &Value, lang: &str, region: &str) -> MovieDetails {
    let crew = json["credits"]["crew"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let crew_named = |jobs: &[&str]| -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for c in &crew {
            let name = str_of(&c["name"]);
            if jobs.contains(&c["job"].as_str().unwrap_or("")) && !names.contains(&name) {
                names.push(name);
            }
        }
        names
    };
    let images = &json["images"];
    let ui = Some(lang);
    MovieDetails {
        id: json["id"].as_u64().unwrap_or(0),
        title: str_of(&json["title"]),
        original_title: str_of(&json["original_title"]),
        overview: str_of(&json["overview"]),
        tagline: str_of(&json["tagline"]),
        runtime_min: json["runtime"]
            .as_u64()
            .filter(|&r| r > 0)
            .map(|r| r as u32),
        release_date: json["release_date"]
            .as_str()
            .filter(|d| !d.is_empty())
            .map(str::to_owned),
        year: year_of(&json["release_date"]),
        genres: json["genres"]
            .as_array()
            .map(|g| g.iter().map(|g| str_of(&g["name"])).collect())
            .unwrap_or_default(),
        collection: json["belongs_to_collection"]["name"]
            .as_str()
            .map(str::to_owned),
        imdb_id: json["imdb_id"]
            .as_str()
            .or(json["external_ids"]["imdb_id"].as_str())
            .filter(|i| i.starts_with("tt"))
            .map(str::to_owned),
        vote_average: json["vote_average"]
            .as_f64()
            .filter(|_| json["vote_count"].as_u64().unwrap_or(0) > 0),
        vote_count: json["vote_count"].as_u64().unwrap_or(0) as u32,
        certification: certification(json, region),
        cast: parse_cast(json),
        directors: crew_named(&["Director"]),
        writers: crew_named(&["Screenplay", "Writer", "Story", "Novel"]),
        poster: pick_image(images, "posters", &[ui, None, Some("en")])
            .or_else(|| json["poster_path"].as_str().map(str::to_owned)),
        // Text-free backdrops suit a hero with a title drawn over it.
        backdrop: pick_image(images, "backdrops", &[None, ui, Some("en")])
            .or_else(|| json["backdrop_path"].as_str().map(str::to_owned)),
        logo: pick_image(images, "logos", &[ui, Some("en"), None]),
    }
}

fn parse_cast(json: &Value) -> Vec<CastMember> {
    json["credits"]["cast"]
        .as_array()
        .into_iter()
        .flatten()
        .take(CAST)
        .filter_map(|c| {
            let name = c["name"].as_str()?.trim();
            (!name.is_empty()).then(|| CastMember {
                name: name.to_owned(),
                character: str_of(&c["character"]),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn alternate_episode_order_keeps_specials_out_of_regular_seasons() {
        let group = json!({"groups": [
            {"order": 2, "episodes": [{"show_id": 42, "season_number": 1, "order": 0, "name": "Third"}]},
            {"order": 0, "episodes": [{"show_id": 42, "season_number": 0, "order": 0, "name": "Special"}]},
            {"order": 1, "episodes": [
                {"show_id": 42, "season_number": 2, "order": 1, "name": "Second"},
                {"show_id": 42, "season_number": 2, "order": 0, "name": "First"}
            ]}
        ]});
        let seasons = parse_episode_group(&group, 42).unwrap();
        let order: Vec<_> = seasons
            .iter()
            .flatten()
            .map(|e| (e.season, e.episode, e.name.as_str()))
            .collect();
        assert_eq!(
            order,
            [
                (0, 1, "Special"),
                (1, 1, "First"),
                (1, 2, "Second"),
                (2, 1, "Third")
            ]
        );
        assert!(parse_episode_group(&group, 43).is_err());
    }

    fn heat() -> Value {
        json!({
            "id": 949, "title": "Heat", "original_title": "Heat", "imdb_id": "tt0113277",
            "overview": "Obsessive master thief Neil McCauley…", "tagline": "A Los Angeles crime saga",
            "runtime": 170, "release_date": "1995-12-15", "vote_average": 7.9, "vote_count": 7000,
            "genres": [{"id": 28, "name": "Action"}, {"id": 80, "name": "Crime"}],
            "belongs_to_collection": null,
            "poster_path": "/fallback.jpg", "backdrop_path": "/fallback-bd.jpg",
            "credits": {
                "cast": [
                    {"name": "Al Pacino", "character": "Lt. Vincent Hanna", "order": 0},
                    {"name": "Robert De Niro", "character": "Neil McCauley", "order": 1}
                ],
                "crew": [
                    {"name": "Michael Mann", "job": "Director"},
                    {"name": "Michael Mann", "job": "Screenplay"},
                    {"name": "Michael Mann", "job": "Producer"}
                ]
            },
            "images": {
                "posters": [
                    {"file_path": "/fr.jpg", "iso_639_1": "fr", "vote_average": 9.0},
                    {"file_path": "/en-low.jpg", "iso_639_1": "en", "vote_average": 5.0},
                    {"file_path": "/en-high.jpg", "iso_639_1": "en", "vote_average": 6.0}
                ],
                "backdrops": [
                    {"file_path": "/bd-en.jpg", "iso_639_1": "en", "vote_average": 9.0},
                    {"file_path": "/bd-clean.jpg", "iso_639_1": null, "vote_average": 5.0}
                ],
                "logos": [{"file_path": "/logo.png", "iso_639_1": "en", "vote_average": 5.0}]
            },
            "release_dates": {"results": [
                {"iso_3166_1": "DE", "release_dates": [{"certification": "16", "type": 3}]},
                {"iso_3166_1": "US", "release_dates": [
                    {"certification": "", "type": 1},
                    {"certification": "R", "type": 3}
                ]}
            ]}
        })
    }

    #[test]
    fn details() {
        let m = parse_movie(&heat(), "en", "US");
        assert_eq!(
            (m.id, m.title.as_str(), m.year, m.runtime_min),
            (949, "Heat", Some(1995), Some(170))
        );
        assert_eq!(m.imdb_id.as_deref(), Some("tt0113277"));
        assert_eq!(m.genres, ["Action", "Crime"]);
        assert_eq!(m.certification.as_deref(), Some("R"));
        assert_eq!(m.directors, ["Michael Mann"]);
        assert_eq!(m.writers, ["Michael Mann"]);
        assert_eq!(m.cast[1].character, "Neil McCauley");
        assert_eq!(
            m.poster.as_deref(),
            Some("/en-high.jpg"),
            "UI language, best voted"
        );
        assert_eq!(
            m.backdrop.as_deref(),
            Some("/bd-clean.jpg"),
            "text-free first"
        );
        assert_eq!(m.logo.as_deref(), Some("/logo.png"));
    }

    #[test]
    fn certification_falls_back_and_regions_differ() {
        assert_eq!(
            parse_movie(&heat(), "en", "DE").certification.as_deref(),
            Some("16")
        );
        assert_eq!(parse_movie(&heat(), "en", "JP").certification, None);
    }

    #[test]
    fn sparse_records_do_not_panic() {
        let m = parse_movie(
            &json!({"id": 1, "title": "X", "runtime": 0, "vote_count": 0, "vote_average": 0.0}),
            "en",
            "US",
        );
        assert_eq!(
            (m.runtime_min, m.vote_average, m.poster),
            (None, None, None)
        );
    }

    #[test]
    fn tv_series_and_seasons() {
        let tv = parse_tv(
            &json!({
                "id": 1396, "name": "Breaking Bad", "original_name": "Breaking Bad", "overview": "A chemistry teacher…",
                "first_air_date": "2008-01-20", "status": "Ended", "genres": [{"name": "Drama"}, {"name": "Crime"}],
                "external_ids": {"imdb_id": "tt0903747"},
                "content_ratings": {"results": [{"iso_3166_1": "US", "rating": "TV-MA"}]},
                "seasons": [{"season_number": 0, "episode_count": 9}, {"season_number": 1, "episode_count": 7}],
                "poster_path": "/bb.jpg", "images": {"posters": [], "backdrops": [], "logos": []}
            }),
            "en",
            "US",
        );
        assert_eq!(
            (tv.year, tv.status.as_deref(), tv.certification.as_deref()),
            (Some(2008), Some("Ended"), Some("TV-MA"))
        );
        assert_eq!(tv.seasons, [(0, 9), (1, 7)]);
        assert_eq!(tv.poster.as_deref(), Some("/bb.jpg"));
        let eps = parse_season(&json!({"episodes": [
            {"season_number": 1, "episode_number": 1, "name": "Pilot", "overview": "…", "air_date": "2008-01-20", "still_path": "/s1.jpg", "runtime": 58},
            {"season_number": 1, "episode_number": 2, "name": "Cat's in the Bag...", "air_date": "", "still_path": null}
        ]}));
        assert_eq!(
            eps[0],
            TvEpisode {
                season: 1,
                episode: 1,
                name: "Pilot".into(),
                overview: "…".into(),
                air_date: Some("2008-01-20".into()),
                still: Some("/s1.jpg".into()),
                runtime_min: Some(58)
            }
        );
        assert_eq!(
            (eps[1].air_date.clone(), eps[1].still.clone()),
            (None, None)
        );
        let found = parse_tv_search(
            &json!({"results": [{"id": 1396, "name": "Breaking Bad", "original_name": "Breaking Bad", "first_air_date": "2008-01-20", "popularity": 300}]}),
        );
        assert_eq!((found[0].id, found[0].year), (1396, Some(2008)));
    }

    #[test]
    fn search_results() {
        let found = parse_search(&json!({"results": [
            {"id": 949, "title": "Heat", "original_title": "Heat", "release_date": "1995-12-15", "popularity": 40.5},
            {"id": 5, "title": "Heat", "original_title": "Heat", "release_date": "", "popularity": 1.0}
        ]}));
        assert_eq!(found[0].year, Some(1995));
        assert_eq!(found[1].year, None);
    }

    struct Canned(Vec<(u16, &'static str)>, std::sync::Mutex<Vec<String>>);
    impl Http for Canned {
        fn get(
            &self,
            req: Request,
        ) -> crate::http::BoxFuture<'_, Result<crate::http::Response, String>> {
            self.1.lock().unwrap().push(req.url.clone());
            let n = self.1.lock().unwrap().len() - 1;
            let (status, body) = self.0[n.min(self.0.len() - 1)];
            Box::pin(async move {
                Ok(crate::http::Response {
                    status,
                    retry_after: Some(3),
                    body: body.as_bytes().to_vec(),
                })
            })
        }
    }

    #[tokio::test]
    async fn searches_again_without_the_year() {
        let http = Arc::new(Canned(
            vec![
                (200, r#"{"results":[]}"#),
                (
                    200,
                    r#"{"results":[{"id":7,"title":"Q","release_date":"2001-01-01"}]}"#,
                ),
            ],
            Default::default(),
        ));
        let tmdb = Tmdb::new(
            http.clone(),
            "0123456789abcdef0123456789abcdef",
            "en-US",
            "US",
        );
        let found = tmdb.search_movie("Q", Some(2000)).await.unwrap();
        assert_eq!(found[0].id, 7);
        let urls = http.1.lock().unwrap();
        assert!(urls[0].contains("year=2000") && !urls[1].contains("year="));
        assert!(urls[0].contains("api_key="), "v3 keys go in the query");
    }

    #[tokio::test]
    async fn bearer_tokens_stay_out_of_urls_and_errors_map() {
        let http = Arc::new(Canned(vec![(401, "{}")], Default::default()));
        let tmdb = Tmdb::new(http.clone(), "eyJhbGciOiJIUzI1NiJ9.token", "en-US", "US");
        assert!(matches!(
            tmdb.movie(1).await,
            Err(ProviderError::Auth { .. })
        ));
        assert!(!http.1.lock().unwrap()[0].contains("eyJ"));

        let http = Arc::new(Canned(vec![(429, "{}")], Default::default()));
        let tmdb = Tmdb::new(http, "eyJx", "en-US", "US");
        match tmdb.movie(1).await {
            Err(ProviderError::RateLimited { retry_after, .. }) => {
                assert_eq!(retry_after.as_secs(), 3)
            }
            other => panic!("{other:?}"),
        }
    }
}
