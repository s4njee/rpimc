//! Anime episodes onto TMDB (plan.md 4.5, S2.6).
//!
//! AniList makes every season, and often every half-season ("cour"), its own
//! entry; TMDB keeps one show with seasons. The community list at
//! Fribb/anime-lists says which TMDB show and season an AniList entry is,
//! sometimes with the episode it starts at. Walking the AniList entry a
//! folder matched and its sequels then places a fansub's absolute "Spy x
//! Family - 18" at TMDB's S01E18.
//!
//! A placement that can't be trusted is left out: an episode shows no
//! details rather than another episode's.

use serde_json::Value;

/// Where the list lives; refreshed weekly, the last good copy kept.
pub const FRIBB_URL: &str =
    "https://raw.githubusercontent.com/Fribb/anime-lists/master/anime-list-full.json";

/// One AniList entry's TMDB identity.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapEntry {
    pub anilist_id: u64,
    pub tmdb_tv: Option<u64>,
    pub tmdb_movie: Option<u64>,
    /// The TMDB season the entry is (0 for specials); None when the list
    /// doesn't say (long runners such as One Piece).
    pub season: Option<u32>,
    /// Episodes of that season before this entry's first (a second cour).
    pub offset: Option<u32>,
}

/// The entries of the list that have an AniList id and a TMDB id.
pub fn parse_fribb(json: &[u8]) -> Result<Vec<MapEntry>, String> {
    let all: Vec<Value> = serde_json::from_slice(json).map_err(|e| format!("anime list: {e}"))?;
    let num = |v: &Value| v.as_u64().filter(|n| *n > 0);
    Ok(all
        .iter()
        .filter_map(|e| {
            let anilist_id = num(&e["anilist_id"])?;
            let tmdb = &e["themoviedb_id"];
            let tmdb_tv = num(&tmdb["tv"]);
            // Films are listed as an array of ids.
            let tmdb_movie = tmdb["movie"]
                .as_array()
                .and_then(|m| m.first())
                .and_then(num)
                .or_else(|| num(&tmdb["movie"]));
            if tmdb_tv.is_none() && tmdb_movie.is_none() {
                return None;
            }
            Some(MapEntry {
                anilist_id,
                tmdb_tv,
                tmdb_movie,
                season: e["season"]["tmdb"].as_u64().map(|s| s as u32),
                offset: e["episode_offset"]["tmdb"].as_u64().map(|o| o as u32),
            })
        })
        .collect())
}

/// One AniList entry in a series' sequel chain, first season first.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChainEntry {
    pub anilist_id: u64,
    pub episodes: Option<u32>,
    /// YYYY-MM-DD as far as AniList knows it.
    pub start_date: Option<String>,
}

/// A TMDB episode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Placed {
    pub season: u32,
    pub episode: u32,
}

/// A run of absolute episodes that is one AniList entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub anilist_id: u64,
    /// The absolute number of the entry's first episode.
    pub first: u32,
    /// Episodes in the entry; None for the last, still airing or unknown.
    pub count: Option<u32>,
    pub season: u32,
    pub offset: u32,
    pub start_date: Option<String>,
}

/// How a series' absolute episode numbers fall on one TMDB show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub tmdb_tv: u64,
    pub parts: Vec<Part>,
    /// The list gives no season for the first entry: absolute numbers are
    /// counted through TMDB's own seasons instead (`place_cumulative`).
    pub cumulative: bool,
}

/// Lays out `chain` on TMDB using the list. The chain stops at the first
/// entry that belongs to another show, has no season, or follows an entry
/// of unknown length; what is left can't be placed.
pub fn layout(chain: &[ChainEntry], map: impl Fn(u64) -> Option<MapEntry>) -> Option<Layout> {
    let first = chain.first()?;
    let head = map(first.anilist_id)?;
    let tmdb_tv = head.tmdb_tv?;
    if head.season.is_none() {
        return Some(Layout {
            tmdb_tv,
            parts: Vec::new(),
            cumulative: true,
        });
    }
    let mut parts: Vec<Part> = Vec::new();
    let mut next_abs = 1;
    for entry in chain {
        let Some(m) = map(entry.anilist_id).filter(|m| m.tmdb_tv == Some(tmdb_tv)) else {
            break;
        };
        // Specials have their own numbering; they never continue a count.
        let Some(season) = m.season.filter(|s| *s > 0) else {
            break;
        };
        // A second cour without an offset continues where the season's
        // earlier parts ended.
        let offset = m.offset.unwrap_or_else(|| {
            parts
                .iter()
                .filter(|p| p.season == season)
                .map(|p| p.count.unwrap_or(0))
                .sum()
        });
        parts.push(Part {
            anilist_id: entry.anilist_id,
            first: next_abs,
            count: entry.episodes,
            season,
            offset,
            start_date: entry.start_date.clone(),
        });
        match entry.episodes {
            Some(n) => next_abs += n,
            None => break,
        }
    }
    Some(Layout {
        tmdb_tv,
        parts,
        cumulative: false,
    })
}

impl Layout {
    /// The part holding absolute episode `n`.
    pub fn part_of(&self, n: u32) -> Option<&Part> {
        self.parts
            .iter()
            .find(|p| n >= p.first && p.count.is_none_or(|c| n < p.first + c))
    }

    /// Absolute episode `n` on TMDB, if the chain covers it.
    pub fn place_absolute(&self, n: u32) -> Option<Placed> {
        let p = self.part_of(n)?;
        Some(Placed {
            season: p.season,
            episode: p.offset + n - p.first + 1,
        })
    }
}

/// Absolute episode `n` counted through TMDB's seasons in order (`seasons`
/// as (number, episode count), specials ignored). One Piece's 1000 episodes
/// fall into TMDB's arcs this way.
pub fn place_cumulative(seasons: &[(u32, u32)], n: u32) -> Option<Placed> {
    let mut ordered: Vec<(u32, u32)> = seasons.iter().copied().filter(|s| s.0 > 0).collect();
    ordered.sort();
    let mut before = 0;
    for (season, count) in ordered {
        if n <= before + count {
            return Some(Placed {
                season,
                episode: n - before,
            });
        }
        before += count;
    }
    None
}

/// Whether AniList and TMDB agree; allow time zones and partial dates.
pub fn dates_agree(anilist: Option<&str>, tmdb: Option<&str>) -> bool {
    if let (Some(a), Some(t)) = (anilist, tmdb)
        && a.len() != t.len()
    {
        return a.starts_with(t) || t.starts_with(a);
    }
    let (Some(a), Some(t)) = (anilist.and_then(days), tmdb.and_then(days)) else {
        return true;
    };
    (a - t).abs() <= 2
}

/// Prefer a uniquely dated start over an incorrect offset from the list.
pub fn dated_start<'a>(
    part: &Part,
    episodes: impl IntoIterator<Item = (Placed, Option<&'a str>)>,
) -> Option<Placed> {
    let expected = Placed {
        season: part.season,
        episode: part.offset + 1,
    };
    let mut expected_date = None;
    let mut hits = Vec::new();
    for (place, aired) in episodes {
        if place == expected {
            expected_date = aired;
        }
        if let Some(start) = part.start_date.as_deref().filter(|date| date.len() == 10)
            && aired.is_some_and(|date| date.len() == 10 && dates_agree(Some(start), Some(date)))
            && place.season > 0
        {
            hits.push(place);
        }
    }
    if hits.contains(&expected) {
        return Some(expected);
    }
    match hits.as_slice() {
        [unique] => Some(*unique),
        [] if dates_agree(part.start_date.as_deref(), expected_date) => Some(expected),
        _ => None,
    }
}

/// Midnight UTC of a YYYY-MM-DD date, in Unix seconds.
pub fn unix_day(date: &str) -> Option<i64> {
    Some((days(date)? - days("1970-01-01")?) * 86_400)
}

/// Days since 0000-03-01 for a YYYY-MM-DD date (a YYYY-MM date counts from
/// the 1st).
fn days(date: &str) -> Option<i64> {
    let mut it = date.split('-').map(|p| p.parse::<i64>().ok());
    let y = it.next()??;
    let m = it.next().flatten().unwrap_or(1);
    let d = it.next().flatten().unwrap_or(1);
    if !(1..=12).contains(&m) {
        return None;
    }
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    Some(365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// Real rows of the list (2026-11), trimmed to what is read.
    const FRIBB: &str = r#"[
      {"type": "TV", "anilist_id": 21, "themoviedb_id": {"tv": 37854}},
      {"type": "MOVIE", "anilist_id": 199, "themoviedb_id": {"movie": [129]}},
      {"type": "TV", "anilist_id": 16498, "themoviedb_id": {"tv": 1429}, "season": {"tvdb": 1, "tmdb": 1}},
      {"type": "TV", "anilist_id": 20958, "themoviedb_id": {"tv": 1429}, "season": {"tvdb": 2, "tmdb": 2}},
      {"type": "TV", "anilist_id": 99147, "themoviedb_id": {"tv": 1429}, "season": {"tvdb": 3, "tmdb": 3}},
      {"type": "TV", "anilist_id": 104578, "themoviedb_id": {"tv": 1429}, "season": {"tvdb": 3, "tmdb": 3}, "episode_offset": {"tvdb": 12, "tmdb": 12}},
      {"type": "TV", "anilist_id": 110277, "themoviedb_id": {"tv": 1429}, "season": {"tvdb": 4, "tmdb": 4}},
      {"type": "TV", "anilist_id": 140960, "themoviedb_id": {"tv": 120089}, "season": {"tvdb": 1, "tmdb": 1}},
      {"type": "TV", "anilist_id": 142838, "themoviedb_id": {"tv": 120089}, "season": {"tvdb": 1, "tmdb": 1}},
      {"type": "TV", "anilist_id": 158927, "themoviedb_id": {"tv": 120089}, "season": {"tvdb": 2, "tmdb": 2}},
      {"type": "TV", "anilist_id": 101921, "themoviedb_id": {"tv": 83121}, "season": {"tvdb": 1, "tmdb": 1}},
      {"type": "TV", "anilist_id": 112641, "themoviedb_id": {"tv": 83121}, "season": {"tvdb": 2, "tmdb": 2}},
      {"type": "TV", "anilist_id": 21234, "themoviedb_id": {"tv": 65249}, "season": {"tvdb": 1, "tmdb": 1}},
      {"type": "OVA", "anilist_id": 190, "themoviedb_id": {"tv": 30992}, "season": {"tvdb": 0, "tmdb": 0}, "episode_offset": {"tvdb": 2, "tmdb": 2}},
      {"type": "TV", "anidb_id": 1},
      {"type": "TV", "anilist_id": 5, "themoviedb_id": {}}
    ]"#;

    fn map() -> HashMap<u64, MapEntry> {
        parse_fribb(FRIBB.as_bytes())
            .unwrap()
            .into_iter()
            .map(|e| (e.anilist_id, e))
            .collect()
    }

    fn chain(entries: &[(u64, Option<u32>, &str)]) -> Vec<ChainEntry> {
        entries
            .iter()
            .map(|&(id, n, d)| ChainEntry {
                anilist_id: id,
                episodes: n,
                start_date: Some(d.to_owned()),
            })
            .collect()
    }

    fn place(l: &Layout, n: u32) -> Option<(u32, u32)> {
        l.place_absolute(n).map(|p| (p.season, p.episode))
    }

    #[test]
    fn the_list_parses() {
        let m = map();
        assert_eq!(
            m.len(),
            14,
            "entries without AniList or TMDB ids are skipped"
        );
        assert_eq!(m[&199].tmdb_movie, Some(129));
        assert_eq!((m[&104578].season, m[&104578].offset), (Some(3), Some(12)));
        assert_eq!((m[&21].season, m[&190].season), (None, Some(0)));
    }

    #[test]
    fn a_second_cour_without_an_offset_continues_the_season() {
        let m = map();
        // Spy x Family: 12 + 13 episodes are TMDB season 1, then season 2.
        let c = chain(&[
            (140960, Some(12), "2022-04-09"),
            (142838, Some(13), "2022-10-01"),
            (158927, Some(12), "2023-10-07"),
        ]);
        let l = layout(&c, |id| m.get(&id).cloned()).unwrap();
        assert_eq!(l.tmdb_tv, 120089);
        assert_eq!(place(&l, 1), Some((1, 1)));
        assert_eq!(place(&l, 12), Some((1, 12)));
        assert_eq!(place(&l, 13), Some((1, 13)));
        assert_eq!(place(&l, 25), Some((1, 25)));
        assert_eq!(place(&l, 26), Some((2, 1)));
        assert_eq!(place(&l, 37), Some((2, 12)));
        assert_eq!(place(&l, 38), None, "past the chain");
    }

    #[test]
    fn the_lists_offset_wins() {
        let m = map();
        // Attack on Titan: 25, 12, then season 3 in two parts of 12 and 10.
        let c = chain(&[
            (16498, Some(25), "2013-04-07"),
            (20958, Some(12), "2017-04-01"),
            (99147, Some(12), "2018-07-23"),
            (104578, Some(10), "2019-04-29"),
            (110277, Some(16), "2020-12-07"),
        ]);
        let l = layout(&c, |id| m.get(&id).cloned()).unwrap();
        assert_eq!(place(&l, 25), Some((1, 25)));
        assert_eq!(place(&l, 26), Some((2, 1)));
        assert_eq!(place(&l, 38), Some((3, 1)));
        assert_eq!(
            place(&l, 50),
            Some((3, 13)),
            "part 2 starts after the list's offset of 12"
        );
        assert_eq!(place(&l, 60), Some((4, 1)));
    }

    #[test]
    fn the_chain_stops_where_it_can_no_longer_be_trusted() {
        let m = map();
        // An entry of unknown length (still airing) ends the chain there.
        let airing = chain(&[
            (101921, Some(12), "2019-01-12"),
            (112641, None, "2020-04-11"),
        ]);
        let l = layout(&airing, |id| m.get(&id).cloned()).unwrap();
        assert_eq!(place(&l, 13), Some((2, 1)));
        assert_eq!(
            place(&l, 40),
            Some((2, 28)),
            "an open-ended last part takes the rest"
        );
        // An entry missing from the list (or of another show) ends it too.
        let gap = chain(&[
            (21234, Some(12), "2016-01-08"),
            (999_999, Some(12), "2017-01-01"),
        ]);
        let l = layout(&gap, |id| m.get(&id).cloned()).unwrap();
        assert_eq!((place(&l, 12), place(&l, 13)), (Some((1, 12)), None));
        // Unlisted, no layout at all.
        assert!(
            layout(&chain(&[(999_999, Some(12), "2017-01-01")]), |id| m
                .get(&id)
                .cloned())
            .is_none()
        );
    }

    #[test]
    fn long_runners_count_through_tmdb_seasons() {
        let m = map();
        let l = layout(&chain(&[(21, None, "1999-10-20")]), |id| {
            m.get(&id).cloned()
        })
        .unwrap();
        assert!(l.cumulative && l.parts.is_empty());
        let seasons = [(0, 30), (1, 61), (2, 16), (3, 14)];
        let at = |n| place_cumulative(&seasons, n).map(|p| (p.season, p.episode));
        assert_eq!(at(1), Some((1, 1)));
        assert_eq!(at(61), Some((1, 61)));
        assert_eq!(at(62), Some((2, 1)));
        assert_eq!(at(91), Some((3, 14)));
        assert_eq!(at(92), None);
    }

    #[test]
    fn dates_check_the_placement() {
        assert!(dates_agree(Some("2022-10-01"), Some("2022-10-01")));
        assert!(dates_agree(Some("2022-10"), Some("2022-10-29")));
        assert!(
            !dates_agree(Some("2022-10-01"), Some("2022-04-09")),
            "a cour out"
        );
        assert!(dates_agree(None, Some("2022-04-09")));
        assert!(dates_agree(Some("2024-02-28"), Some("2024-03-01")));
        assert_eq!(unix_day("1970-01-02"), Some(86_400));
        assert_eq!(unix_day("2026-11-04"), Some(1_793_750_400));
    }
}
