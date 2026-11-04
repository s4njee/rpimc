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
