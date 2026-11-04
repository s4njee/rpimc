use std::fs;
use std::path::{Path, PathBuf};

use super::*;

struct Fixture {
    root: PathBuf,
    lib: Library,
    source: Source,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn touch(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn fixture(name: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("rpimc-lib-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let movies = root.join("movies");
    fs::create_dir_all(&movies).unwrap();
    let lib = Library::open_in_memory(root.join("art")).unwrap();
    let source = lib
        .sync_sources(&[SourceConfig {
            name: "Films".into(),
            path: movies,
            kind: SourceKind::Movies,
        }])
        .unwrap()
        .remove(0);
    Fixture { root, lib, source }
}

impl Fixture {
    fn movies_dir(&self) -> PathBuf {
        PathBuf::from(&self.source.path)
    }
    fn scan(&self) -> ScanStats {
        self.lib.scan(&self.source, |_| {}).unwrap()
    }
    fn titles(&self) -> Vec<(String, Option<u16>)> {
        self.lib
            .movies()
            .unwrap()
            .into_iter()
            .map(|m| (m.title, m.year))
            .collect()
    }
}

#[test]
fn scans_films_and_skips_junk() {
    let f = fixture("junk");
    let m = f.movies_dir();
    touch(&m.join("Arrival (2016)/Arrival (2016).mkv"), b"a");
    touch(&m.join("The.Matrix.1999.1080p.BluRay.mkv"), b"b");
    touch(&m.join("Arrival (2016)/Arrival-trailer.mkv"), b"c");
    touch(&m.join("Heat (1995)/extras/behind.mkv"), b"d");
    touch(&m.join("notes.txt"), b"e");
    touch(&m.join("Placeholder (2001).mkv"), b"");
    let stats = f.scan();
    assert_eq!((stats.files, stats.new, stats.movies), (2, 2, 2));
    assert_eq!(
        f.titles(),
        [
            ("Arrival".into(), Some(2016)),
            ("The Matrix".into(), Some(1999))
        ]
    );
}

#[test]
fn versions_and_stacks_make_one_card() {
    let f = fixture("versions");
    let m = f.movies_dir();
    touch(&m.join("Arrival (2016) - 4K.mkv"), b"4k");
    touch(&m.join("Arrival.2016.1080p.mkv"), b"hd");
    touch(&m.join("Saga.2020.cd1.mkv"), b"1");
    touch(&m.join("Saga.2020.cd2.mkv"), b"2");
    f.scan();
    let movies = f.lib.movies().unwrap();
    assert_eq!(movies.len(), 2);
    let arrival = movies.iter().find(|c| c.title == "Arrival").unwrap();
    let files = f.lib.movie_files(arrival.id).unwrap();
    assert_eq!(files.len(), 2);
    assert!(files.iter().any(|x| x.edition.as_deref() == Some("4K")));
    let saga = movies.iter().find(|c| c.title == "Saga").unwrap();
    let parts: Vec<u32> = f
        .lib
        .movie_files(saga.id)
        .unwrap()
        .iter()
        .map(|x| x.part)
        .collect();
    assert_eq!(parts, [1, 2]);
}

#[test]
fn generic_file_names_take_the_folder_name() {
    let f = fixture("generic");
    touch(&f.movies_dir().join("Heat (1995)/movie.mkv"), b"h");
    f.scan();
    assert_eq!(f.titles(), [("Heat".into(), Some(1995))]);
}

#[test]
fn rescans_are_incremental_and_keep_missing_films() {
    let f = fixture("incremental");
    let m = f.movies_dir();
    touch(&m.join("Heat (1995).mkv"), b"h");
    touch(&m.join("Ran (1985).mkv"), b"r");
    f.scan();
    let heat = f
        .lib
        .movies()
        .unwrap()
        .into_iter()
        .find(|c| c.title == "Heat")
        .unwrap();
    f.lib.save_progress(heat.id, 600.0, Some(10_000.0)).unwrap();

    let again = f.scan();
    assert_eq!((again.new, again.changed, again.missing), (0, 0, 0));

    fs::remove_file(m.join("Heat (1995).mkv")).unwrap();
    assert_eq!(f.scan().missing, 1);
    assert_eq!(f.titles(), [("Ran".into(), Some(1985))]);

    // It comes back with its resume point.
    touch(&m.join("Heat (1995).mkv"), b"h");
    f.scan();
    let heat = f
        .lib
        .movies()
        .unwrap()
        .into_iter()
        .find(|c| c.title == "Heat")
        .unwrap();
    assert_eq!(heat.position_s, 600.0);
}

#[test]
fn an_unreadable_root_fails_instead_of_marking_everything_missing() {
    let f = fixture("dead-share");
    touch(&f.movies_dir().join("Ran (1985).mkv"), b"r");
    f.scan();
    fs::remove_dir_all(f.movies_dir()).unwrap();
    assert!(f.lib.scan(&f.source, |_| {}).is_err());
    fs::create_dir_all(f.movies_dir()).unwrap();
    touch(&f.movies_dir().join("Ran (1985).mkv"), b"r");
    assert_eq!(f.scan().missing, 0);
}

#[test]
fn local_posters_are_found_and_scaled() {
    let f = fixture("art");
    let m = f.movies_dir();
    touch(&m.join("Heat (1995)/Heat (1995).mkv"), b"h");
    image::RgbImage::from_pixel(600, 900, image::Rgb([200, 40, 40]))
        .save(m.join("Heat (1995)/poster.jpg"))
        .unwrap();
    touch(&m.join("Ran (1985).mkv"), b"r");
    // A poster.jpg in a folder of several films is not any one film's.
    image::RgbImage::new(10, 10)
        .save(m.join("poster.jpg"))
        .unwrap();
    f.scan();
    let cards = f.lib.movies().unwrap();
    let heat = cards.iter().find(|c| c.title == "Heat").unwrap();
    let ran = cards.iter().find(|c| c.title == "Ran").unwrap();
    assert!(heat.has_poster && !ran.has_poster);
    let card = f.lib.card_poster(heat.id).unwrap().unwrap();
    let img = image::open(card).unwrap();
    assert_eq!((img.width(), img.height()), (art::CARD_W, art::CARD_H));
}

#[test]
fn watched_clears_the_resume_point() {
    let f = fixture("watched");
    touch(&f.movies_dir().join("Ran (1985).mkv"), b"r");
    f.scan();
    let id = f.lib.movies().unwrap()[0].id;
    f.lib.save_progress(id, 3000.0, Some(9000.0)).unwrap();
    f.lib.set_watched(id, true).unwrap();
    let state = f.lib.playstate(id).unwrap();
    assert!(state.watched);
    assert_eq!((state.position_s, state.play_count), (0.0, 1));
}

#[test]
fn probes_round_trip() {
    let f = fixture("probe");
    touch(&f.movies_dir().join("Ran (1985).mkv"), b"r");
    f.scan();
    let (file_id, _) = f.lib.unprobed(10).unwrap().remove(0);
    let probe = Probe {
        duration_s: Some(9600.0),
        video: Some(probe::VideoStream {
            codec: "hevc".into(),
            width: 3840,
            height: 2160,
            fps_num: 24000,
            fps_den: 1001,
            bit_depth: 10,
            hdr: Some("hdr10".into()),
        }),
        ..Default::default()
    };
    f.lib.set_probe(file_id, &probe).unwrap();
    assert!(f.lib.unprobed(10).unwrap().is_empty());
    let card = f.lib.movies().unwrap().remove(0);
    assert_eq!(
        (card.height, card.hdr.as_deref(), card.duration_s),
        (Some(2160), Some("hdr10"), Some(9600.0))
    );
    assert_eq!(
        f.lib.movie_files(card.id).unwrap()[0].probe.as_ref(),
        Some(&probe)
    );
}

fn heat_meta() -> MovieMetadata {
    MovieMetadata {
        tmdb_id: Some(949),
        imdb_id: Some("tt0113277".into()),
        title: Some("Heat".into()),
        year: Some(1995),
        overview: Some("Provider plot".into()),
        runtime_min: Some(170),
        genres: Some(vec!["Crime".into(), "Thriller".into()]),
        directors: Some(vec!["Michael Mann".into()]),
        cast: Some(vec![
            ("Al Pacino".into(), "Vincent Hanna".into()),
            ("Robert De Niro".into(), String::new()),
        ]),
        ..Default::default()
    }
}

#[test]
fn new_films_are_queued_for_a_match() {
    let f = fixture("queue");
    touch(&f.movies_dir().join("Heat (1995).mkv"), b"h");
    f.scan();
    let jobs = f.lib.next_jobs("tmdb", 10).unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(f.lib.match_query(jobs[0].movie_id).unwrap().title, "Heat");
    assert_eq!(f.lib.movies().unwrap()[0].match_state, "pending");
}

#[test]
fn local_metadata_locks_what_it_sets() {
    let f = fixture("locks");
    touch(&f.movies_dir().join("Heat (1995).mkv"), b"h");
    f.scan();
    let id = f.lib.movies().unwrap()[0].id;
    let local = MovieMetadata {
        overview: Some("My own plot".into()),
        ..Default::default()
    };
    f.lib.apply_metadata(id, &local, Origin::Local).unwrap();
    f.lib
        .apply_metadata(id, &heat_meta(), Origin::Provider)
        .unwrap();
    let d = f.lib.movie_detail(id).unwrap().unwrap();
    assert_eq!(
        d.overview.as_deref(),
        Some("My own plot"),
        "the NFO's plot survives"
    );
    assert_eq!(d.runtime_min, Some(170), "unlocked fields fill in");
    assert_eq!(d.genres, ["Crime", "Thriller"]);
    assert_eq!(d.directors, ["Michael Mann"]);
    assert_eq!(d.cast[0].character.as_deref(), Some("Vincent Hanna"));
    assert_eq!(d.cast[1].character, None);
    assert_eq!(d.locked, ["overview"]);
    assert_eq!(d.card.match_state, "matched");
    assert_eq!(d.tmdb_id, Some(949));
}

#[test]
fn versions_with_one_tmdb_id_merge_and_stay_merged() {
    let f = fixture("merge");
    let m = f.movies_dir();
    touch(&m.join("Blade Runner (1982).mkv"), b"theatrical");
    touch(&m.join("Blade Runner The Final Cut (1982).mkv"), b"final");
    f.scan();
    let cards = f.lib.movies().unwrap();
    assert_eq!(cards.len(), 2);
    let (a, b) = (cards[0].id, cards[1].id);
    f.lib.save_progress(b, 1200.0, Some(7000.0)).unwrap();
    let meta = MovieMetadata {
        tmdb_id: Some(78),
        title: Some("Blade Runner".into()),
        ..Default::default()
    };
    assert_eq!(f.lib.apply_metadata(a, &meta, Origin::Provider).unwrap(), a);
    assert_eq!(
        f.lib.apply_metadata(b, &meta, Origin::Provider).unwrap(),
        a,
        "merged into the first"
    );

    let cards = f.lib.movies().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(
        cards[0].position_s, 1200.0,
        "play state moves with the files"
    );
    assert_eq!(f.lib.movie_files(a).unwrap().len(), 2);

    // A changed file re-parses its name: the alias keeps it on the merged film.
    touch(
        &m.join("Blade Runner The Final Cut (1982).mkv"),
        b"final, remuxed",
    );
    f.scan();
    assert_eq!(f.lib.movies().unwrap().len(), 1);
}

#[test]
fn job_lifecycle() {
    let f = fixture("jobs");
    touch(&f.movies_dir().join("Ran (1985).mkv"), b"r");
    f.scan();
    let job = f.lib.next_jobs("tmdb", 10).unwrap()[0];
    f.lib.job_retry(job.id, "network down", 3600).unwrap();
    assert!(
        f.lib.next_jobs("tmdb", 10).unwrap().is_empty(),
        "not due yet"
    );
    assert_eq!(f.lib.pending_jobs("tmdb").unwrap(), 1);
    f.lib.enqueue(job.movie_id, "tmdb").unwrap();
    let again = f.lib.next_jobs("tmdb", 10).unwrap()[0];
    assert_eq!(again.attempts, 0, "a manual requeue starts over");
    f.lib.job_done(again.id).unwrap();
    assert_eq!(f.lib.pending_jobs("tmdb").unwrap(), 0);
    f.lib.enqueue(job.movie_id, "omdb").unwrap();
    let omdb = f.lib.next_jobs("omdb", 10).unwrap()[0];
    f.lib.job_failed(omdb.id, "bad id").unwrap();
    assert!(f.lib.next_jobs("omdb", 10).unwrap().is_empty());
}

#[test]
fn ratings_and_manual_match() {
    let f = fixture("ratings");
    touch(&f.movies_dir().join("Heat (1995).mkv"), b"h");
    f.scan();
    let id = f.lib.movies().unwrap()[0].id;
    let r = |source: &str, value: f64, max: f64| RatingEntry {
        source: source.into(),
        value,
        max,
        votes: None,
    };
    f.lib
        .set_ratings(id, &[r("metacritic", 76.0, 100.0), r("imdb", 8.3, 10.0)])
        .unwrap();
    let d = f.lib.movie_detail(id).unwrap().unwrap();
    assert_eq!(
        d.ratings
            .iter()
            .map(|r| r.source.as_str())
            .collect::<Vec<_>>(),
        ["imdb", "metacritic"]
    );

    let job = f.lib.next_jobs("tmdb", 1).unwrap()[0];
    f.lib.job_done(job.id).unwrap();
    assert_eq!(f.lib.set_manual_match(id, 949).unwrap(), id);
    let q = f.lib.match_query(id).unwrap();
    assert_eq!((q.tmdb_id, q.match_state.as_str()), (Some(949), "manual"));
    assert_eq!(
        f.lib.next_jobs("tmdb", 1).unwrap()[0].movie_id,
        id,
        "refetch queued"
    );
    // A provider pass afterwards does not demote it.
    f.lib
        .apply_metadata(id, &heat_meta(), Origin::Provider)
        .unwrap();
    assert_eq!(f.lib.movie_card(id).unwrap().unwrap().match_state, "manual");
}

#[test]
fn provider_art_shows_unless_local_art_exists_and_sweeps_keep_it() {
    let f = fixture("provider-art");
    touch(&f.movies_dir().join("Ran (1985).mkv"), b"r");
    f.scan();
    let id = f.lib.movies().unwrap()[0].id;
    let store = f.lib.art_store().join("tmdb");
    std::fs::create_dir_all(&store).unwrap();
    let poster = store.join("ran.jpg");
    image::RgbImage::from_pixel(500, 750, image::Rgb([10, 20, 30]))
        .save(&poster)
        .unwrap();
    let orphan = store.join("unused.jpg");
    image::RgbImage::new(4, 4).save(&orphan).unwrap();
    f.lib
        .set_provider_art(id, ArtKind::Poster, &poster)
        .unwrap();
    assert!(f.lib.movies().unwrap()[0].has_poster);
    let card = f.lib.card_poster(id).unwrap().unwrap();

    let (removed, _) = f.lib.sweep_art().unwrap();
    assert_eq!(removed, 1);
    assert!(poster.exists() && card.exists() && !orphan.exists());
}

#[test]
fn discovered_sources_must_be_mounted_and_config_wins() {
    let f = fixture("discovered");
    let share = f.root.join("share");
    fs::create_dir_all(&share).unwrap();
    touch(&share.join("Ran (1985).mkv"), b"r");
    let source = f
        .lib
        .add_discovered_source("movies on freya", &share, SourceKind::Movies)
        .unwrap();
    assert_eq!(source.origin, "zeroconf");
    // A plain folder is not a mount point: nothing is scanned, nothing marked.
    let err = f.lib.scan(&source, |_| {}).unwrap_err();
    assert!(err.to_string().contains("not mounted"));

    // Discovery never takes over a configured source.
    let again = f
        .lib
        .add_discovered_source("other", Path::new(&f.source.path), SourceKind::Shows)
        .unwrap();
    assert_eq!(
        (again.origin.as_str(), again.kind, again.name.as_str()),
        ("config", SourceKind::Movies, "Films")
    );
}

#[test]
fn sources_dropped_from_the_config_stop_being_scanned() {
    let f = fixture("dropped");
    assert_eq!(f.lib.sources().unwrap().len(), 1);
    f.lib.sync_sources(&[]).unwrap();
    assert!(f.lib.sources().unwrap().is_empty());
}

#[test]
fn mount_points_are_detected() {
    assert!(is_mount_point(Path::new("/proc")));
    assert!(!is_mount_point(
        &std::env::temp_dir().join("rpimc-not-a-mount")
    ));
}
