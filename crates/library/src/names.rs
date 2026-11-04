//! File and folder names to titles, years, versions and stack parts.
//!
//! Ported rule for rule from Atrium (`atrium/src/library/scanner.cpp`), whose
//! test cases are kept below as the spec. Pure functions, no filesystem.

use std::path::Path;

/// Version of the rules in this module and `episodes`. Bump it when they
/// change how a file is placed: the next scan of every source then re-places
/// files it would otherwise skip as unchanged.
pub const NAME_RULES: i64 = 1;

/// Extensions the scanner treats as video.
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mkv", "mp4", "m4v", "mov", "avi", "ts", "webm", "m2ts", "mpg", "mpeg", "wmv", "flv",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedName {
    pub title: String,
    /// 0 when the name carries no year.
    pub year: u16,
}

/// Whole tokens (split on `. _ - space`) that mark a file as not a film.
const JUNK: &[&str] = &[
    "sample",
    "samples",
    "trailer",
    "trailers",
    "extra",
    "extras",
    "featurette",
    "featurettes",
    "deleted",
    "proof",
    "menu",
    "menus",
];

/// Release tags stripped from the end of yearless names.
const RELEASE_TAGS: &[&str] = &[
    "2160p",
    "1080p",
    "720p",
    "480p",
    "4k",
    "uhd",
    "bluray",
    "bdrip",
    "brrip",
    "webdl",
    "webrip",
    "hdtv",
    "dvdrip",
    "x264",
    "x265",
    "hevc",
    "xvid",
    "avc",
    "ddp",
    "dd",
    "dts",
    "truehd",
    "aac",
    "ac3",
    "mp3",
    "flac",
    "atmos",
    "remux",
    "proper",
    "repack",
    "rerip",
    "extended",
    "unrated",
    "directors",
    "final",
    "criterion",
    "imax",
    "hdr",
    "dv",
    "hdr10",
    "sdr",
    "dubbed",
    "subbed",
    "multi",
    "vostfr",
    "eac3",
    "opus",
    "h264",
    "h265",
];

fn is_separator(c: char) -> bool {
    matches!(c, '.' | '_' | '-' | ' ')
}

fn tokens(text: &str) -> Vec<&str> {
    text.split(is_separator).filter(|t| !t.is_empty()).collect()
}

/// A release tag, including resolutions written any way ("2160p", "1080P").
fn is_release_tag(token: &str) -> bool {
    let t = token.to_lowercase();
    if RELEASE_TAGS.contains(&t.as_str()) {
        return true;
    }
    t.strip_suffix('p')
        .is_some_and(|n| matches!(n.len(), 3 | 4) && n.bytes().all(|b| b.is_ascii_digit()))
}

fn year_token(token: &str) -> Option<u16> {
    if token.len() != 4 || !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let year: u16 = token.parse().ok()?;
    (1900..=2099).contains(&year).then_some(year)
}

/// `(19xx)` or `(20xx)` anywhere in the name, with its byte range.
fn paren_year(stem: &str) -> Option<(u16, std::ops::Range<usize>)> {
    let bytes = stem.as_bytes();
    (0..bytes.len().saturating_sub(5)).find_map(|i| {
        if bytes[i] != b'(' || bytes[i + 5] != b')' {
            return None;
        }
        let year = year_token(&stem[i + 1..i + 5])?;
        Some((year, i..i + 6))
    })
}

/// `"Title (2024)"` and scene `"Title.2024.2160p.BluRay…"` shapes.
///
/// - A parenthesised year wins and ends the title.
/// - Otherwise the *last* separator-bounded year is the year and ends the
///   title (`Blade.Runner.2049.2017` is "Blade Runner 2049", 2017).
/// - Yearless names lose trailing release tags (`Movie.2160p.BluRay`).
/// - Year-led names (`2001.A.Space.Odyssey`) keep the whole stem as title.
pub fn parse_movie_name(stem: &str) -> ParsedName {
    let mut stem = stem.to_owned();
    let mut year = 0;
    if let Some((y, range)) = paren_year(&stem) {
        year = y;
        // Kodi naming, "Title (Year) [tags]": the year ends the title. (Atrium
        // kept what follows, giving "Arrival [1080p]".)
        let before = stem[..range.start].trim_matches(is_separator);
        if !before.is_empty() {
            return ParsedName {
                title: tokens(before).join(" "),
                year,
            };
        }
        stem.replace_range(range, " ");
    }
    let raw = tokens(&stem);
    let year_at = raw.iter().rposition(|t| year_token(t).is_some());
    let mut title: Vec<&str> = match year_at {
        Some(at) => {
            year = year_token(raw[at]).unwrap_or(year);
            raw[..at].to_vec()
        }
        // Yearless: the title ends at the first release tag
        // ("Ad.Astra.2160p.UHD.BluRay.x265-DON"), which also drops a group
        // name after the tags; Atrium only trimmed trailing tags.
        None => {
            let first_tag = raw
                .iter()
                .skip(1)
                .position(|t| is_release_tag(t))
                .map(|i| i + 1);
            raw[..first_tag.unwrap_or(raw.len())].to_vec()
        }
    };
    if title.is_empty() {
        title = raw;
    }
    ParsedName {
        title: title.join(" "),
        year,
    }
}

/// True for samples, trailers and extras (a whole-token match on the name,
/// or a parent folder named exactly that) and for dotfiles.
/// `Sampler.mkv` and `Extras-Men/Movie.mkv` survive.
pub fn should_ignore(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name.starts_with('.') {
        return true;
    }
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if tokens(&stem.to_lowercase())
        .iter()
        // "!Sample" or "(sample)" is still a sample; anime discs' creditless
        // openings and endings (NCOP1, NCED) are extras too.
        .any(|t| {
            let t = t.trim_matches(|c: char| !c.is_alphanumeric());
            JUNK.contains(&t) || t.starts_with("ncop") || t.starts_with("nced")
        })
    {
        return true;
    }
    path.ancestors().skip(1).any(|dir| {
        dir.file_name()
            .and_then(|d| d.to_str())
            .is_some_and(|d| JUNK.contains(&d.to_lowercase().as_str()))
    })
}

/// Inside a Blu-ray or DVD folder structure (played as a disc, not files).
pub fn inside_disc_tree(path: &Path) -> bool {
    path.ancestors().skip(1).any(|dir| {
        dir.file_name()
            .and_then(|d| d.to_str())
            .is_some_and(|d| d.eq_ignore_ascii_case("bdmv") || d.eq_ignore_ascii_case("video_ts"))
    })
}

/// `Saga.2020.cd1` → ("Saga.2020", 1). Also `part` and `disc`.
pub fn stack_part(stem: &str) -> Option<(&str, u32)> {
    let lower = stem.to_ascii_lowercase();
    let digits_at = lower.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if digits_at == lower.len() {
        return None;
    }
    let number: u32 = lower[digits_at..].parse().ok()?;
    let before = lower[..digits_at].trim_end_matches(is_separator);
    let word = ["cd", "part", "disc"]
        .into_iter()
        .find(|w| before.ends_with(w))?;
    let base = before[..before.len() - word.len()].trim_end_matches(is_separator);
    // The marker must be its own token ("Saga cd1", not "Sagacd1").
    let separated = before.len() - word.len() > base.len() || before.len() == word.len();
    (!base.is_empty() && separated).then(|| (&stem[..base.len()], number))
}

/// Splits a version marker off a name: Kodi's `{edition-Final Cut}` or a
/// trailing ` - 4K`. Returns the name to parse and the edition label.
pub fn version_stem(stem: &str) -> (String, Option<String>) {
    let trim = |s: &str| s.trim_matches(is_separator).to_owned();
    let lower = stem.to_ascii_lowercase();
    if let Some(start) = lower.find("{edition-")
        && let Some(len) = stem[start..].find('}')
    {
        let edition = &stem[start + "{edition-".len()..start + len];
        let base = format!("{} {}", &stem[..start], &stem[start + len + 1..]);
        return (trim(&base), Some(trim(edition)));
    }
    let toks = tokens(stem);
    if toks.len() > 1 && toks.last().is_some_and(|t| t.eq_ignore_ascii_case("4k")) {
        let end = lower.rfind("4k").unwrap_or(stem.len());
        if stem[..end].ends_with(is_separator) {
            return (trim(&stem[..end]), Some("4K".into()));
        }
    }
    (stem.to_owned(), None)
}

/// Files with the same key are versions of one film: lower-case
/// alphanumerics separated by single spaces, then `|year`.
pub fn group_key(name: &ParsedName) -> String {
    let words: Vec<String> = name
        .title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let mut key = words.join(" ");
    if name.year > 0 {
        key.push('|');
        key.push_str(&name.year.to_string());
    }
    key
}

/// Title for alphabetical sorting: articles moved out of the way.
pub fn sort_title(title: &str) -> String {
    let lower = title.to_lowercase();
    for article in ["the ", "a ", "an "] {
        if let Some(rest) = lower.strip_prefix(article)
            && !rest.is_empty()
        {
            return rest.to_owned();
        }
    }
    lower
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(title: &str, year: u16) -> ParsedName {
        ParsedName {
            title: title.into(),
            year,
        }
    }

    #[test]
    fn movie_names_match_atrium() {
        let cases = [
            ("Title (2024)", parsed("Title", 2024)),
            ("Title.2024.2160p.BluRay.x264-GROUP", parsed("Title", 2024)),
            ("The.Matrix.1999.1080p", parsed("The Matrix", 1999)),
            (
                "Blade.Runner.2049.2017.2160p",
                parsed("Blade Runner 2049", 2017),
            ),
            ("2001.A.Space.Odyssey", parsed("2001 A Space Odyssey", 2001)),
            ("Movie.2160p.BluRay", parsed("Movie", 0)),
            ("Just_A_Title", parsed("Just A Title", 0)),
            // Beyond Atrium's table:
            ("Arrival (2016) [1080p]", parsed("Arrival", 2016)),
            ("1917 (2019)", parsed("1917", 2019)),
            ("Heat.1995.REMUX.2160p", parsed("Heat", 1995)),
            // From a real library (freya's movies share):
            (
                "Ad Astra 2160p UHD BluRay TrueHD 7.1 HDR x265-DON",
                parsed("Ad Astra", 0),
            ),
            (
                "Dog Day Afternoon 1080p BluRay DD1.0 x264 L4.1-CtrlHD",
                parsed("Dog Day Afternoon", 0),
            ),
            ("2160p Some Film", parsed("2160p Some Film", 0)),
        ];
        for (stem, want) in cases {
            assert_eq!(parse_movie_name(stem), want, "{stem}");
        }
    }

    #[test]
    fn ignore_rules_match_atrium() {
        for path in [
            "/m/Movie.sample.mkv",
            "/m/sample.mkv",
            "/m/Movie-trailer.mp4",
            "/m/extras/clip.mkv",
            "/m/Trailers/teaser.mkv",
            "/m/.hidden.mkv",
            "/m/Film/!Sample.mkv",
            "/a/Tsuki ga Kirei (2017)/NCED.mkv",
            "/a/Show/[Group] Show - NCOP1 [1080p].mkv",
        ] {
            assert!(should_ignore(Path::new(path)), "{path}");
        }
        for path in [
            "/m/Sampler.mkv",
            "/m/Movie.2024.mkv",
            "/m/Extras-Men/Movie.mkv",
        ] {
            assert!(!should_ignore(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn disc_trees_are_detected() {
        assert!(inside_disc_tree(Path::new(
            "/m/Film/BDMV/STREAM/00001.m2ts"
        )));
        assert!(inside_disc_tree(Path::new("/m/Film/VIDEO_TS/VTS_01_1.VOB")));
        assert!(!inside_disc_tree(Path::new("/m/Film/Film.mkv")));
    }

    #[test]
    fn stack_parts() {
        assert_eq!(stack_part("Saga.2020.cd1"), Some(("Saga.2020", 1)));
        assert_eq!(stack_part("Saga (2020) - Part 2"), Some(("Saga (2020)", 2)));
        assert_eq!(stack_part("Saga disc12"), Some(("Saga", 12)));
        assert_eq!(stack_part("Apollo 13"), None);
        assert_eq!(stack_part("Recd1"), None);
        assert_eq!(stack_part("cd1"), None);
    }

    #[test]
    fn version_markers() {
        assert_eq!(
            version_stem("Arrival (2016) - 4K"),
            ("Arrival (2016)".into(), Some("4K".into()))
        );
        assert_eq!(
            version_stem("Blade Runner (1982) {edition-Final Cut}"),
            ("Blade Runner (1982)".into(), Some("Final Cut".into()))
        );
        assert_eq!(
            version_stem("Arrival (2016)"),
            ("Arrival (2016)".into(), None)
        );
        assert_eq!(version_stem("4K"), ("4K".into(), None));
    }

    #[test]
    fn versions_share_a_group_key() {
        let a = parse_movie_name(&version_stem("Arrival (2016) - 4K").0);
        let b = parse_movie_name("Arrival.2016.1080p.BluRay");
        assert_eq!(group_key(&a), group_key(&b));
        assert_eq!(group_key(&a), "arrival|2016");
    }

    #[test]
    fn sort_titles_ignore_articles() {
        assert_eq!(sort_title("The Matrix"), "matrix");
        assert_eq!(sort_title("A Quiet Place"), "quiet place");
        assert_eq!(sort_title("Anora"), "anora");
    }
}
