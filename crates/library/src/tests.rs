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
    assert_eq!((stats.files, stats.new, stats.titles), (2, 2, 2));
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
    #[cfg(target_os = "linux")]
    assert!(is_mount_point(Path::new("/proc")));
    assert!(!is_mount_point(
        &std::env::temp_dir().join("rpimc-not-a-mount")
    ));
}

fn series_fixture(name: &str, kind: SourceKind) -> (Fixture, Source) {
    let f = fixture(name);
    let dir = f.root.join(kind.as_str());
    fs::create_dir_all(&dir).unwrap();
    let mut configs = vec![SourceConfig {
        name: "Films".into(),
        path: f.movies_dir(),
        kind: SourceKind::Movies,
    }];
    configs.push(SourceConfig {
        name: kind.as_str().into(),
        path: dir,
        kind,
    });
    let source = f
        .lib
        .sync_sources(&configs)
        .unwrap()
        .into_iter()
        .find(|s| s.kind == kind)
        .unwrap();
    (f, source)
}

#[test]
fn tv_seasons_from_release_folders_make_one_series() {
    let (f, tv) = series_fixture("tv", SourceKind::Shows);
    let root = PathBuf::from(&tv.path);
    touch(&root.join("Aqua.Teen.Hunger.Force.S03.1080p.WEB-EDGE/Aqua.Teen.Hunger.Force.S03E06.Little.Brittle.mkv"), b"1");
    touch(
        &root.join(
            "Aqua.Teen.Hunger.Force.S03.1080p.WEB-EDGE/Aqua.Teen.Hunger.Force.S03E07.Shake.mkv",
        ),
        b"2",
    );
    touch(&root.join("Aqua.Teen.Hunger.Force.S06.1080p.WEB-EDGE/Aqua.Teen.Hunger.Force.S06E01.Totem.Pole.mkv"), b"3");
    touch(&root.join("Aqua.Teen.Hunger.Force.S06.1080p.WEB-EDGE/Specials/Aqua.Teen.Hunger.Force.S00E01.Pilot.mkv"), b"4");
    touch(
        &root.join("Andor.S02E10.HDR.2160p.WEB.h265-ETHEL.mkv"),
        b"5",
    );
    image::RgbImage::new(20, 30)
        .save(root.join("Aqua.Teen.Hunger.Force.S03.1080p.WEB-EDGE/poster.jpg"))
        .unwrap();
    let stats = f.lib.scan(&tv, |_| {}).unwrap();
    assert_eq!((stats.files, stats.new, stats.titles), (5, 5, 2));

    let cards = f.lib.series_cards(SourceKind::Shows).unwrap();
    assert_eq!(
        cards.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(),
        ["Andor", "Aqua Teen Hunger Force"]
    );
    let aqua = &cards[1];
    assert_eq!(
        (aqua.episodes, aqua.unwatched, aqua.has_poster),
        (4, 4, true)
    );
    assert!(
        f.lib.movies().unwrap().is_empty(),
        "nothing lands in Movies"
    );

    let d = f.lib.series_detail(aqua.id).unwrap().unwrap();
    let seasons: Vec<Option<u32>> = d.seasons.iter().map(|s| s.season).collect();
    assert_eq!(seasons, [Some(3), Some(6), Some(0)], "specials last");
    assert_eq!(
        d.seasons[0].episodes[0].title.as_deref(),
        Some("Little Brittle")
    );
    assert_eq!(d.next_up, Some(d.seasons[0].episodes[0].id));

    // Watching S03E07 moves "next up" past it, skipping the special.
    let e7 = Item::Episode(d.seasons[0].episodes[1].id);
    f.lib.set_item_watched(e7, true).unwrap();
    let d = f.lib.series_detail(aqua.id).unwrap().unwrap();
    assert_eq!(d.next_up, Some(d.seasons[1].episodes[0].id));
    assert_eq!(d.card.unwatched, 3);
    assert_eq!(
        f.lib.item_title(e7).unwrap(),
        "Aqua Teen Hunger Force · S03E07 · Shake"
    );

    // Rescans are incremental; a vanished season keeps its play state.
    assert_eq!(f.lib.scan(&tv, |_| {}).unwrap().new, 0);
}

#[test]
fn anime_counts_absolutely_and_tracks_progress() {
    let (f, anime) = series_fixture("anime", SourceKind::Anime);
    let root = PathBuf::from(&anime.path);
    let batch = root.join("[SubsPlease] Spy x Family (01-25) (1080p) [Batch]");
    touch(
        &batch.join("[SubsPlease] Spy x Family - 12v2 (1080p) [200C285E].mkv"),
        b"12",
    );
    touch(
        &batch.join("[SubsPlease] Spy x Family - 13v2 (1080p) [34A0CEA8].mkv"),
        b"13",
    );
    touch(&batch.join("NCED.mkv"), b"x");
    f.lib.scan(&anime, |_| {}).unwrap();
    let cards = f.lib.series_cards(SourceKind::Anime).unwrap();
    assert_eq!(
        (cards[0].title.as_str(), cards[0].episodes),
        ("Spy x Family", 2)
    );
    let d = f.lib.series_detail(cards[0].id).unwrap().unwrap();
    assert_eq!(d.seasons.len(), 1);
    assert_eq!(d.seasons[0].season, None, "absolute numbering");
    assert_eq!(
        d.seasons[0]
            .episodes
            .iter()
            .map(|e| e.episode)
            .collect::<Vec<_>>(),
        [Some(12), Some(13)]
    );

    let ep13 = Item::Episode(d.seasons[0].episodes[1].id);
    f.lib.save_item_progress(ep13, 300.0, Some(1400.0)).unwrap();
    assert_eq!(f.lib.item_playstate(ep13).unwrap().position_s, 300.0);
    assert_eq!(f.lib.item_files(ep13).unwrap().len(), 1);
    assert_eq!(f.lib.item_title(ep13).unwrap(), "Spy x Family · 13");
    assert!(
        f.lib.series_cards(SourceKind::Anime).unwrap()[0]
            .last_played
            .is_some()
    );

    let id = d.seasons[0].episodes[1].id;
    f.lib
        .apply_local_episode(id, Some("Owner title"), None, None)
        .unwrap();
    f.lib
        .apply_episode_metadata_by_id(&[(
            id,
            EpisodeMetadata {
                title: Some("Provider title".into()),
                overview: Some("Provider plot".into()),
                still_url: Some("/old-still.jpg".into()),
                ..Default::default()
            },
        )])
        .unwrap();
    f.lib.replace_anime_episode_metadata(&[], &[id]).unwrap();
    let updated = f.lib.series_detail(cards[0].id).unwrap().unwrap();
    let episode = &updated.seasons[0].episodes[1];
    assert_eq!(episode.title.as_deref(), Some("Owner title"));
    assert!(episode.overview.is_none() && !episode.has_still);
}

#[test]
fn better_name_rules_re_place_unchanged_files_and_keep_probes() {
    let f = fixture("rules");
    touch(&f.movies_dir().join("Ran (1985).mkv"), b"r");
    f.scan();
    let (file_id, _) = f.lib.unprobed(1).unwrap()[0].clone();
    f.lib
        .set_probe(
            file_id,
            &Probe {
                duration_s: Some(9600.0),
                ..Default::default()
            },
        )
        .unwrap();
    // Pretend the source was placed with older rules.
    f.lib
        .db
        .lock()
        .execute("UPDATE source SET name_rules = 0", [])
        .unwrap();
    let stats = f.scan();
    assert_eq!(
        (stats.new, stats.changed),
        (0, 0),
        "nothing new, nothing changed on disk"
    );
    assert!(f.lib.unprobed(10).unwrap().is_empty(), "the probe is kept");
    assert_eq!(f.lib.movies().unwrap()[0].duration_s, Some(9600.0));
}

#[test]
fn series_metadata_respects_locks_and_fills_episodes() {
    let (f, tv) = series_fixture("series-meta", SourceKind::Shows);
    let root = PathBuf::from(&tv.path);
    touch(&root.join("Severance/Season 1/Severance.S01E01.mkv"), b"1");
    touch(&root.join("Severance/Season 1/Severance.S01E02.mkv"), b"2");
    touch(
        &root.join("The Daily Show/The.Daily.Show.2024.03.05.mkv"),
        b"d",
    );
    f.lib.scan(&tv, |_| {}).unwrap();
    let cards = f.lib.series_cards(SourceKind::Shows).unwrap();
    let id = |t: &str| cards.iter().find(|c| c.title == t).unwrap().id;
    let sev = id("Severance");

    let q = f.lib.series_query(sev).unwrap();
    assert_eq!(
        (q.seasons.clone(), q.absolute, q.episodes),
        (vec![1], false, 2)
    );
    let jobs = f.lib.next_series_jobs("tmdb", 10).unwrap();
    assert_eq!(jobs.len(), 2, "both shows queued for TMDB");

    f.lib
        .apply_series_metadata(
            sev,
            &SeriesMetadata {
                title: Some("Severance (owner)".into()),
                ..Default::default()
            },
            Origin::Local,
        )
        .unwrap();
    f.lib
        .apply_series_metadata(
            sev,
            &SeriesMetadata {
                tmdb_id: Some(95396),
                title: Some("Severance".into()),
                overview: Some("Mark leads a team.".into()),
                genres: Some(vec!["Drama".into()]),
                score: Some(8.4),
                next_episode: Some(3),
                next_airing_at: Some(1_900_000_000),
                ..Default::default()
            },
            Origin::Provider,
        )
        .unwrap();
    let described = f
        .lib
        .apply_episode_metadata(
            sev,
            &[
                EpisodeMetadata {
                    season: 1,
                    episode: 1,
                    title: Some("Good News About Hell".into()),
                    still_url: Some("/still1.jpg".into()),
                    runtime_min: Some(57),
                    ..Default::default()
                },
                EpisodeMetadata {
                    season: 1,
                    episode: 9,
                    title: Some("Not on disk".into()),
                    ..Default::default()
                },
            ],
        )
        .unwrap();
    assert_eq!(described, 1);

    let d = f.lib.series_detail(sev).unwrap().unwrap();
    assert_eq!(
        d.card.title, "Severance (owner)",
        "the owner's title is locked"
    );
    assert_eq!(d.card.match_state, "matched");
    assert_eq!(
        (d.tmdb_id, d.score, d.next_episode),
        (Some(95396), Some(8.4), Some(3))
    );
    assert_eq!(d.genres, ["Drama"]);
    let e1 = &d.seasons[0].episodes[0];
    assert_eq!(
        (e1.title.as_deref(), e1.has_still, e1.runtime_min),
        (Some("Good News About Hell"), true, Some(57))
    );
    assert!(!d.seasons[0].episodes[1].has_still);
    assert_eq!(
        f.lib.episode_still(e1.id).unwrap(),
        (None, Some("/still1.jpg".into()))
    );

    // Date-named episodes are found by air date and gain their numbers.
    let daily = id("The Daily Show");
    f.lib
        .apply_episode_metadata(
            daily,
            &[EpisodeMetadata {
                season: 29,
                episode: 27,
                air_date: Some("2024-03-05".into()),
                title: Some("Guest".into()),
                ..Default::default()
            }],
        )
        .unwrap();
    let e = &f.lib.series_detail(daily).unwrap().unwrap().seasons[0].episodes[0];
    assert_eq!(
        (e.season, e.episode, e.title.as_deref()),
        (Some(29), Some(27), Some("Guest"))
    );

    // Job lifecycle mirrors the film queue's.
    f.lib.series_job_retry(jobs[0].id, "429", 3600).unwrap();
    f.lib.series_job_done(jobs[1].id).unwrap();
    assert!(f.lib.next_series_jobs("tmdb", 10).unwrap().is_empty());
    assert_eq!(f.lib.pending_series_jobs("tmdb").unwrap(), 1);
    f.lib.enqueue_series(jobs[1].movie_id, "tmdb").unwrap();
    assert_eq!(f.lib.next_series_jobs("tmdb", 10).unwrap().len(), 1);
}

#[test]
fn folders_of_one_show_merge_and_stay_merged() {
    let (f, anime) = series_fixture("series-merge", SourceKind::Anime);
    let root = PathBuf::from(&anime.path);
    touch(&root.join("[KH] Erased (BD 1080p)/Erased - 01.mkv"), b"a1");
    touch(&root.join("[KH] Erased (BD 1080p)/Erased - 02.mkv"), b"a2");
    touch(
        &root.join("Boku dake ga Inai Machi/Boku dake ga Inai Machi - 02.mkv"),
        b"b2",
    );
    touch(
        &root.join("Boku dake ga Inai Machi/Boku dake ga Inai Machi - 03.mkv"),
        b"b3",
    );
    f.lib.scan(&anime, |_| {}).unwrap();
    let cards = f.lib.series_cards(SourceKind::Anime).unwrap();
    assert_eq!(cards.len(), 2);
    let id = |t: &str| cards.iter().find(|c| c.title == t).unwrap().id;
    let (erased, boku) = (id("Erased"), id("Boku dake ga Inai Machi"));

    // Ep 2 of the second folder was watched.
    let boku2 = f.lib.series_detail(boku).unwrap().unwrap().seasons[0].episodes[0].id;
    f.lib.set_item_watched(Item::Episode(boku2), true).unwrap();

    let meta = SeriesMetadata {
        anilist_id: Some(21234),
        title: Some("ERASED".into()),
        ..Default::default()
    };
    assert_eq!(
        f.lib
            .apply_series_metadata(erased, &meta, Origin::Provider)
            .unwrap(),
        erased
    );
    assert_eq!(
        f.lib
            .apply_series_metadata(boku, &meta, Origin::Provider)
            .unwrap(),
        erased,
        "merged into the first"
    );

    let check = |f: &Fixture| {
        let cards = f.lib.series_cards(SourceKind::Anime).unwrap();
        assert_eq!(cards.len(), 1);
        let d = f.lib.series_detail(cards[0].id).unwrap().unwrap();
        let eps = &d.seasons[0].episodes;
        assert_eq!(
            eps.iter().map(|e| e.episode).collect::<Vec<_>>(),
            [Some(1), Some(2), Some(3)]
        );
        assert!(eps[1].watched, "play state follows the merge");
        assert_eq!(
            f.lib.item_files(Item::Episode(eps[1].id)).unwrap().len(),
            2,
            "both copies are versions"
        );
    };
    check(&f);
    f.lib.scan(&anime, |_| {}).unwrap();
    check(&f);
}

#[test]
fn a_manual_series_match_is_locked_and_refetched() {
    let (f, anime) = series_fixture("series-manual", SourceKind::Anime);
    let root = PathBuf::from(&anime.path);
    touch(&root.join("Little Witch Academia S01/LWA - 01.mkv"), b"1");
    f.lib.scan(&anime, |_| {}).unwrap();
    let id = f.lib.series_cards(SourceKind::Anime).unwrap()[0].id;
    let job = f.lib.next_series_jobs("anilist", 1).unwrap()[0];
    f.lib.series_job_done(job.id).unwrap();
    // A wrong automatic match, with its poster.
    let wrong = SeriesMetadata {
        anilist_id: Some(14227),
        format: Some("MOVIE".into()),
        ..Default::default()
    };
    f.lib
        .apply_series_metadata(id, &wrong, Origin::Provider)
        .unwrap();
    let poster = f.root.join("wrong.jpg");
    touch(&poster, b"jpg");
    f.lib
        .set_series_provider_art(id, ArtKind::Poster, &poster)
        .unwrap();

    assert_eq!(f.lib.set_series_manual_match(id, 21858).unwrap(), id);
    let q = f.lib.series_query(id).unwrap();
    assert_eq!(
        (q.anilist_id, q.match_state.as_str()),
        (Some(21858), "manual")
    );
    assert!(
        f.lib.missing_series_art(id).unwrap().poster,
        "the wrong poster is dropped"
    );
    assert_eq!(
        f.lib.next_series_jobs("anilist", 5).unwrap().len(),
        1,
        "queued to fetch details"
    );
    // A provider can't move it back.
    f.lib
        .apply_series_metadata(id, &wrong, Origin::Provider)
        .unwrap();
    assert_eq!(f.lib.series_query(id).unwrap().anilist_id, Some(21858));
}

#[test]
fn a_provider_cannot_merge_away_a_locked_match() {
    let (f, anime) = series_fixture("series-locked-merge", SourceKind::Anime);
    let root = PathBuf::from(&anime.path);
    touch(&root.join("Show A/A - 01.mkv"), b"a");
    touch(&root.join("Show B/B - 01.mkv"), b"b");
    f.lib.scan(&anime, |_| {}).unwrap();
    let cards = f.lib.series_cards(SourceKind::Anime).unwrap();
    let (a, b) = (cards[0].id, cards[1].id);
    f.lib.set_series_manual_match(a, 1).unwrap();
    f.lib
        .apply_series_metadata(
            b,
            &SeriesMetadata {
                anilist_id: Some(2),
                ..Default::default()
            },
            Origin::Provider,
        )
        .unwrap();
    // A provider answer for A naming B's entry changes nothing.
    let other = SeriesMetadata {
        anilist_id: Some(2),
        ..Default::default()
    };
    assert_eq!(
        f.lib
            .apply_series_metadata(a, &other, Origin::Provider)
            .unwrap(),
        a
    );
    assert_eq!(f.lib.series_cards(SourceKind::Anime).unwrap().len(), 2);
}

#[test]
fn folded_episodes_stay_folded_and_the_anime_map_round_trips() {
    let (f, anime) = series_fixture("fold", SourceKind::Anime);
    let root = PathBuf::from(&anime.path);
    touch(&root.join("Erased/Season 1/Erased S01E05.mkv"), b"s");
    touch(&root.join("Erased/Erased - 05.mkv"), b"a");
    f.lib.scan(&anime, |_| {}).unwrap();
    let id = f.lib.series_cards(SourceKind::Anime).unwrap()[0].id;
    let eps = f.lib.series_episodes(id).unwrap();
    assert_eq!(eps.len(), 2);
    let abs = eps.iter().find(|e| e.1.is_none()).unwrap().0;
    let s1 = eps.iter().find(|e| e.1 == Some(1)).unwrap().0;
    f.lib
        .save_item_progress(Item::Episode(abs), 600.0, Some(1400.0))
        .unwrap();

    f.lib.fold_episode(abs, s1).unwrap();
    let check = |f: &Fixture| {
        let eps = f.lib.series_episodes(id).unwrap();
        assert_eq!(eps, [(s1, Some(1), Some(5))]);
        assert_eq!(
            f.lib.item_files(Item::Episode(s1)).unwrap().len(),
            2,
            "both files are versions"
        );
        assert_eq!(
            f.lib.item_playstate(Item::Episode(s1)).unwrap().position_s,
            600.0
        );
    };
    check(&f);
    f.lib.scan(&anime, |_| {}).unwrap();
    check(&f);
    assert!(f.lib.fold_episode(s1, s1).is_err());

    assert_eq!(f.lib.anime_map_fetched_at().unwrap(), None);
    f.lib
        .replace_anime_map(&[
            (140960, Some(120089), None, Some(1), None),
            (199, None, Some(129), None, None),
        ])
        .unwrap();
    assert_eq!(
        f.lib.anime_map(140960).unwrap(),
        Some((140960, Some(120089), None, Some(1), None))
    );
    assert_eq!(f.lib.anime_map(1).unwrap(), None);
    assert!(f.lib.anime_map_fetched_at().unwrap().is_some());
    f.lib
        .replace_anime_map(&[(1, Some(2), None, None, None)])
        .unwrap();
    assert_eq!(
        f.lib.anime_map(140960).unwrap(),
        None,
        "a new list replaces the old"
    );
}

/// A share as mpimc sees it: paths are URLs, nothing is on the local disk.
#[derive(Default)]
struct MemVfs {
    files: std::sync::Mutex<std::collections::BTreeMap<PathBuf, Vec<u8>>>,
}

impl MemVfs {
    fn put(&self, path: &str, bytes: &[u8]) {
        self.files
            .lock()
            .unwrap()
            .insert(PathBuf::from(path), bytes.to_vec());
    }
    fn entry(path: &Path, bytes: &[u8]) -> VfsEntry {
        VfsEntry {
            path: path.to_path_buf(),
            size: bytes.len() as u64,
            mtime: 1,
        }
    }
}

impl vfs::Vfs for MemVfs {
    fn walk(&self, root: &Path, progress: &mut dyn FnMut(u32)) -> Result<Vec<VfsEntry>> {
        let files = self.files.lock().unwrap();
        let out: Vec<_> = files
            .iter()
            .filter(|(p, _)| p.starts_with(root) && *p != root)
            .map(|(p, b)| Self::entry(p, b))
            .collect();
        anyhow::ensure!(!out.is_empty(), "no such share: {}", root.display());
        progress(out.len() as u32);
        Ok(out)
    }
    fn stat(&self, path: &Path) -> Result<VfsEntry> {
        let files = self.files.lock().unwrap();
        let bytes = files.get(path).context("not found")?;
        Ok(Self::entry(path, bytes))
    }
    fn read(&self, path: &Path) -> Result<Vec<u8>> {
        self.files
            .lock()
            .unwrap()
            .get(path)
            .cloned()
            .context("not found")
    }
}

#[test]
fn scans_through_a_remote_vfs() {
    let dir = std::env::temp_dir().join(format!("rpimc-lib-vfs-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let share = Arc::new(MemVfs::default());
    let mut png = Vec::new();
    image::RgbImage::new(500, 750)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let root = "nfs://freya/mnt/raid6/movies";
    share.put(&format!("{root}/Arrival (2016)/Arrival (2016).mkv"), b"a");
    share.put(&format!("{root}/Arrival (2016)/poster.png"), &png);
    share.put(&format!("{root}/Arrival (2016)/Arrival-trailer.mkv"), b"t");
    share.put(&format!("{root}/The.Matrix.1999.1080p.BluRay.mkv"), b"b");
    share.put(&format!("{root}/Empty (2001).mkv"), b"");

    let lib = Library::open_in_memory(dir.join("art"))
        .unwrap()
        .with_vfs(share.clone());
    let source = lib
        .sync_sources(&[SourceConfig {
            name: "freya".into(),
            path: root.into(),
            kind: SourceKind::Movies,
        }])
        .unwrap()
        .remove(0);
    let stats = lib.scan(&source, |_| {}).unwrap();
    assert_eq!((stats.files, stats.new, stats.titles), (2, 2, 2));
    let movies = lib.movies().unwrap();
    let arrival = movies.iter().find(|m| m.title == "Arrival").unwrap();
    assert!(arrival.has_poster);
    let files = lib.movie_files(arrival.id).unwrap();
    assert!(
        files[0].path.starts_with("nfs://freya/"),
        "{}",
        files[0].path
    );

    // The poster is read through the Vfs and scaled into the local cache.
    let card = lib.card_poster(arrival.id).unwrap().unwrap();
    let img = image::open(&card).unwrap();
    assert_eq!((img.width(), img.height()), (art::CARD_W, art::CARD_H));

    // A share that answers nothing fails the scan; the films stay.
    let gone = Library::open_in_memory(dir.join("art2"))
        .unwrap()
        .with_vfs(Arc::new(MemVfs::default()));
    let s = gone
        .sync_sources(&[SourceConfig {
            name: "freya".into(),
            path: root.into(),
            kind: SourceKind::Movies,
        }])
        .unwrap()
        .remove(0);
    assert!(gone.scan(&s, |_| {}).is_err());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn loose_files_keep_their_place_through_any_share() {
    let lib = Library::open_in_memory(std::env::temp_dir()).unwrap();
    let (raid, tv) = (
        PathBuf::from("/m/raid6/x/a.mkv"),
        PathBuf::from("/m/x/a.mkv"),
    );
    let names = [tv.clone(), raid.clone()];
    let (item, file) = lib.open_item_at(&raid, &names).unwrap();
    assert_eq!(file, None);
    assert_eq!(lib.item_title(item).unwrap(), "a");
    lib.save_item_progress(item, 300.0, Some(1400.0)).unwrap();
    // Opened through the other share: same place, played from there.
    assert_eq!(lib.open_item_at(&tv, &names).unwrap().0, item);
    assert_eq!(lib.item_files(item).unwrap()[0].path, "/m/x/a.mkv");
    assert_eq!(lib.item_playstate(item).unwrap().position_s, 300.0);
}

#[test]
fn multi_episode_file_links_and_watches_the_range_once() {
    let (f, tv) = series_fixture("ranges", SourceKind::Shows);
    let root = Path::new(&tv.path);
    touch(&root.join("A Show/Season 1/A Show S01E01E02.mkv"), b"range");
    touch(&root.join("A Show/Season 1/A Show S01E03.mkv"), b"next");
    f.lib.scan(&tv, |_| {}).unwrap();
    let series = f
        .lib
        .series_cards(SourceKind::Shows)
        .unwrap()
        .pop()
        .unwrap();
    let detail = f.lib.series_detail(series.id).unwrap().unwrap();
    let episodes = &detail.seasons[0].episodes;
    assert_eq!(
        episodes.iter().map(|e| e.episode).collect::<Vec<_>>(),
        [Some(1), Some(2), Some(3)]
    );
    let first = f.lib.item_files(Item::Episode(episodes[0].id)).unwrap()[0].id;
    assert_eq!(
        f.lib.item_files(Item::Episode(episodes[1].id)).unwrap()[0].id,
        first
    );
    assert_eq!(
        f.lib.episode_after(episodes[0].id, first).unwrap(),
        Some(episodes[2].id)
    );
    f.lib.set_episode_file_watched(first).unwrap();
    let detail = f.lib.series_detail(series.id).unwrap().unwrap();
    assert_eq!(
        detail.seasons[0]
            .episodes
            .iter()
            .map(|e| e.watched)
            .collect::<Vec<_>>(),
        [true, true, false]
    );
}

#[test]
fn distinct_series_json_ids_split_same_title_and_survive_a_rename() {
    let (f, tv) = series_fixture("stable-ids", SourceKind::Shows);
    let root = Path::new(&tv.path);
    let a = root.join("A Show (2010)");
    let b = root.join("A Show (2020)");
    touch(&a.join("A Show S01E01.mkv"), b"a");
    touch(&b.join("A Show S01E01.mkv"), b"b");
    touch(&a.join("series.json"), br#"{"id":"owner:a"}"#);
    touch(&b.join("series.json"), br#"{"id":"owner:b"}"#);
    f.lib.scan(&tv, |_| {}).unwrap();
    let cards = f.lib.series_cards(SourceKind::Shows).unwrap();
    assert_eq!(cards.len(), 2);
    let original_id = cards
        .iter()
        .find(|card| card.year == Some(2010))
        .unwrap()
        .id;
    std::fs::rename(&a, root.join("New Folder Name")).unwrap();
    f.lib.scan(&tv, |_| {}).unwrap();
    let renamed = f.lib.series_detail(original_id).unwrap().unwrap();
    assert!(
        f.lib
            .item_files(Item::Episode(renamed.seasons[0].episodes[0].id))
            .unwrap()[0]
            .path
            .contains("New Folder Name")
    );
}

#[test]
fn invalidated_share_snapshot_rolls_back_matches_and_progress() {
    use std::cell::Cell;

    let f = fixture("share-snapshot");
    let movie = f.movies_dir().join("Heat (1995).mkv");
    touch(&movie, b"heat");
    f.scan();
    let id = f.lib.movies().unwrap()[0].id;
    f.lib
        .apply_metadata(id, &heat_meta(), Origin::Local)
        .unwrap();
    f.lib.set_manual_match(id, 10456).unwrap();
    f.lib.save_progress(id, 420.0, Some(10_000.0)).unwrap();

    let mount = f.movies_dir();
    f.lib.remember_network_mount(f.source.id, &mount).unwrap();
    let source = f.lib.sources().unwrap().remove(0);
    assert_eq!(source.network_mount.as_deref(), Some(mount.as_path()));

    fs::remove_file(&movie).unwrap();
    let snapshot = f.lib.prepare_scan(&source, |_| {}, true, || true).unwrap();
    let calls = Cell::new(0);
    assert!(
        f.lib
            .commit_scan(snapshot, || {
                calls.set(calls.get() + 1);
                calls.get() == 1
            })
            .is_err()
    );
    assert_eq!(calls.get(), 2, "invalidate at the end of the transaction");
    let card = &f.lib.movies().unwrap()[0];
    assert_eq!((card.id, card.match_state.as_str()), (id, "manual"));
    assert_eq!(f.lib.playstate(id).unwrap().position_s, 420.0);
    assert_eq!(f.lib.movie_files(id).unwrap().len(), 1);

    touch(&movie, b"heat");
    let snapshot = f.lib.prepare_scan(&source, |_| {}, true, || true).unwrap();
    let stats = f.lib.commit_scan(snapshot, || true).unwrap();
    assert_eq!(
        (stats.new, stats.missing, f.lib.movies().unwrap().len()),
        (0, 0, 1)
    );
    assert_eq!(f.lib.playstate(id).unwrap().position_s, 420.0);
}

#[test]
fn games_are_sorted_by_console_and_keep_when_they_were_played() {
    let (f, games) = series_fixture("games", SourceKind::Games);
    let root = PathBuf::from(&games.path);
    let put = |path: &str, bytes: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    };
    put("snes/Quest, The (USA).sfc", "x");
    put("snes/Quest, The (USA).zip", "x"); // the same game packed
    put("psx/Saga (Disc 1).cue", "x");
    put("psx/Saga (Disc 1).bin", "x");
    put("psx/Saga (Disc 2).cue", "x");
    put("psx/Saga.m3u", "Saga (Disc 1).cue\r\nSaga (Disc 2).cue\r\n");
    put("notes.txt", "x");
    let stats = f.lib.scan(&games, |_| {}).unwrap();
    assert_eq!((stats.files, stats.new), (2, 2));
    let cards = f.lib.games().unwrap();
    let shown: Vec<_> = cards
        .iter()
        .map(|g| (g.title.as_str(), g.console.as_str(), g.detail.as_deref()))
        .collect();
    assert_eq!(
        shown,
        [("The Quest", "snes", Some("USA")), ("Saga", "psx", None)]
    );

    let id = cards[0].id;
    f.lib.set_game_played(id).unwrap();
    fs::rename(root.join("snes"), root.join("away")).unwrap();
    fs::remove_file(root.join("away/Quest, The (USA).sfc")).unwrap();
    f.lib.scan(&games, |_| {}).unwrap();
    assert!(f.lib.games().unwrap().iter().all(|g| g.id != id));
    // Back again: the same game, with its history.
    fs::rename(root.join("away"), root.join("snes")).unwrap();
    put("snes/Quest, The (USA).sfc", "x");
    f.lib.scan(&games, |_| {}).unwrap();
    let back = f.lib.games().unwrap();
    assert!(back.iter().any(|g| g.id == id && g.last_played.is_some()));
}
