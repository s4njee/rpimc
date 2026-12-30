//! S2.3's acceptance test: hard real-world names against recorded TMDB
//! searches. At least 95% must be handled correctly (the right film, or no
//! match for a name marked "?"), and nothing may match the wrong film.
//!
//! Record or refresh the fixtures (needs a TMDB key in secrets.toml):
//!     tools/record-fixtures
//! Require a complete replay, including on a checkout with no recordings:
//!     tools/record-fixtures --check

use std::path::Path;
use std::sync::Arc;

use rpimc_library::names::{parse_movie_name, version_stem};
use rpimc_scrape::Replay;
use rpimc_scrape::score::{decide, normalize};
use rpimc_scrape::tmdb::Tmdb;

const CORPUS: &str = include_str!("corpus.tsv");
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tmdb");

struct Case<'a> {
    stem: &'a str,
    may_miss: bool,
    title: &'a str,
    year: u16,
}

fn cases() -> Vec<Case<'static>> {
    CORPUS
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| {
            let cols: Vec<&str> = l.split('\t').collect();
            let (stem, may_miss) = match cols[0].strip_prefix('?') {
                Some(s) => (s, true),
                None => (cols[0], false),
            };
            Case {
                stem,
                may_miss,
                title: cols[1],
                year: cols[2].parse().expect("year"),
            }
        })
        .collect()
}

#[tokio::test]
async fn tricky_names_match_the_right_film() {
    let recorded = Path::new(FIXTURES)
        .read_dir()
        .map(|d| {
            d.filter_map(Result::ok)
                .any(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        })
        .unwrap_or(false);
    if !recorded {
        let message = "no TMDB fixtures; run `tools/record-fixtures` with a configured TMDB key";
        assert!(
            std::env::var("RPIMC_REQUIRE_TMDB_FIXTURES").as_deref() != Ok("1"),
            "{message}"
        );
        eprintln!("skipped: {message}");
        return;
    }
    // The key is never sent: replayed fixtures ignore credentials.
    let tmdb = Tmdb::new(Arc::new(Replay::new(FIXTURES)), "eyJreplay", "en-US", "US");
    let cases = cases();
    let (mut right, mut allowed_misses) = (0, 0);
    let mut wrong = Vec::new();
    let mut missed = Vec::new();
    for case in &cases {
        let parsed = parse_movie_name(&version_stem(case.stem).0);
        let year = (parsed.year > 0).then_some(parsed.year);
        let found = tmdb
            .search_movie(&parsed.title, year)
            .await
            .unwrap_or_else(|e| panic!("{}: {e} (re-record the fixtures)", case.stem));
        match decide(&parsed.title, year, &found) {
            Some(i)
                if normalize(&found[i].title) == normalize(case.title)
                    && found[i].year == Some(case.year) =>
            {
                right += 1
            }
            Some(i) => wrong.push(format!(
                "{} -> {} ({:?})",
                case.stem, found[i].title, found[i].year
            )),
            None if case.may_miss => allowed_misses += 1,
            None => missed.push(case.stem),
        }
    }
    let handled = right + allowed_misses;
    eprintln!(
        "{right} right, {allowed_misses} allowed misses, {} missed, {} wrong, of {}",
        missed.len(),
        wrong.len(),
        cases.len()
    );
    assert!(wrong.is_empty(), "wrong matches: {wrong:#?}");
    assert!(
        handled * 100 >= cases.len() * 95,
        "only {handled} of {} handled; missed: {missed:#?}",
        cases.len()
    );
}

#[test]
fn the_corpus_parses() {
    let cases = cases();
    assert!(cases.len() >= 50);
    assert!(
        cases.iter().filter(|c| c.may_miss).count() <= cases.len() / 20,
        "too many allowed misses for 95%"
    );
}
