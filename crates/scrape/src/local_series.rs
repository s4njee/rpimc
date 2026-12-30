//! The owner's own series metadata (plan.md 4.2, S2.2): `series.json` as
//! Atrium writes it, Kodi `tvshow.nfo`, and id tags in folder names
//! (`{tmdb-1399}`, `[tmdbid-1399]`, `{anilist-21}`). Ids found here pin the
//! match; the title and plot lock.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// What the series' folders say. Per field, `series.json` wins over
/// `tvshow.nfo`, which wins over folder-name tags.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocalSeries {
    pub title: Option<String>,
    pub plot: Option<String>,
    pub year: Option<u16>,
    pub tmdb_id: Option<u64>,
    pub anilist_id: Option<u64>,
    pub imdb_id: Option<String>,
    pub episode_group: Option<String>,
    /// `"numbering": "absolute"`: file names count episodes straight
    /// through, mapped onto TMDB's seasons by their lengths.
    pub absolute: bool,
}

impl LocalSeries {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Fills what `self` lacks from `other`.
    fn or(mut self, other: Self) -> Self {
        self.title = self.title.or(other.title);
        self.plot = self.plot.or(other.plot);
        self.year = self.year.or(other.year);
        self.tmdb_id = self.tmdb_id.or(other.tmdb_id);
        self.anilist_id = self.anilist_id.or(other.anilist_id);
        self.imdb_id = self.imdb_id.or(other.imdb_id);
        self.episode_group = self.episode_group.or(other.episode_group);
        self.absolute |= other.absolute;
        self
    }
}

fn clean(s: Option<String>) -> Option<String> {
    s.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

#[derive(Deserialize)]
struct SeriesJson {
    title: Option<String>,
    numbering: Option<String>,
    tmdb_id: Option<u64>,
    anilist_id: Option<u64>,
    #[serde(alias = "tmdb_episode_group", alias = "episode_group")]
    tmdb_episode_group_id: Option<String>,
}

/// Atrium's `series.json`. Zero ids mean "none", as Atrium writes them;
/// unknown keys (`id`) are ignored.
pub fn parse_series_json(text: &str) -> Option<LocalSeries> {
    let j: SeriesJson = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    Some(LocalSeries {
        title: clean(j.title),
        tmdb_id: j.tmdb_id.filter(|&i| i > 0),
        anilist_id: j.anilist_id.filter(|&i| i > 0),
        absolute: j.numbering.as_deref() == Some("absolute"),
        episode_group: clean(j.tmdb_episode_group_id),
        ..Default::default()
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct XmlShow {
    title: Option<String>,
    plot: Option<String>,
    outline: Option<String>,
    year: Option<String>,
    premiered: Option<String>,
    uniqueid: Vec<XmlUniqueId>,
    tmdbid: Option<String>,
    imdbid: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct XmlUniqueId {
    #[serde(rename = "@type")]
    kind: Option<String>,
    #[serde(rename = "$text")]
    value: String,
}

/// Kodi's `tvshow.nfo`.
pub fn parse_tvshow_nfo(text: &str) -> Option<LocalSeries> {
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    let start = trimmed.find("<tvshow")?;
    let xml: XmlShow = quick_xml::de::from_str(&trimmed[start..]).ok()?;
    let unique = |kind: &str| {
        xml.uniqueid
            .iter()
            .find(|u| u.kind.as_deref() == Some(kind))
            .and_then(|u| clean(Some(u.value.clone())))
    };
    Some(LocalSeries {
        title: clean(xml.title.clone()),
        plot: clean(xml.plot.clone()).or(clean(xml.outline.clone())),
        year: clean(xml.year.clone())
            .or(clean(xml.premiered.clone()))
            .and_then(|y| y.get(..4)?.parse().ok()),
        tmdb_id: unique("tmdb")
            .or(clean(xml.tmdbid.clone()))
            .and_then(|i| i.parse().ok()),
        anilist_id: unique("anilist").and_then(|i| i.parse().ok()),
        imdb_id: unique("imdb")
            .or(clean(xml.imdbid.clone()))
            .filter(|i| i.starts_with("tt")),
        absolute: false,
        episode_group: None,
    })
}

/// An episode NFO beside its video (`<stem>.nfo`, `<episodedetails>`). A
/// file holding several episodes lists several; the first describes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocalEpisode {
    pub title: Option<String>,
    pub plot: Option<String>,
    /// YYYY-MM-DD.
    pub aired: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct XmlEpisode {
    title: Option<String>,
    plot: Option<String>,
    outline: Option<String>,
    aired: Option<String>,
    premiered: Option<String>,
    season: Option<u32>,
    episode: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct XmlSeason {
    seasonnumber: Option<u32>,
    title: Option<String>,
    plot: Option<String>,
    outline: Option<String>,
}

pub fn parse_season_nfo(text: &str) -> Option<(Option<u32>, Option<String>, Option<String>)> {
    let start = text.find("<season")?;
    let season: XmlSeason = quick_xml::de::from_str(&text[start..]).ok()?;
    Some((
        season.seasonnumber,
        clean(season.title),
        clean(season.plot).or(clean(season.outline)),
    ))
}

pub fn parse_episode_nfo(text: &str) -> Option<LocalEpisode> {
    episode_blocks(text).next().and_then(local_episode)
}

/// When one file contains a range, use only the NFO block for this episode.
pub fn parse_episode_nfo_for(
    text: &str,
    season: Option<u32>,
    episode: Option<u32>,
    primary: bool,
) -> Option<LocalEpisode> {
    let mut unnumbered = None;
    for block in episode_blocks(text) {
        if block.episode.is_some()
            && block.episode == episode
            && block.season.is_none_or(|n| Some(n) == season)
        {
            return local_episode(block);
        }
        if unnumbered.is_none() && block.episode.is_none() {
            unnumbered = local_episode(block);
        }
    }
    if primary { unnumbered } else { None }
}

fn episode_blocks(text: &str) -> impl Iterator<Item = XmlEpisode> {
    text.split_inclusive("</episodedetails>")
        .filter_map(|block| {
            let start = block.find("<episodedetails")?;
            quick_xml::de::from_str(&block[start..]).ok()
        })
}

fn local_episode(xml: XmlEpisode) -> Option<LocalEpisode> {
    let aired = clean(xml.aired)
        .or(clean(xml.premiered))
        .filter(|d| d.len() == 10 && d.as_bytes()[4] == b'-' && d.as_bytes()[7] == b'-');
    let local = LocalEpisode {
        title: clean(xml.title),
        plot: clean(xml.plot).or(clean(xml.outline)),
        aired,
    };
    (local != LocalEpisode::default()).then_some(local)
}

/// The NFO beside an episode file, if any.
pub fn read_episode(video: &Path) -> Option<LocalEpisode> {
    std::fs::read_to_string(video.with_extension("nfo"))
        .ok()
        .as_deref()
        .and_then(parse_episode_nfo)
}

/// Ids tagged in a folder name, as Jellyfin and Plex name them:
/// `{tmdb-1399}`, `[tmdbid-1399]`, `{anilist-21}`, `{imdb-tt0944947}`.
pub fn folder_tags(name: &str) -> LocalSeries {
    let mut out = LocalSeries::default();
    for (open, close) in [('{', '}'), ('[', ']')] {
        for tag in name
            .split(open)
            .skip(1)
            .filter_map(|t| t.split(close).next())
        {
            let Some((key, value)) = tag.split_once(['-', '=']) else {
                continue;
            };
            let value = value.trim();
            match key.trim().to_ascii_lowercase().as_str() {
                "tmdb" | "tmdbid" => out.tmdb_id = out.tmdb_id.or(value.parse().ok()),
                "anilist" | "anilistid" => out.anilist_id = out.anilist_id.or(value.parse().ok()),
                "imdb" | "imdbid" if value.starts_with("tt") => {
                    out.imdb_id = out.imdb_id.or(Some(value.to_owned()))
                }
                _ => {}
            }
        }
    }
    out
}

/// Everything the folders of one series say, reading `series.json` and
/// `tvshow.nfo` inside each (a series can span several release folders).
pub fn read(folders: &[PathBuf]) -> LocalSeries {
    read_with(folders, |path| std::fs::read_to_string(path).ok())
}

pub fn read_with(folders: &[PathBuf], read_file: impl Fn(&Path) -> Option<String>) -> LocalSeries {
    let mut json = LocalSeries::default();
    let mut nfo = LocalSeries::default();
    let mut tags = LocalSeries::default();
    for dir in folders {
        if let Some(j) = read_file(&dir.join("series.json"))
            .as_deref()
            .and_then(parse_series_json)
        {
            json = json.or(j);
        }
        if let Some(n) = read_file(&dir.join("tvshow.nfo"))
            .as_deref()
            .and_then(parse_tvshow_nfo)
        {
            nfo = nfo.or(n);
        }
        if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
            tags = tags.or(folder_tags(name));
        }
    }
    json.or(nfo).or(tags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atrium_series_json() {
        let j = parse_series_json(
            r#"{"title": "My Series", "id": "tvdb:12345", "numbering": "absolute", "tmdb_id": 123, "anilist_id": 0}"#,
        )
        .unwrap();
        assert_eq!(
            (j.title.as_deref(), j.tmdb_id, j.anilist_id, j.absolute),
            (Some("My Series"), Some(123), None, true)
        );
        assert!(parse_series_json("{broken").is_none());
        assert!(parse_series_json("{}").unwrap().is_empty());
    }

    #[test]
    fn kodi_tvshow_nfo() {
        let n = parse_tvshow_nfo(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<tvshow>
  <title>Severance</title>
  <plot>Mark leads a team.</plot>
  <premiered>2022-02-17</premiered>
  <uniqueid type="tmdb" default="true">95396</uniqueid>
  <uniqueid type="imdb">tt11280740</uniqueid>
  <uniqueid type="anilist">21</uniqueid>
  <episodeguide>{"tmdb": "95396"}</episodeguide>
</tvshow>"#,
        )
        .unwrap();
        assert_eq!(
            (n.title.as_deref(), n.year, n.tmdb_id, n.anilist_id),
            (Some("Severance"), Some(2022), Some(95396), Some(21))
        );
        assert_eq!(n.imdb_id.as_deref(), Some("tt11280740"));
        assert!(parse_tvshow_nfo("<movie><title>No</title></movie>").is_none());
    }

    #[test]
    fn kodi_episode_nfo() {
        let e = parse_episode_nfo(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<episodedetails>
  <title>Good News About Hell</title>
  <season>1</season><episode>1</episode>
  <plot>Mark is promoted.</plot>
  <aired>2022-02-17</aired>
</episodedetails>
<episodedetails><title>Half Loop</title></episodedetails>"#,
        )
        .unwrap();
        assert_eq!(
            (e.title.as_deref(), e.plot.as_deref(), e.aired.as_deref()),
            (
                Some("Good News About Hell"),
                Some("Mark is promoted."),
                Some("2022-02-17")
            )
        );
        assert_eq!(
            parse_episode_nfo("<episodedetails><aired>soon</aired></episodedetails>"),
            None
        );
        assert_eq!(parse_episode_nfo("<tvshow><title>x</title></tvshow>"), None);
        let combined = "<episodedetails><episode>1</episode><title>First</title></episodedetails><episodedetails><episode>2</episode><title>Second</title></episodedetails>";
        assert_eq!(
            parse_episode_nfo_for(combined, Some(1), Some(2), false)
                .unwrap()
                .title
                .as_deref(),
            Some("Second")
        );
        assert!(parse_episode_nfo_for(combined, Some(1), Some(3), false).is_none());
    }

    #[test]
    fn ids_tagged_in_folder_names() {
        let t = folder_tags("Game of Thrones (2011) {tmdb-1399} [imdbid-tt0944947]");
        assert_eq!(
            (t.tmdb_id, t.imdb_id.as_deref()),
            (Some(1399), Some("tt0944947"))
        );
        assert_eq!(folder_tags("One Piece [anilistid-21]").anilist_id, Some(21));
        assert!(folder_tags("[SubsPlease] Spy x Family (01-25) [1080p]").is_empty());
    }

    #[test]
    fn json_beats_nfo_beats_tags() {
        let dir = std::env::temp_dir().join(format!("rpimc-local-series-{}", std::process::id()));
        let tagged = dir.join("Show {tmdb-3} {anilist-30}");
        std::fs::create_dir_all(&tagged).unwrap();
        std::fs::write(tagged.join("series.json"), r#"{"tmdb_id": 1}"#).unwrap();
        std::fs::write(
            tagged.join("tvshow.nfo"),
            r#"<tvshow><title>From NFO</title><uniqueid type="tmdb">2</uniqueid></tvshow>"#,
        )
        .unwrap();
        let l = read(&[tagged]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            (l.tmdb_id, l.title.as_deref(), l.anilist_id),
            (Some(1), Some("From NFO"), Some(30))
        );
    }
}
