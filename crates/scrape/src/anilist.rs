//! AniList (anilist.co) for anime: identity, titles in three languages,
//! format (TV or film), art, airing status (plan.md 4.5). GraphQL over POST,
//! no key. Ported from Atrium's anilist.cpp.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::error::ProviderError;
use crate::http::{Http, Request};
use crate::limit::RateLimit;
use crate::score::{self, ACCEPT, Candidate, TIE};

const API: &str = "https://graphql.anilist.co";
const PROVIDER: &str = "AniList";

const FIELDS: &str =
    "id format episodes status seasonYear startDate { year month day } countryOfOrigin
    title { romaji english native } synonyms coverImage { extraLarge large } bannerImage
    description(asHtml: false) genres averageScore popularity
    nextAiringEpisode { episode airingAt }
    relations { edges { relationType node { id format type } } }";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Media {
    pub id: u64,
    pub romaji: String,
    pub english: Option<String>,
    pub native: Option<String>,
    pub synonyms: Vec<String>,
    /// TV, TV_SHORT, MOVIE, OVA, ONA, SPECIAL, MUSIC.
    pub format: Option<String>,
    pub episodes: Option<u32>,
    /// FINISHED, RELEASING, NOT_YET_RELEASED, CANCELLED, HIATUS.
    pub status: Option<String>,
    pub year: Option<u16>,
    /// YYYY-MM-DD as far as known.
    pub start_date: Option<String>,
    pub country: Option<String>,
    pub cover: Option<String>,
    pub banner: Option<String>,
    pub description: Option<String>,
    pub genres: Vec<String>,
    /// 0–100.
    pub average_score: Option<u32>,
    pub popularity: u32,
    pub next_episode: Option<u32>,
    /// Unix seconds.
    pub next_airing_at: Option<i64>,
    /// Ids of anime entries this one continues into (TV formats only).
    pub sequels: Vec<u64>,
}

/// Which of an anime's titles to show (`[scrape] anime_titles`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TitleLanguage {
    /// "Frieren: Beyond Journey's End".
    #[default]
    English,
    /// "Sousou no Frieren".
    Romaji,
    /// "葬送のフリーレン".
    Native,
}

impl TitleLanguage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::English => "english",
            Self::Romaji => "romaji",
            Self::Native => "native",
        }
    }
}

impl Media {
    /// The title to show: the one asked for, else English, romaji, native
    /// in that order (romaji always exists).
    pub fn title(&self, lang: TitleLanguage) -> &str {
        let english = self.english.as_deref().filter(|t| !t.is_empty());
        let native = self.native.as_deref().filter(|t| !t.is_empty());
        let romaji = Some(self.romaji.as_str());
        let order = match lang {
            TitleLanguage::English => [english, romaji, native],
            TitleLanguage::Romaji => [romaji, english, native],
            TitleLanguage::Native => [native, english, romaji],
        };
        order.into_iter().flatten().next().unwrap_or(&self.romaji)
    }

    /// Every name the entry goes by.
    pub fn titles(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.romaji.as_str())
            .chain(self.english.as_deref())
            .chain(self.native.as_deref())
            .chain(self.synonyms.iter().map(String::as_str))
    }

    pub fn is_film(&self) -> bool {
        self.format.as_deref() == Some("MOVIE")
    }

    pub fn candidate(&self) -> Candidate {
        let mut alt: Vec<String> = self
            .english
            .iter()
            .chain(self.native.iter())
            .cloned()
            .collect();
        alt.extend(self.synonyms.iter().cloned());
        Candidate {
            id: self.id,
            title: self.romaji.clone(),
            original_title: self.english.clone().unwrap_or_default(),
            year: self.year,
            popularity: self.popularity as f64,
            poster_path: self.cover.clone(),
            alt_titles: alt,
        }
    }
}

pub struct AniList {
    http: Arc<dyn Http>,
    limit: RateLimit,
}

impl AniList {
    pub fn new(http: Arc<dyn Http>) -> Self {
        Self::with_gap(http, Duration::from_millis(2500))
    }

    pub fn with_gap(http: Arc<dyn Http>, gap: Duration) -> Self {
        // AniList allows 90 a minute (less when degraded); Atrium's tested
        // pace keeps well under it.
        Self {
            http,
            limit: RateLimit::new(gap.max(Duration::from_millis(2500))),
        }
    }

    pub async fn is_paused(&self) -> bool {
        self.limit.is_paused().await
    }

    async fn query(&self, query: &str, variables: Value) -> Result<Value, ProviderError> {
        let body = json!({ "query": query, "variables": variables }).to_string();
        self.limit.wait().await;
        let res = self
            .http
            .get(Request {
                url: API.into(),
                headers: vec![("accept".into(), "application/json".into())],
                body: Some(body),
            })
            .await
            .map_err(ProviderError::Transport)?;
        let json: Value = serde_json::from_slice(&res.body)
            .map_err(|e| ProviderError::Bad(format!("{PROVIDER} sent invalid JSON: {e}")))?;
        let error_status = json["errors"]
            .get(0)
            .and_then(|e| e["status"].as_u64())
            .map(|s| s as u16);
        match error_status.unwrap_or(res.status) {
            200 => Ok(json),
            404 => Err(ProviderError::NotFound),
            429 => {
                let retry_after = Duration::from_secs(res.retry_after.unwrap_or(60));
                self.limit.pause(retry_after).await;
                Err(ProviderError::RateLimited {
                    provider: PROVIDER,
                    retry_after,
                })
            }
            s if s >= 500 => Err(ProviderError::Transport(format!("{PROVIDER} answered {s}"))),
            s => Err(ProviderError::Bad(format!(
                "{PROVIDER} answered {s}: {}",
                json["errors"][0]["message"].as_str().unwrap_or("")
            ))),
        }
    }

    /// Up to eight anime named `title`, best match first by AniList's own
    /// ranking.
    pub async fn search(&self, title: &str) -> Result<Vec<Media>, ProviderError> {
        let q = format!(
            "query ($search: String) {{ Page(perPage: 8) {{ media(search: $search, type: ANIME, sort: SEARCH_MATCH) {{ {FIELDS} }} }} }}"
        );
        let json = self.query(&q, json!({ "search": title })).await?;
        Ok(json["data"]["Page"]["media"]
            .as_array()
            .map(|m| m.iter().map(parse_media).collect())
            .unwrap_or_default())
    }

    pub async fn media(&self, id: u64) -> Result<Media, ProviderError> {
        let q = format!("query ($id: Int) {{ Media(id: $id, type: ANIME) {{ {FIELDS} }} }}");
        let json = self.query(&q, json!({ "id": id })).await?;
        match &json["data"]["Media"] {
            Value::Null => Err(ProviderError::NotFound),
            m => Ok(parse_media(m)),
        }
    }
}

fn opt_str(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// AniList descriptions carry `<br>`, `<i>` and the like even as plain text.
pub fn strip_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // A line break separates words even with no newline after it.
    let text = ["<br>", "<br/>", "<br />", "<BR>"]
        .iter()
        .fold(text.to_owned(), |t, br| t.replace(br, " "));
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&#039;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    // "(Source: Crunchyroll)" notes trail many descriptions.
    let trimmed = match out.rfind("(Source:") {
        Some(at) if out[at..].len() < 80 => &out[..at],
        _ => &out,
    };
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn parse_media(m: &Value) -> Media {
    let date = &m["startDate"];
    let start_date =
        date["year"]
            .as_u64()
            .map(|y| match (date["month"].as_u64(), date["day"].as_u64()) {
                (Some(mo), Some(d)) => format!("{y}-{mo:02}-{d:02}"),
                (Some(mo), None) => format!("{y}-{mo:02}"),
                _ => y.to_string(),
            });
    let year = m["seasonYear"]
        .as_u64()
        .or(date["year"].as_u64())
        .map(|y| y as u16);
    let tv = |f: &Value| matches!(f.as_str(), Some("TV" | "TV_SHORT" | "ONA"));
    let sequels = m["relations"]["edges"]
        .as_array()
        .map(|edges| {
            edges
                .iter()
                .filter(|e| {
                    e["relationType"] == "SEQUEL"
                        && e["node"]["type"] == "ANIME"
                        && tv(&e["node"]["format"])
                })
                .filter_map(|e| e["node"]["id"].as_u64())
                .collect()
        })
        .unwrap_or_default();
    Media {
        id: m["id"].as_u64().unwrap_or(0),
        romaji: opt_str(&m["title"]["romaji"]).unwrap_or_default(),
        english: opt_str(&m["title"]["english"]),
        native: opt_str(&m["title"]["native"]),
        synonyms: m["synonyms"]
            .as_array()
            .map(|s| s.iter().filter_map(opt_str).collect())
            .unwrap_or_default(),
        format: opt_str(&m["format"]),
        episodes: m["episodes"].as_u64().map(|e| e as u32),
        status: opt_str(&m["status"]),
        year,
        start_date,
        country: opt_str(&m["countryOfOrigin"]),
        cover: opt_str(&m["coverImage"]["extraLarge"]).or(opt_str(&m["coverImage"]["large"])),
        banner: opt_str(&m["bannerImage"]),
        description: m["description"]
            .as_str()
            .map(strip_html)
            .filter(|d| !d.is_empty()),
        genres: m["genres"]
            .as_array()
            .map(|g| g.iter().filter_map(opt_str).collect())
            .unwrap_or_default(),
        average_score: m["averageScore"].as_u64().map(|s| s as u32),
        popularity: m["popularity"].as_u64().unwrap_or(0) as u32,
        next_episode: m["nextAiringEpisode"]["episode"].as_u64().map(|e| e as u32),
        next_airing_at: m["nextAiringEpisode"]["airingAt"].as_i64(),
        sequels,
    }
}

/// The best of `found` for a folder named `title`, as `score::decide`,
/// except that a tie between entries of one sequel chain goes to the
/// earliest: "Love is War" and "Love is War?" read the same, and a folder
/// named for the show starts at its first season.
pub fn decide(title: &str, year: Option<u16>, found: &[Media]) -> Option<usize> {
    let candidates: Vec<Candidate> = found.iter().map(Media::candidate).collect();
    if let Some(i) = score::decide(title, year, &candidates) {
        return Some(i);
    }
    let scores: Vec<f64> = candidates
        .iter()
        .map(|c| score::score(title, year, c))
        .collect();
    let top = scores.iter().copied().fold(0.0, f64::max);
    let needed = if year.is_some() { ACCEPT } else { 1.0 };
    let tied: Vec<usize> = if top >= needed {
        (0..found.len())
            .filter(|&i| scores[i] >= top - TIE)
            .collect()
    } else {
        // "Erased - Boku dake ga Inai Machi": each half is exactly one of
        // the entry's titles. A half alone is not enough ("Psycho-Pass -
        // Sinners of the System" is not the TV series).
        let (a, b) = title.split_once(" - ")?;
        let (a, b) = (score::normalize(a), score::normalize(b));
        (0..found.len())
            .filter(|&i| {
                let names: Vec<String> = found[i].titles().map(score::normalize).collect();
                a != b && names.contains(&a) && names.contains(&b)
            })
            .collect()
    };
    // Seasons chain through entries that do not tie ("Gintama" → "Gintama':
    // Enchousen" → "Gintama°"), so follow sequels through all of `found`.
    let follows = |from: u64, to: u64| {
        let mut seen = vec![from];
        let mut next = vec![from];
        while let Some(id) = next.pop() {
            for m in found.iter().filter(|m| m.id == id) {
                for &s in &m.sequels {
                    if s == to {
                        return true;
                    }
                    if !seen.contains(&s) {
                        seen.push(s);
                        next.push(s);
                    }
                }
            }
        }
        false
    };
    let firsts: Vec<usize> = tied
        .iter()
        .copied()
        .filter(|&i| {
            !tied
                .iter()
                .any(|&j| j != i && follows(found[j].id, found[i].id))
        })
        .collect();
    match firsts[..] {
        [only] => Some(only),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{BoxFuture, Response};
    use crate::score::decide;

    fn frieren() -> Value {
        json!({
            "id": 154587, "format": "TV", "episodes": 28, "status": "FINISHED", "seasonYear": 2023,
            "startDate": {"year": 2023, "month": 9, "day": 29}, "countryOfOrigin": "JP",
            "title": {"romaji": "Sousou no Frieren", "english": "Frieren: Beyond Journey’s End", "native": "葬送のフリーレン"},
            "synonyms": ["Frieren at the Funeral"],
            "coverImage": {"extraLarge": "https://s4.anilist.co/cover.jpg", "large": "https://s4.anilist.co/cover-l.jpg"},
            "bannerImage": "https://s4.anilist.co/banner.jpg",
            "description": "The adventure is over…<br><br>Frieren &amp; friends.<i></i> (Source: Crunchyroll)",
            "genres": ["Adventure", "Drama", "Fantasy"], "averageScore": 90, "popularity": 400000,
            "nextAiringEpisode": null,
            "relations": {"edges": [
                {"relationType": "SEQUEL", "node": {"id": 182255, "format": "TV", "type": "ANIME"}},
                {"relationType": "SEQUEL", "node": {"id": 9, "format": "MOVIE", "type": "ANIME"}},
                {"relationType": "ADAPTATION", "node": {"id": 7, "format": "MANGA", "type": "MANGA"}}
            ]}
        })
    }

    #[test]
    fn media_fields() {
        let m = parse_media(&frieren());
        assert_eq!((m.id, m.year, m.episodes), (154587, Some(2023), Some(28)));
        assert_eq!(
            m.title(TitleLanguage::English),
            "Frieren: Beyond Journey’s End"
        );
        assert_eq!(m.title(TitleLanguage::Romaji), m.romaji);
        assert_eq!(m.title(TitleLanguage::Native), m.native.as_deref().unwrap());
        let bare = Media {
            romaji: "Mahoyome".into(),
            ..Default::default()
        };
        assert_eq!(
            [
                TitleLanguage::English,
                TitleLanguage::Romaji,
                TitleLanguage::Native
            ]
            .map(|l| bare.title(l)),
            ["Mahoyome"; 3],
            "romaji when nothing else is known"
        );
        assert_eq!(m.title(TitleLanguage::Romaji), "Sousou no Frieren");
        assert_eq!(m.start_date.as_deref(), Some("2023-09-29"));
        assert_eq!(
            m.description.as_deref(),
            Some("The adventure is over… Frieren & friends.")
        );
        assert_eq!(m.sequels, [182255], "TV sequels only");
        assert!(!m.is_film());
    }

    #[test]
    fn matching_by_any_title() {
        let m = parse_media(&frieren());
        assert_eq!(decide("Sousou no Frieren", None, &[m.candidate()]), Some(0));
        assert_eq!(
            decide("Frieren Beyond Journeys End", Some(2023), &[m.candidate()]),
            Some(0)
        );
    }

    struct Fake(u16, Value, std::sync::Mutex<Option<String>>);
    impl Http for Fake {
        fn get(&self, req: Request) -> BoxFuture<'_, Result<Response, String>> {
            *self.2.lock().unwrap() = req.body.clone();
            let res = Response {
                status: self.0,
                retry_after: Some(5),
                body: self.1.to_string().into_bytes(),
            };
            Box::pin(async move { Ok(res) })
        }
    }

    #[tokio::test]
    async fn search_posts_graphql_and_maps_errors() {
        let fake = Arc::new(Fake(
            200,
            json!({"data": {"Page": {"media": [frieren()]}}}),
            Default::default(),
        ));
        let found = AniList::new(fake.clone()).search("Frieren").await.unwrap();
        assert_eq!(found[0].id, 154587);
        let body = fake.2.lock().unwrap().clone().unwrap();
        assert!(body.contains("\"search\":\"Frieren\"") && body.contains("type: ANIME"));

        let limited = Arc::new(Fake(
            429,
            json!({"errors": [{"message": "Too Many Requests.", "status": 429}], "data": null}),
            Default::default(),
        ));
        assert!(matches!(
            AniList::new(limited).search("x").await,
            Err(ProviderError::RateLimited { .. })
        ));
        let missing = Arc::new(Fake(
            404,
            json!({"errors": [{"message": "Not Found.", "status": 404}], "data": {"Media": null}}),
            Default::default(),
        ));
        assert!(matches!(
            AniList::new(missing).media(1).await,
            Err(ProviderError::NotFound)
        ));
    }

    #[test]
    fn ties_in_one_sequel_chain_go_to_the_first_season() {
        let media = |id, english: &str, popularity, sequels: Vec<u64>| Media {
            id,
            romaji: format!("Kaguya-sama wa Kokurasetai {id}"),
            english: Some(english.into()),
            format: Some("TV".into()),
            popularity,
            sequels,
            ..Default::default()
        };
        let found = [
            media(112641, "Kaguya-sama: Love is War?", 441_189, vec![125367]),
            media(101921, "Kaguya-sama: Love is War", 568_621, vec![112641]),
        ];
        assert_eq!(
            super::decide("Kaguya Sama - Love Is War", None, &found),
            Some(1)
        );
        let erased = [Media {
            id: 21234,
            romaji: "Boku dake ga Inai Machi".into(),
            english: Some("ERASED".into()),
            ..Default::default()
        }];
        assert_eq!(
            super::decide("Erased - Boku dake ga Inai Machi", None, &erased),
            Some(0)
        );
        assert_eq!(
            super::decide("Erased - Sinners of the System", None, &erased),
            None
        );
        let gintama = [
            media(9969, "Gintama", 111_447, vec![15417]),
            media(20996, "Gintama", 121_135, vec![97889]),
            media(918, "Gintama", 300_969, vec![9969]),
            media(15417, "Gintama': Enchousen", 85_446, vec![20996]),
        ];
        assert_eq!(super::decide("Gintama", None, &gintama), Some(2));
        // Unrelated entries that tie stay undecided.
        let unrelated = [media(1, "Twin", 10, vec![]), media(2, "Twin", 9, vec![])];
        assert_eq!(super::decide("Twin", None, &unrelated), None);
    }
}
