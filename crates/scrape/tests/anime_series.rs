use std::collections::HashMap;

use rpimc_scrape::anime_map::{
    ChainEntry, Placed, dated_start, layout, parse_fribb, place_cumulative,
};
use serde::Deserialize;
use serde_json::Value;

// Fribb anime-list-full rows, AniList TV episode counts and start dates,
// and TMDB season counts from the public season listings, captured 2026-12-26.
#[derive(Deserialize)]
struct Case {
    label: String,
    mapping: Value,
    chain: Vec<ChainEntry>,
    seasons: Vec<(u32, u32)>,
    expected: Vec<(u32, Option<u32>, Option<u32>)>,
    #[serde(default)]
    date_correction: Vec<(u32, u32, String)>,
}

#[test]
fn twenty_anime_series_map_without_network() {
    let cases: Vec<Case> =
        serde_json::from_str(include_str!("fixtures/anime-series.json")).unwrap();
    assert_eq!(cases.len(), 20);
    for case in cases {
        let mapping = serde_json::to_vec(&case.mapping).unwrap();
        let entries: HashMap<_, _> = parse_fribb(&mapping)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.anilist_id, entry))
            .collect();
        let placement = layout(&case.chain, |id| entries.get(&id).cloned()).unwrap();
        for (number, season, episode) in case.expected {
            let actual = if placement.cumulative {
                place_cumulative(&case.seasons, number)
            } else {
                placement.place_absolute(number)
            };
            let expected = season
                .zip(episode)
                .map(|(season, episode)| Placed { season, episode });
            assert_eq!(actual, expected, "{} absolute episode {number}", case.label);
        }
        if !case.date_correction.is_empty() {
            let part = &placement.parts[1];
            let dates = case.date_correction.iter().map(|(season, episode, date)| {
                (
                    Placed {
                        season: *season,
                        episode: *episode,
                    },
                    Some(date.as_str()),
                )
            });
            assert_eq!(
                dated_start(part, dates.clone()),
                Some(Placed {
                    season: 1,
                    episode: 26
                }),
                "{} corrected offset",
                case.label
            );
            assert_eq!(
                dated_start(part, dates.skip(1)),
                None,
                "{} disagrees without a dated match",
                case.label
            );
        }
    }
}
