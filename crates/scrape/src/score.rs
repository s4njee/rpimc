//! Choosing a search result for a file name (plan.md 4.2): auto-accept only
//! above a threshold with a clear lead; otherwise leave it to the user.

/// One search result, provider-neutral.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Candidate {
    pub id: u64,
    pub title: String,
    pub original_title: String,
    pub year: Option<u16>,
    pub popularity: f64,
    /// Provider image path, for showing the choice to a person.
    pub poster_path: Option<String>,
    /// Other names it goes by (AniList's English, native and synonyms).
    pub alt_titles: Vec<String>,
}

/// Score at or above which a result can be accepted (with a year to check).
pub(crate) const ACCEPT: f64 = 0.85;
/// A runner-up this close is a tie.
pub(crate) const TIE: f64 = 0.05;
/// In a tie, the best must be this many times more popular to win.
const POPULARITY_LEAD: f64 = 3.0;

/// Lower-case letters and digits, accents folded, "&" as "and", single
/// spaces between words; apostrophes join words ("Schindler's").
pub fn normalize(text: &str) -> String {
    normalize_with(text, true)
}

/// `join_apostrophes = false` splits at them instead, as French elision
/// wants ("d'Amélie" is "d amelie").
fn normalize_with(text: &str, join_apostrophes: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = true;
    for c in text.chars() {
        if c == '&' {
            if !space {
                out.push(' ');
            }
            out.push_str("and ");
            space = true;
            continue;
        }
        if (c == '\'' || c == '’') && join_apostrophes {
            continue;
        }
        let folded = fold(c);
        if folded.is_alphanumeric() {
            out.extend(folded.to_lowercase());
            space = false;
        } else if !space {
            out.push(' ');
            space = true;
        }
    }
    out.trim_end().to_owned()
}

/// Latin letters with accents to their base letter; others unchanged.
fn fold(c: char) -> char {
    const FROM: &str = "àáâãäåāăąçćčďèéêëēėęěìíîïīįłñńňòóôõöøōőŕřśšşťùúûüūůűųýÿžźżÀÁÂÃÄÅĀĂĄÇĆČĎÈÉÊËĒĖĘĚÌÍÎÏĪĮŁÑŃŇÒÓÔÕÖØŌŐŔŘŚŠŞŤÙÚÛÜŪŮŰŲÝŸŽŹŻ";
    const TO: &str = "aaaaaaaaacccdeeeeeeeeiiiiiilnnnooooooooorrssstuuuuuuuuyyzzzAAAAAAAAACCCDEEEEEEEEIIIIIILNNNOOOOOOOORRSSSTUUUUUUUUYYZZZ";
    FROM.chars()
        .position(|f| f == c)
        .and_then(|i| TO.chars().nth(i))
        .unwrap_or(c)
}

fn without_article(s: &str) -> &str {
    for a in ["the ", "a ", "an "] {
        if let Some(rest) = s.strip_prefix(a) {
            return rest;
        }
    }
    s
}

/// 1.0 for the same title (articles optional); otherwise the Dice
/// coefficient of their word sets. Apostrophes are tried both joining and
/// splitting words, since file names lose them either way.
pub fn title_similarity(a: &str, b: &str) -> f64 {
    let mut best = 0.0f64;
    for join_a in [true, false] {
        for join_b in [true, false] {
            best = best.max(similarity_of(
                &normalize_with(a, join_a),
                &normalize_with(b, join_b),
            ));
        }
    }
    best
}

fn similarity_of(a: &str, b: &str) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b || without_article(a) == without_article(b) {
        return 1.0;
    }
    let wa: std::collections::HashSet<&str> = a.split(' ').collect();
    let wb: std::collections::HashSet<&str> = b.split(' ').collect();
    let common = wa.intersection(&wb).count() as f64;
    2.0 * common / (wa.len() + wb.len()) as f64
}

fn year_score(want: u16, got: Option<u16>) -> f64 {
    match got {
        None => 0.5,
        Some(y) => match want.abs_diff(y) {
            0 => 1.0,
            // Festival vs. release year, or a late-December release.
            1 => 0.75,
            _ => 0.0,
        },
    }
}

/// How well `c` fits a file named `title` from `year` (0..=1).
pub fn score(title: &str, year: Option<u16>, c: &Candidate) -> f64 {
    let t = std::iter::once(&c.title)
        .chain(std::iter::once(&c.original_title))
        .chain(&c.alt_titles)
        .map(|candidate| title_similarity(title, candidate))
        .fold(0.0, f64::max);
    match year {
        Some(y) => 0.65 * t + 0.35 * year_score(y, c.year),
        None => t,
    }
}

/// The candidate to accept automatically, if any.
pub fn decide(title: &str, year: Option<u16>, candidates: &[Candidate]) -> Option<usize> {
    let mut ranked: Vec<(usize, f64)> = candidates
        .iter()
        .enumerate()
        .map(|(i, c)| (i, score(title, year, c)))
        .collect();
    ranked.sort_by(|a, b| {
        b.1.total_cmp(&a.1).then(
            candidates[b.0]
                .popularity
                .total_cmp(&candidates[a.0].popularity),
        )
    });
    let &(best, best_score) = ranked.first()?;
    // Without a year only an exact title is good enough.
    let needed = if year.is_some() { ACCEPT } else { 1.0 };
    if best_score < needed {
        return None;
    }
    match ranked.get(1) {
        Some(&(runner, runner_score)) if runner_score >= best_score - TIE => {
            let (pb, pr) = (candidates[best].popularity, candidates[runner].popularity);
            (pb >= POPULARITY_LEAD * pr.max(0.001)).then_some(best)
        }
        _ => Some(best),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(id: u64, title: &str, year: u16, popularity: f64) -> Candidate {
        Candidate {
            id,
            title: title.into(),
            original_title: title.into(),
            year: Some(year),
            popularity,
            poster_path: None,
            alt_titles: Vec::new(),
        }
    }

    #[test]
    fn normalizing() {
        assert_eq!(normalize("Amélie"), "amelie");
        assert_eq!(normalize("Schindler's List"), "schindlers list");
        assert_eq!(normalize("Fast & Furious"), "fast and furious");
        assert_eq!(normalize("Léon: The Professional"), "leon the professional");
        assert_eq!(normalize("  WALL·E "), "wall e");
    }

    #[test]
    fn similarity() {
        assert_eq!(title_similarity("The Matrix", "Matrix"), 1.0);
        assert_eq!(title_similarity("Amelie", "Amélie"), 1.0);
        assert!(title_similarity("Blade Runner 2049", "Blade Runner") < 0.85);
        assert_eq!(title_similarity("", "x"), 0.0);
    }

    #[test]
    fn year_picks_the_remake_or_the_original() {
        let things = [
            c(1091, "The Thing", 1982, 30.0),
            c(60935, "The Thing", 2011, 25.0),
        ];
        assert_eq!(decide("The Thing", Some(1982), &things), Some(0));
        assert_eq!(decide("The Thing", Some(2011), &things), Some(1));
        // One year off is still the same film.
        assert_eq!(decide("The Thing", Some(1983), &things), Some(0));
    }

    #[test]
    fn a_wrong_year_or_title_is_not_accepted() {
        let heat = [c(949, "Heat", 1995, 40.0)];
        assert_eq!(decide("Heat", Some(2003), &heat), None);
        assert_eq!(decide("Heathers", Some(1995), &heat), None);
    }

    #[test]
    fn without_a_year_only_a_clear_favourite_wins() {
        let dunes = [c(438631, "Dune", 2021, 120.0), c(841, "Dune", 1984, 20.0)];
        assert_eq!(decide("Dune", None, &dunes), Some(0));
        let close = [c(1, "Solaris", 2002, 15.0), c(2, "Solaris", 1972, 12.0)];
        assert_eq!(decide("Solaris", None, &close), None);
    }

    #[test]
    fn original_titles_count() {
        let film = Candidate {
            id: 11645,
            title: "Ran".into(),
            original_title: "乱".into(),
            year: Some(1985),
            popularity: 10.0,
            poster_path: None,
            alt_titles: Vec::new(),
        };
        assert_eq!(
            decide("Ran", Some(1985), std::slice::from_ref(&film)),
            Some(0)
        );
        let amelie = Candidate {
            id: 194,
            title: "Amélie".into(),
            original_title: "Le Fabuleux Destin d'Amélie Poulain".into(),
            year: Some(2001),
            popularity: 20.0,
            poster_path: None,
            alt_titles: Vec::new(),
        };
        assert_eq!(
            decide("Le Fabuleux Destin d Amelie Poulain", Some(2001), &[amelie]),
            Some(0)
        );
    }

    #[test]
    fn alternative_titles_count() {
        let frieren = Candidate {
            id: 154587,
            title: "Frieren: Beyond Journey's End".into(),
            original_title: "Sousou no Frieren".into(),
            year: Some(2023),
            popularity: 300_000.0,
            poster_path: None,
            alt_titles: vec!["Frieren".into(), "葬送のフリーレン".into()],
        };
        assert_eq!(
            decide("Frieren", Some(2023), std::slice::from_ref(&frieren)),
            Some(0)
        );
    }

    #[test]
    fn nothing_found_is_nothing_accepted() {
        assert_eq!(decide("Anything", Some(2000), &[]), None);
    }
}
