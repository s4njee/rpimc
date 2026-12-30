//! The HDR handoff against stand-ins for cage and mpv: whatever goes wrong,
//! the menus come back.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rpimc_display::{CageConfig, DisplayMode, Supervisor};
use rpimc_library::probe::VideoStream;
use rpimc_library::{Item, Library, Probe, SourceConfig, SourceKind};
use rpimc_player::{HdrConfig, Player, PlayerConfig};

struct Rig {
    dir: PathBuf,
    player: Player,
    display: Supervisor,
    film: Item,
}

fn script(path: &Path, body: &str) -> String {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, PermissionsExt::from_mode(0o755)).unwrap();
    path.display().to_string()
}

/// A film marked `hdr`, a cage that logs each start and takes 0.3 s to stop.
async fn rig(name: &str, mpv_body: &str) -> Rig {
    let dir = std::env::temp_dir().join(format!("rpimc-handoff-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("movies")).unwrap();
    std::fs::write(dir.join("movies/Heat (1995).mkv"), b"h").unwrap();

    let library = Arc::new(Library::open_in_memory(dir.join("art")).unwrap());
    let sources = library
        .sync_sources(&[SourceConfig {
            name: "Films".into(),
            path: dir.join("movies"),
            kind: SourceKind::Movies,
        }])
        .unwrap();
    library.scan(&sources[0], |_| {}).unwrap();
    let film = Item::Movie(library.movies().unwrap()[0].id);
    let probe = Probe {
        video: Some(VideoStream {
            codec: "hevc".into(),
            width: 3840,
            height: 1608,
            fps_num: 24000,
            fps_den: 1001,
            bit_depth: 10,
            hdr: Some("hdr10".into()),
        }),
        ..Default::default()
    };
    library
        .set_probe(library.item_files(film).unwrap()[0].id, &probe)
        .unwrap();

    let at = |file: &str| dir.join(file).display().to_string();
    let cage = CageConfig {
        cage: script(
            &dir.join("cage"),
            &format!(
                "echo up >> {}; trap 'sleep 0.3; exit 0' TERM; while :; do sleep 0.05; done",
                at("cage.log")
            ),
        ),
        wlr_randr: script(
            &dir.join("wlr-randr"),
            "echo 'NONE-1 \"TV\"'; echo '    3840x2160 px, 23.976000 Hz'",
        ),
        connector: "NONE-1".into(),
        ..Default::default()
    };
    let config = PlayerConfig {
        hdr: Some(HdrConfig {
            mpv: script(
                &dir.join("mpv"),
                &format!("echo \"$@\" >> {}; {mpv_body}", at("mpv.log")),
            ),
            args: vec!["--drm-mode={mode}".into()],
            connector: "NONE-1".into(),
            max_bpc: 0,
            pre: Vec::new(),
        }),
        ..Default::default()
    };
    let display = Supervisor::spawn(DisplayMode::Cage, cage, "about:blank".into());
    let player = Player::new(config, display.clone(), true, library);
    let rig = Rig {
        dir,
        player,
        display,
        film,
    };
    rig.wait_for_cage_starts(1).await;
    rig
}

impl Rig {
    fn log(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    async fn wait_for_cage_starts(&self, n: usize) {
        for _ in 0..100 {
            if self.log("cage.log").lines().count() >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!(
            "cage started {} times, not {n}",
            self.log("cage.log").lines().count()
        );
    }

    async fn end(self) {
        self.display.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[tokio::test]
async fn the_menus_return_when_the_hdr_player_fails() {
    let rig = rig("fails", "exit 1").await;
    assert!(rig.player.play(rig.film, false, None).await.is_err());
    rig.wait_for_cage_starts(2).await;
    assert!(!rig.player.busy());
    // A cropped film gets the TV's full 4K mode.
    assert!(rig.log("mpv.log").contains("--drm-mode=3840x2160@23.976"));
    rig.end().await;
}

/// Play comes from Chromium, which stops with cage: its request is dropped
/// while the display is being released.
#[tokio::test]
async fn the_menus_return_when_the_play_request_is_dropped() {
    let rig = rig("dropped", "exit 1").await;
    let play = rig.player.play(rig.film, false, None);
    let cut = tokio::time::timeout(Duration::from_millis(150), play).await;
    assert!(cut.is_err(), "cage was still stopping");
    rig.wait_for_cage_starts(2).await;
    for _ in 0..40 {
        if !rig.player.busy() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!rig.player.busy());
    rig.end().await;
}
