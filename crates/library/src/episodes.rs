//! Series folders and episode file names to titles, seasons and episode
//! numbers. Ported from Atrium (`atrium/src/library/anime_names.cpp`), whose
//! test cases are kept below as the spec, plus cases from a real library.
//! Pure functions, no filesystem.

use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EpisodeName {
    /// Series title from the file name ("" when none).
    pub series: String,
    /// None when the name carries no season (absolute numbering).
    pub season: Option<u32>,
    /// None when no episode number was found.
    pub episode: Option<u32>,
    /// Inclusive end of a range ("01-02", "S01E03E04").
    pub episode_end: Option<u32>,
    /// YYYY-MM-DD for date-based episodes.
    pub air_date: Option<String>,
    /// Episode title after the number, when present.
    pub title: String,
}

fn re(pattern: &str) -> Regex {
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .expect("valid regex")
}

const RELEASE_WORDS: &[&str] = &[
    "2160p",
    "1080p",
    "720p",
    "480p",
    "4k",
    "uhd",
    "bd",
    "bdrip",
    "brrip",
    "bluray",
    "blu-ray",
    "bdremux",
    "remux",
    "web",
    "webrip",
    "web-dl",
    "webdl",
    "hdtv",
    "dvdrip",
    "repack",
    "proper",
    "hevc",
    "avc",
    "x264",
    "x265",
    "h264",
    "h265",
    "10bit",
    "10-bit",
    "8bit",
    "hi10p",
    "main10",
    "hdr",
    "hdr10",
    "dovi",
    "sdr",
    "aac",
    "flac",
    "opus",
    "ac3",
    "dts",
    "dts-hd",
    "truehd",
    "ddp",
    "dd",
    "dd+",
    "dual",
    "dual-audio",
    "multi",
    "multi-audio",
    "audio",
    "subs",
    "sub",
    "dub",
    "subbed",
    "dubbed",
    "batch",
    "uncensored",
    "eng",
    "jpn",
    // Streaming sources in scene names.
    "amzn",
    "nf",
    "hmax",
    "dsnp",
    "atvp",
    "hulu",
    // Dragon Ball's Dragon Box releases.
    "dbox",
];

fn is_release_word(token: &str) -> bool {
    RELEASE_WORDS.contains(&token.to_lowercase().as_str())
}

fn is_article(token: &str) -> bool {
    matches!(token.to_lowercase().as_str(), "the" | "a" | "an")
}

fn year_of(token: &str) -> Option<u16> {
    (token.len() == 4 && token.bytes().all(|b| b.is_ascii_digit()))
        .then(|| token.parse().ok())
        .flatten()
        .filter(|y| (1900..=2099).contains(y))
}

fn is_digits(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit())
}

/// Does `tokens[i]` start the clutter release folders put after a title:
/// release words, season or episode ranges, "(...)" notes, "+ OVA",
/// versions, a year? A year found is returned.
fn starts_clutter(tokens: &[&str], i: usize) -> (bool, Option<u16>) {
    static SEASON: LazyLock<Regex> = LazyLock::new(|| re(r"^s\d{1,2}(?:[ep+&-].*)?$"));
    static RANGE: LazyLock<Regex> = LazyLock::new(|| re(r"^\(?\d{1,4}-\d{1,4}\)?$"));
    static VERSION: LazyLock<Regex> = LazyLock::new(|| re(r"^v\d$"));
    static RESOLUTION: LazyLock<Regex> = LazyLock::new(|| re(r"^\d{3,4}p$"));
    let token = tokens[i];
    let word = token.to_lowercase();
    if token.starts_with('(') || token.starts_with('+') {
        return (true, None);
    }
    if matches!(
        word.as_str(),
        "a.k.a" | "aka" | "complete" | "collection" | "-end"
    ) {
        return (true, None);
    }
    if SEASON.is_match(token)
        || RANGE.is_match(token)
        || VERSION.is_match(token)
        || RESOLUTION.is_match(token)
    {
        return (true, None);
    }
    if word == "season" && tokens.get(i + 1).is_some_and(|t| is_digits(t)) {
        return (true, None);
    }
    if is_digits(token) && tokens.get(i + 1) == Some(&"~") {
        return (true, None);
    }
    if let Some(y) = year_of(token) {
        return (true, Some(y));
    }
    // Scene tags carry their group: "x265-EMBER".
    let base = match word.find('-') {
        Some(at) if at > 0 => &word[..at],
        _ => word.as_str(),
    };
    (is_release_word(&word) || is_release_word(base), None)
}

/// Bracket groups and underscores out; dots become spaces for scene names
/// (no spaces at all, or three or more "a.b" joins).
fn normalize_separators(text: &str) -> String {
    static BRACKETS: LazyLock<Regex> = LazyLock::new(|| re(r"\[[^\]]*\]|\{[^}]*\}"));
    let text = BRACKETS.replace_all(text, " ").replace('_', " ");
    // Count overlapping joins ("a.b.c" has two), as std::regex iteration does.
    let joins = text
        .as_bytes()
        .windows(3)
        .filter(|w| w[0].is_ascii_alphanumeric() && w[1] == b'.' && w[2].is_ascii_alphanumeric())
        .count();
    if !text.contains(' ') || joins >= 3 {
        text.replace('.', " ")
    } else {
        text
    }
}

fn trim_separators(s: &str) -> &str {
    s.trim_matches(|c: char| " \t-_.~:,".contains(c))
}

/// A series title from a release folder or file name, and the year it
/// names. Strips groups, release words, season and episode ranges.
pub fn clean_title(raw: &str) -> (String, Option<u16>) {
    static YEAR_PAREN: LazyLock<Regex> = LazyLock::new(|| re(r"\((19\d{2}|20\d{2})\)"));
    static LEAD_GROUP: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*\([^)]*\)\s*"));
    static RELEASE_PAREN: LazyLock<Regex> =
        LazyLock::new(|| re(r"\([^)]*(\d{3,4}p|x26[45]|hevc|bd|web|flac|aac|10.?bit|dual)[^)]*\)"));
    let mut text = normalize_separators(raw);
    let mut year = None;
    if let Some(m) = YEAR_PAREN.captures(&text) {
        year = m[1].parse().ok();
        text = YEAR_PAREN.replace(&text, " ").into_owned();
    }
    // A group tag in front: "(CBB) Tokyo Ghoul".
    text = LEAD_GROUP.replace(&text, "").into_owned();
    text = RELEASE_PAREN.replace_all(&text, " ").into_owned();
    let mut tokens: Vec<&str> = text.split_whitespace().collect();
    // The first token is always title ("86", "2001"); clutter can start after
    // it, unless that would leave only an article ("The complete Tenchi").
    for i in 1..tokens.len() {
        let (clutter, token_year) = starts_clutter(&tokens, i);
        if clutter && !(i == 1 && is_article(tokens[0])) {
            if year.is_none() {
                year = token_year;
            }
            tokens.truncate(i);
            break;
        }
    }
    while tokens.len() > 1
        && tokens
            .last()
            .is_some_and(|t| is_release_word(t) || trim_separators(t).is_empty() || is_article(t))
    {
        tokens.pop();
    }
    if tokens.len() == 1 && is_release_word(tokens[0]) {
        tokens.clear();
    }
    (trim_separators(&tokens.join(" ")).to_owned(), year)
}

/// YYYY-MM-DD from a date in the name, if a real date.
pub fn air_date(stem: &str) -> Option<String> {
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        re(r"(19\d{2}|20\d{2})[.\-_](1[0-2]|0?[1-9])[.\-_](3[01]|[12]\d|0?[1-9])")
    });
    let m = DATE.captures(stem)?;
    let (y, mo, d): (u32, u32, u32) = (m[1].parse().ok()?, m[2].parse().ok()?, m[3].parse().ok()?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let max = match mo {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (d <= max).then(|| format!("{y}-{mo:02}-{d:02}"))
}

/// Season, episode numbers, series and title from an episode file name.
pub fn parse_episode(stem: &str) -> EpisodeName {
    static PARENS: LazyLock<Regex> = LazyLock::new(|| re(r"\([^)]*\)"));
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"(19\d{2}|20\d{2})(?:\s*[.\-_]\s*|\s)(1[0-2]|0?[1-9])(?:\s*[.\-_]\s*|\s)(3[01]|[12]\d|0?[1-9])(?:\s|$)",
        )
    });
    static SXE_SPAN: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?:^|\s)S(\d{1,2})\s?E(\d{1,4})E(\d{1,4})"));
    static SXE: LazyLock<Regex> = LazyLock::new(|| re(r"(?:^|\s)S(\d{1,2})\s?E(\d{1,4})(?:v\d)?"));
    static NXM: LazyLock<Regex> = LazyLock::new(|| re(r"(?:^|\s)(\d{1,2})x(\d{1,4})(?:\s|$)"));
    static DASH_SPAN: LazyLock<Regex> =
        LazyLock::new(|| re(r"\s-\s(\d{1,4})\s*-\s*(\d{1,4})(?:\s|$)"));
    static COMPACT_SPAN: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?:^|\s)(\d{1,4})\s*-\s*(\d{1,4})(?:\s|$)"));
    static DASH: LazyLock<Regex> = LazyLock::new(|| re(r"\s-\s(\d{1,4})(?:v\d)?(?:\s|$)"));
    static WORD: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?:^|\s)(?:E|EP|Episode)\s?(\d{1,4})(?:v\d)?(?:\s|$)"));
    static TAIL: LazyLock<Regex> = LazyLock::new(|| re(r"\s(\d{1,3})(?:v\d)?\s*$"));

    // Parentheses go too ("(1080p)", "(2019)"): an episode name's year is noise.
    let text = PARENS
        .replace_all(&normalize_separators(stem), " ")
        .into_owned();
    let mut out = EpisodeName::default();
    let split = |out: &mut EpisodeName, m: regex::Match<'_>| {
        out.series = clean_title(&text[..m.start()]).0;
        out.title = clean_title(&text[m.end()..]).0;
    };
    let num = |s: &str| s.parse::<u32>().ok();

    // A date before the bare-number rules, or YYYY.MM.DD reads as episode
    // DD; but an explicit SxxEyy still gives the numbers ("S10E94 - 2005-07-27").
    let explicit = SXE_SPAN.is_match(&text) || SXE.is_match(&text) || NXM.is_match(&text);
    if !explicit
        && let Some(m) = DATE.find(&text)
        && let Some(date) = air_date(stem)
    {
        split(&mut out, m);
        out.air_date = Some(date);
        return out;
    }
    if let Some(c) = SXE_SPAN.captures(&text) {
        (out.season, out.episode, out.episode_end) = (num(&c[1]), num(&c[2]), num(&c[3]));
        split(&mut out, c.get(0).unwrap());
    } else if let Some(c) = SXE.captures(&text) {
        (out.season, out.episode) = (num(&c[1]), num(&c[2]));
        split(&mut out, c.get(0).unwrap());
    } else if let Some(c) = NXM.captures(&text) {
        (out.season, out.episode) = (num(&c[1]), num(&c[2]));
        split(&mut out, c.get(0).unwrap());
    } else if let Some(c) = DASH_SPAN
        .captures(&text)
        .or_else(|| COMPACT_SPAN.captures(&text))
    {
        (out.episode, out.episode_end) = (num(&c[1]), num(&c[2]));
        split(&mut out, c.get(0).unwrap());
    } else if let Some(c) = DASH
        .captures(&text)
        .or_else(|| WORD.captures(&text))
        .or_else(|| TAIL.captures(&text))
    {
        out.episode = num(&c[1]);
        split(&mut out, c.get(0).unwrap());
    } else if let Some((at, len, n)) = leading_number(&text).or_else(|| middle_number(&text)) {
        out.episode = Some(n);
        out.series = clean_title(&text[..at]).0;
        out.title = clean_title(&text[at + len..]).0;
    } else {
        out.series = clean_title(&text).0;
    }
    out.air_date = air_date(stem);
    out
}

/// An episode number that starts the name: "21. The Path of Destruction",
/// "01 Koyomi Stone". Years are titles ("2001 …"), not episodes.
fn leading_number(text: &str) -> Option<(usize, usize, u32)> {
    static LEAD: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*(\d{1,4})(?:v\d)?(?:\.\s*|\s+|$)"));
    let c = LEAD.captures(text)?;
    let digits = &c[1];
    if year_of(digits).is_some() {
        return None;
    }
    let m = c.get(0)?;
    Some((m.start(), m.len(), digits.parse().ok()?))
}

/// An episode number inside the name, after the series: zero-padded
/// ("Blue Exorcist 01 The Devil Resides…") or followed by release clutter
/// ("Dragon Ball Z 131 DBOX 480p"). Plain numbers that run on into words
/// stay part of the title ("Mob Psycho 100").
fn middle_number(text: &str) -> Option<(usize, usize, u32)> {
    let tokens: Vec<(usize, &str)> = text
        .split_whitespace()
        .map(|t| (t.as_ptr() as usize - text.as_ptr() as usize, t))
        .collect();
    let words: Vec<&str> = tokens.iter().map(|(_, t)| *t).collect();
    for i in 1..tokens.len() {
        let (at, token) = tokens[i];
        let digits =
            token.trim_end_matches(|c: char| c == 'v' || c.is_ascii_digit() && token.contains('v'));
        let digits = if digits.is_empty() { token } else { digits };
        if !(2..=4).contains(&digits.len()) || !is_digits(digits) || year_of(digits).is_some() {
            continue;
        }
        let padded = digits.starts_with('0');
        let then_clutter = i + 1 < tokens.len() && starts_clutter(&words, i + 1).0;
        if padded || then_clutter {
            return Some((at, token.len(), digits.parse().ok()?));
        }
    }
    None
}

/// "Season 02", "S3", "season 1" → the number; "Specials" → 0.
pub fn season_folder(name: &str) -> Option<u32> {
    static SEASON: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*(?:season|s)\s*0*(\d{1,2})\s*$"));
    if name.trim().eq_ignore_ascii_case("specials") || name.trim().eq_ignore_ascii_case("special") {
        return Some(0);
    }
    SEASON.captures(name).and_then(|c| c[1].parse().ok())
}

/// A season named anywhere in a release folder ("Dexter S05",
/// "Scrubs Season 1 [1080p]", "BoJack.Horseman.S01.1080p"), for folders that
/// hold one season. Ranges ("S01-S07") name none.
/// A subfolder named for its series plus a season: "Mob Psycho 100 III",
/// "Mob Psycho 100 2nd Season" inside "Mob Psycho 100". Only beside the
/// series' own title, so "Lupin III" or "Gundam X" stay titles.
pub fn season_after_title(folder: &str, series: &str) -> Option<u32> {
    let folder = clean_title(folder).0.to_lowercase();
    let rest = folder.strip_prefix(&series.to_lowercase())?.trim();
    let rest = rest.strip_suffix(" season").unwrap_or(rest);
    let roman = ["i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix", "x"];
    if let Some(at) = roman.iter().position(|r| *r == rest) {
        return Some(at as u32 + 1);
    }
    let digits = rest.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let suffix = &rest[digits.len()..];
    match (digits.parse::<u32>(), suffix) {
        (Ok(n), "st" | "nd" | "rd" | "th") if (1..=30).contains(&n) => Some(n),
        _ => None,
    }
}

pub fn season_in_name(name: &str) -> Option<u32> {
    static ONE: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?:^|[\s._\-\[(])(?:season\s*|s)0*(\d{1,2})(?:$|[\s._\])])"));
    static RANGE: LazyLock<Regex> = LazyLock::new(|| {
        re(r"s\d{1,2}\s*-\s*s?\d{1,2}|seasons?\s*\d{1,2}\s*-\s*\d{1,2}|\d-\d\s*seasons")
    });
    if RANGE.is_match(name) {
        return None;
    }
    // "(Season 5) … (Food Wars! Season 5)" says it twice.
    let mut found: Vec<u32> = ONE
        .captures_iter(name)
        .filter_map(|c| c[1].parse().ok())
        .collect();
    found.dedup();
    match found.as_slice() {
        [one] => Some(*one),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(stem: &str) -> EpisodeName {
        parse_episode(stem)
    }

    #[test]
    fn episodes_match_atrium() {
        let k = ep("[SubsPlease] Kaguya-sama wa Kokurasetai - 01 (1080p) [A1B2C3D4]");
        assert_eq!(
            (k.series.as_str(), k.season, k.episode, k.title.as_str()),
            ("Kaguya-sama wa Kokurasetai", None, Some(1), "")
        );
        let spy = ep("[Erai-raws] Spy x Family - 12v2 [1080p][Multiple Subtitle]");
        assert_eq!(
            (spy.series.as_str(), spy.episode),
            ("Spy x Family", Some(12))
        );
        let f = ep("Frieren.S01E05.1080p.WEB.x264");
        assert_eq!(
            (f.series.as_str(), f.season, f.episode, f.title.as_str()),
            ("Frieren", Some(1), Some(5), "")
        );
        let b = ep("Cowboy Bebop - 1x03 - Honky Tonk Women");
        assert_eq!(
            (b.series.as_str(), b.season, b.episode, b.title.as_str()),
            ("Cowboy Bebop", Some(1), Some(3), "Honky Tonk Women")
        );
        assert_eq!(ep("Mushishi Episode 7").episode, Some(7));
        assert_eq!(ep("Mushishi Episode 7").series, "Mushishi");
        assert_eq!(ep("Mushishi 07").episode, Some(7));
        assert_eq!(ep("One Piece - 1071").episode, Some(1071));
        let movie = ep("Your Name (2016)");
        assert_eq!((movie.series.as_str(), movie.episode), ("Your Name", None));
        let multi = ep("Show - 01-02");
        assert_eq!((multi.episode, multi.episode_end), (Some(1), Some(2)));
        let sxe = ep("Show S01E03E04");
        assert_eq!(
            (sxe.season, sxe.episode, sxe.episode_end),
            (Some(1), Some(3), Some(4))
        );
        let scene = ep("The.Daily.Show.2024.03.05.Guest.720p.WEB.h264-EDITH");
        assert_eq!(
            (
                scene.series.as_str(),
                scene.episode,
                scene.air_date.as_deref()
            ),
            ("The Daily Show", None, Some("2024-03-05"))
        );
        let dated = ep("[Group] Show - 2024.03.01 - Spring");
        assert_eq!(
            (
                dated.series.as_str(),
                dated.episode,
                dated.air_date.as_deref()
            ),
            ("Show", None, Some("2024-03-01"))
        );
    }

    #[test]
    fn episodes_from_a_real_library() {
        let t = ep("Trailer.Park.Boys.S11E07.I.Look.Like.A.Dick.1080p.NF.WEBRip.DD5.1.x264-RTN");
        assert_eq!(
            (t.series.as_str(), t.season, t.episode),
            ("Trailer Park Boys", Some(11), Some(7))
        );
        assert_eq!(t.title, "I Look Like A Dick");
        let d = ep("The Daily Show - S10E94 - 2005-07-27 - Bob Costas SDTV");
        assert_eq!(
            (d.season, d.episode, d.air_date.as_deref()),
            (Some(10), Some(94), Some("2005-07-27")),
            "numbers and the date"
        );
        let s = ep("Scrubs S01E05 My Two Dads  [1080p x265 10bit Joy]");
        assert_eq!(
            (s.series.as_str(), s.season, s.episode, s.title.as_str()),
            ("Scrubs", Some(1), Some(5), "My Two Dads")
        );
        let o = ep(
            "[Anime Time] One Piece - 0911 - Bringing Down the Emperor of the Sea! A Secret Raid Operation Begins!",
        );
        assert_eq!((o.series.as_str(), o.episode), ("One Piece", Some(911)));
        let h = ep("[Judas] Hunter x Hunter (2011) - S01E020");
        assert_eq!(
            (h.series.as_str(), h.season, h.episode),
            ("Hunter x Hunter", Some(1), Some(20))
        );
    }

    #[test]
    fn numbers_at_the_start_or_in_the_middle() {
        let g = ep("21. The Path of Destruction [1280x720.BDRip]");
        assert_eq!(
            (g.episode, g.title.as_str()),
            (Some(21), "The Path of Destruction")
        );
        let m = ep("01 Koyomi Stone");
        assert_eq!((m.episode, m.title.as_str()), (Some(1), "Koyomi Stone"));
        let dbz = ep("Dragon Ball Z.131.DBOX.480p.x264-iKaos [v3] [F3E938A3]");
        assert_eq!(
            (dbz.series.as_str(), dbz.episode),
            ("Dragon Ball Z", Some(131))
        );
        let b = ep("[AnimeRG] Blue Exorcist 01 The Devil Resides in Human Souls [FK99]");
        assert_eq!(
            (b.series.as_str(), b.episode, b.title.as_str()),
            ("Blue Exorcist", Some(1), "The Devil Resides in Human Souls")
        );
        // Numbers that belong to the title stay there.
        assert_eq!(ep("Mob Psycho 100 Season Finale Special").episode, None);
        assert_eq!(ep("2001 A Space Odyssey").episode, None);
        assert_eq!(ep("Ocean's 11 Heist Plan").episode, None);
    }

    #[test]
    fn titles_match_atrium() {
        let cases = [
            (
                "Akira REPACK 2160p UHD BluRay TrueHD 5.1 HDR x265-Chotab",
                "Akira",
            ),
            ("(CBB) Tokyo Ghoul - The Complete Series", "Tokyo Ghoul"),
            (
                "Cells at Work! S01-S02+SP 1080p Dual Audio BDRip 10 bits DD x265-EMBER",
                "Cells at Work!",
            ),
            (
                "Cowboy.Bebop.S01.1080p.10Bit.X265.BDRip.AAC5.1.Dual.Audio",
                "Cowboy Bebop",
            ),
            (
                "One Piece (0001-1071+Movies+Specials).1080p.BD+CR-Web-DL.Dual.Audio.HEVC.10bit x265.AAC.Multi.Sub-Anime.Time",
                "One Piece",
            ),
            ("Blue Exorcist (Ao no Exorcist)", "Blue Exorcist"),
            ("Haikyuu!! (Season 4 Part 1)", "Haikyuu!!"),
            ("Death Note - 01 ~ 37", "Death Note"),
            ("Bleach 001-055", "Bleach"),
            ("Golden Time 01-24", "Golden Time"),
            (
                "Fullmetal Alchemist Brotherhood + OVA Complete v2",
                "Fullmetal Alchemist Brotherhood",
            ),
            (
                "Anohana - The Flower We Saw That Day v2",
                "Anohana - The Flower We Saw That Day",
            ),
            ("Koe no Katachi a.k.a A Silent Voice 2016", "Koe no Katachi"),
            (
                "Kaguya-sama - Love is War S2 -END",
                "Kaguya-sama - Love is War",
            ),
            (
                "Kimi no na wa. 2016 2160p Remux HEVC DTS-HD MA 5.1-Jin",
                "Kimi no na wa",
            ),
            (
                "The complete Tenchi Muyou! Muyo! collection",
                "The complete Tenchi Muyou! Muyo!",
            ),
            (
                "Rurouni Kenshin Trust & Betrayal 1080p BluRay DTS x264-HDxT",
                "Rurouni Kenshin Trust & Betrayal",
            ),
            ("86", "86"),
            ("Mob Psycho 100", "Mob Psycho 100"),
            ("Welcome to the N.H.K", "Welcome to the N.H.K"),
            (
                "Psycho-Pass - Sinners of the System (Movie Trilogy)",
                "Psycho-Pass - Sinners of the System",
            ),
        ];
        for (raw, want) in cases {
            assert_eq!(clean_title(raw).0, want, "{raw}");
        }
        assert_eq!(
            clean_title("Clannad 2007 S01 1080p BluRay Opus2 0 H 265-ChucksMux"),
            ("Clannad".into(), Some(2007))
        );
        assert_eq!(
            clean_title("Kaguya-sama - Love is War (2019) [BD 1080p]"),
            ("Kaguya-sama - Love is War".into(), Some(2019))
        );
        assert_eq!(
            clean_title("Frieren_Beyond_Journeys_End").0,
            "Frieren Beyond Journeys End"
        );
        assert_eq!(
            clean_title("Mob.Psycho.100.1080p.BluRay").0,
            "Mob Psycho 100"
        );
        assert_eq!(clean_title("Mushishi").1, None);
    }

    #[test]
    fn titles_from_a_real_library() {
        let cases = [
            (
                "Aqua.Teen.Hunger.Force.S06.1080p.HMAX.WEBRip.DD.5.1.x265-EDGE2020",
                "Aqua Teen Hunger Force",
            ),
            (
                "Aqua.Teen.Hunger.Force.S03.1080p.HMAX.WEBRip.DD.2.0.x265-EDGE2020",
                "Aqua Teen Hunger Force",
            ),
            (
                "Arrested Development S01 1080p Remux AVC FLAC 2.0-TT",
                "Arrested Development",
            ),
            (
                "BoJack.Horseman.S01.1080p.BluRay.DDP5.1.x264-pcroland",
                "BoJack Horseman",
            ),
            (
                "Parks and Recreation (2009) S04 (1080p AMZN WEB-DL H265 SDR DDP 5.1 English - HONE)",
                "Parks and Recreation",
            ),
            (
                "[SubsPlease] Spy x Family (01-25) (1080p) [Batch]",
                "Spy x Family",
            ),
            (
                "Cyberpunk.Edgerunners.S01.1080p.BluRay.Dual-Audio.Opus5.1.x265-YURASUKA",
                "Cyberpunk Edgerunners",
            ),
            ("Dexter Complete BR 10bit hevc-d3g", "Dexter"),
        ];
        for (raw, want) in cases {
            assert_eq!(clean_title(raw).0, want, "{raw}");
        }
    }

    #[test]
    fn season_folders() {
        assert_eq!(season_folder("Season 02"), Some(2));
        assert_eq!(season_folder("S3"), Some(3));
        assert_eq!(season_folder("season 1"), Some(1));
        assert_eq!(season_folder("Specials"), Some(0));
        assert_eq!(season_folder("Extras 2"), None);
    }

    #[test]
    fn seasons_after_the_series_title() {
        assert_eq!(
            season_after_title("Mob Psycho 100 III", "Mob Psycho 100"),
            Some(3)
        );
        assert_eq!(
            season_after_title("[DB] Mob Psycho 100 II (BD 1080p)", "Mob Psycho 100"),
            Some(2)
        );
        assert_eq!(
            season_after_title("Mob Psycho 100 2nd Season", "Mob Psycho 100"),
            Some(2)
        );
        assert_eq!(
            season_after_title("Lupin III", "Studio Ghibli Collection"),
            None
        );
        assert_eq!(
            season_after_title("After War Gundam X", "Mobile Suit Gundam"),
            None
        );
        assert_eq!(
            season_after_title("Mob Psycho 100", "Mob Psycho 100"),
            None,
            "the title alone"
        );
        assert_eq!(
            season_after_title("Mob Psycho 100 Reigen", "Mob Psycho 100"),
            None
        );
    }

    #[test]
    fn seasons_named_in_release_folders() {
        assert_eq!(season_in_name("Dexter S05"), Some(5));
        assert_eq!(
            season_in_name(
                "[Anime Time] Shokugeki No Souma (Season 5) [1080p] (Food Wars! Season 5) [Batch]"
            ),
            Some(5),
            "said twice"
        );
        assert_eq!(
            season_in_name("Show S01 and S02"),
            None,
            "two different seasons"
        );
        assert_eq!(
            season_in_name("Scrubs Season 1  [1080p AI x265 10bit Joy]"),
            Some(1)
        );
        assert_eq!(
            season_in_name("BoJack.Horseman.S01.1080p.BluRay.DDP5.1.x264-pcroland"),
            Some(1)
        );
        assert_eq!(
            season_in_name("Workaholics (2008) Complete S01-S07 (1080p Bluray)"),
            None
        );
        assert_eq!(
            season_in_name("LOST.1-6.Seasons.2004-2010.MPEG-4.Blu-Ray.Remux.1080p"),
            None
        );
        assert_eq!(season_in_name("Mushishi"), None);
    }

    #[test]
    fn air_dates_are_real_dates() {
        assert_eq!(air_date("Show 2024.02.29"), Some("2024-02-29".into()));
        assert_eq!(air_date("Show 2023.02.29"), None);
        assert_eq!(air_date("Show 2024-4-31"), None);
    }
}
