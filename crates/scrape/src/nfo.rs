//! Kodi `movie.nfo` / `<file>.nfo`: the owner's own metadata, which wins
//! over any provider and locks the fields it sets (plan.md 3, S2.2).

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Fields a movie NFO can set. `None`/empty means "not in the file".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocalMovie {
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub year: Option<u16>,
    pub plot: Option<String>,
    pub tagline: Option<String>,
    pub runtime_min: Option<u32>,
    pub genres: Vec<String>,
    pub certification: Option<String>,
    pub collection: Option<String>,
    pub tmdb_id: Option<u64>,
    pub imdb_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct XmlMovie {
    title: Option<String>,
    originaltitle: Option<String>,
    year: Option<String>,
    premiered: Option<String>,
    plot: Option<String>,
    outline: Option<String>,
    tagline: Option<String>,
    runtime: Option<String>,
    genre: Vec<String>,
    mpaa: Option<String>,
    set: Option<XmlSet>,
    uniqueid: Vec<XmlUniqueId>,
    tmdbid: Option<String>,
    imdbid: Option<String>,
    id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct XmlSet {
    name: Option<String>,
    #[serde(rename = "$text")]
    text: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct XmlUniqueId {
    #[serde(rename = "@type")]
    kind: Option<String>,
    #[serde(rename = "$text")]
    value: String,
}

/// The NFO beside `video`: `<stem>.nfo` first, then `movie.nfo` in its folder.
pub fn find_movie_nfo(video: &Path) -> Option<PathBuf> {
    let own = video.with_extension("nfo");
    if own.is_file() {
        return Some(own);
    }
    let shared = video.parent()?.join("movie.nfo");
    shared.is_file().then_some(shared)
}

fn clean(s: Option<String>) -> Option<String> {
    s.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// The first `tt` followed by seven or more digits ("https" has a "tt" too).
fn imdb_id_in(text: &str) -> Option<String> {
    text.match_indices("tt").find_map(|(at, _)| {
        let digits: String = text[at + 2..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        (digits.len() >= 7).then(|| format!("tt{digits}"))
    })
}

fn tmdb_id_in_url(text: &str) -> Option<u64> {
    let at = text.find("themoviedb.org/movie/")? + "themoviedb.org/movie/".len();
    text[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

/// Parses NFO text. Kodi also accepts a file holding just a TMDB or IMDb
/// URL, so plain text yields the ids it names.
pub fn parse_movie_nfo(text: &str) -> Option<LocalMovie> {
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    if let Some(start) = trimmed.find("<movie") {
        let xml: XmlMovie = quick_xml::de::from_str(&trimmed[start..]).ok()?;
        let unique = |kinds: &[&str]| {
            xml.uniqueid
                .iter()
                .find(|u| u.kind.as_deref().is_some_and(|k| kinds.contains(&k)))
                .map(|u| u.value.trim().to_owned())
        };
        let year = clean(xml.year)
            .or(clean(xml.premiered))
            .and_then(|y| y.get(..4).and_then(|y| y.parse().ok()));
        return Some(LocalMovie {
            title: clean(xml.title),
            original_title: clean(xml.originaltitle),
            year,
            plot: clean(xml.plot).or(clean(xml.outline)),
            tagline: clean(xml.tagline),
            runtime_min: clean(xml.runtime)
                .and_then(|r| r.parse().ok())
                .filter(|&r| r > 0),
            genres: xml
                .genre
                .into_iter()
                .filter_map(|g| clean(Some(g)))
                .collect(),
            certification: clean(xml.mpaa).map(|m| m.trim_start_matches("Rated ").to_owned()),
            collection: xml.set.and_then(|s| clean(s.name).or(clean(s.text))),
            tmdb_id: unique(&["tmdb"])
                .or(clean(xml.tmdbid))
                .and_then(|id| id.parse().ok()),
            imdb_id: unique(&["imdb"])
                .or(clean(xml.imdbid))
                .or(clean(xml.id))
                .and_then(|id| imdb_id_in(&id)),
        });
    }
    let local = LocalMovie {
        tmdb_id: tmdb_id_in_url(trimmed),
        imdb_id: imdb_id_in(trimmed),
        ..Default::default()
    };
    (local.tmdb_id.is_some() || local.imdb_id.is_some()).then_some(local)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kodi_movie_nfo() {
        let nfo = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes" ?>
<movie>
    <title>Heat</title>
    <originaltitle>Heat</originaltitle>
    <year>1995</year>
    <plot>A group of professional bank robbers…</plot>
    <runtime>170</runtime>
    <mpaa>Rated R</mpaa>
    <genre>Crime</genre>
    <genre>Thriller</genre>
    <set><name>Michael Mann Collection</name></set>
    <uniqueid type="imdb">tt0113277</uniqueid>
    <uniqueid type="tmdb" default="true">949</uniqueid>
    <actor><name>Al Pacino</name></actor>
    <fileinfo><streamdetails><video><codec>hevc</codec></video></streamdetails></fileinfo>
</movie>"#;
        let m = parse_movie_nfo(nfo).unwrap();
        assert_eq!(m.title.as_deref(), Some("Heat"));
        assert_eq!(
            (m.year, m.runtime_min, m.tmdb_id),
            (Some(1995), Some(170), Some(949))
        );
        assert_eq!(m.imdb_id.as_deref(), Some("tt0113277"));
        assert_eq!(m.genres, ["Crime", "Thriller"]);
        assert_eq!(m.certification.as_deref(), Some("R"));
        assert_eq!(m.collection.as_deref(), Some("Michael Mann Collection"));
    }

    #[test]
    fn older_nfo_shapes() {
        let m = parse_movie_nfo("<movie><title>Ran</title><premiered>1985-06-01</premiered><id>tt0089881</id><tmdbid>11645</tmdbid><set>Kurosawa</set></movie>").unwrap();
        assert_eq!((m.year, m.tmdb_id), (Some(1985), Some(11645)));
        assert_eq!(m.imdb_id.as_deref(), Some("tt0089881"));
        assert_eq!(m.collection.as_deref(), Some("Kurosawa"));
    }

    #[test]
    fn url_only_nfo() {
        let m = parse_movie_nfo("https://www.themoviedb.org/movie/949-heat\n").unwrap();
        assert_eq!(m.tmdb_id, Some(949));
        let m = parse_movie_nfo("https://www.imdb.com/title/tt0113277/").unwrap();
        assert_eq!(m.imdb_id.as_deref(), Some("tt0113277"));
        assert!(parse_movie_nfo("just some notes").is_none());
    }

    #[test]
    fn malformed_xml_is_ignored() {
        assert!(parse_movie_nfo("<movie><title>Broken").is_none());
    }

    #[test]
    fn finds_the_nfo_beside_a_file() {
        let dir = std::env::temp_dir().join(format!("rpimc-nfo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("Heat (1995).mkv");
        assert_eq!(find_movie_nfo(&video), None);
        std::fs::write(dir.join("movie.nfo"), "x").unwrap();
        assert_eq!(find_movie_nfo(&video), Some(dir.join("movie.nfo")));
        std::fs::write(dir.join("Heat (1995).nfo"), "x").unwrap();
        assert_eq!(find_movie_nfo(&video), Some(dir.join("Heat (1995).nfo")));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
