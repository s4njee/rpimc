//! Exercise playback ownership with real child processes and a fake mpv socket.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rpimc_display::{CageConfig, DisplayMode, Supervisor};
use rpimc_library::{Item, Library, Probe, SourceConfig, SourceKind};
use rpimc_player::{App, Player, PlayerConfig, PlayerState};
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::{sleep, timeout};

const FAKE_MPV: &str = r#"#!/usr/bin/env python3
import json, os, pathlib, signal, socket, subprocess, sys, time
root = pathlib.Path(__file__).parent
mode = (root / 'mode').read_text()
helper = subprocess.Popen(['sleep', '60'])
(root / 'helper').write_text(str(helper.pid))
if mode == 'timeout':
    time.sleep(60)
path = next(x.split('=', 1)[1] for x in sys.argv if x.startswith('--input-ipc-server='))
with socket.socket(socket.AF_UNIX) as server:
    server.bind(path)
    server.listen()
    if mode == 'record':
        (root / 'args').write_text('\n'.join(sys.argv))
    with server.accept()[0] as stream:
        stream.sendall(b'{"event":"file-loaded"}\n')
        if mode == 'crash':
            while not (root / 'crash').exists():
                time.sleep(0.02)
            os.kill(os.getpid(), signal.SIGKILL)
        for line in stream.makefile():
            if mode == 'record':
                with (root / 'commands').open('a') as out:
                    out.write(line)
            if json.loads(line).get('command') == ['quit']:
                stream.sendall(b'{"event":"end-file","reason":"quit"}\n')
                break
"#;

async fn child_is_gone(root: &Path) {
    let pid = fs::read_to_string(root.join("helper")).unwrap();
    timeout(Duration::from_secs(3), async {
        loop {
            let result = Command::new("ps")
                .args(["-o", "stat=", "-p", &pid])
                .output()
                .await
                .unwrap();
            let state = String::from_utf8_lossy(&result.stdout);
            if !result.status.success() || state.trim().is_empty() || state.trim().starts_with('Z')
            {
                return;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("mpv's child survived playback cleanup");
}

#[tokio::test]
async fn playback_failures_release_the_gate_and_keep_the_error_for_a_new_kiosk() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let films = root.join("films");
    fs::create_dir(&films).unwrap();
    let media = films.join("Example (2026).mkv");
    fs::write(&media, b"fixture").unwrap();
    let library = Arc::new(Library::open_in_memory(root.join("art")).unwrap());
    let source = library
        .sync_sources(&[SourceConfig {
            name: "Films".into(),
            path: films,
            kind: SourceKind::Movies,
        }])
        .unwrap()
        .remove(0);
    library.scan(&source, |_| {}).unwrap();
    let id = library.movies().unwrap()[0].id;
    let item = Item::Movie(id);
    let file = &library.item_files(item).unwrap()[0];
    library.set_probe(file.id, &Probe::default()).unwrap();
    let (display, pending) = Supervisor::prepare(DisplayMode::None, CageConfig::default());
    let (_ready, rx) = watch::channel(());
    pending.start(String::new(), rx);

    let mpv = root.join("mpv");
    let config = PlayerConfig {
        mpv: mpv.to_string_lossy().into_owned(),
        ..PlayerConfig::default()
    };
    let player = Player::new(config, display.clone(), false, library);
    let mut status = player.subscribe();
    fs::remove_file(&media).unwrap();
    assert!(
        format!("{:#}", player.play(item, true, None).await.unwrap_err())
            .contains("opening Example")
    );
    let latest = player.subscribe();
    assert_eq!(latest.borrow().item, Some(item));
    assert!(latest.borrow().error.is_some());
    fs::write(&media, b"fixture").unwrap();

    assert!(
        format!("{:#}", player.play(item, true, None).await.unwrap_err()).contains("starting mpv")
    );
    assert!(!player.busy());
    fs::write(&mpv, FAKE_MPV).unwrap();
    fs::set_permissions(&mpv, fs::Permissions::from_mode(0o755)).unwrap();

    fs::write(root.join("mode"), "timeout").unwrap();
    let waiting = {
        let player = player.clone();
        tokio::spawn(async move { player.play(item, true, None).await })
    };
    timeout(
        Duration::from_secs(3),
        status.wait_for(|s| s.state == PlayerState::Starting),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        player
            .play(item, true, None)
            .await
            .unwrap_err()
            .to_string()
            .contains("already playing")
    );
    // Stop while waiting for IPC. The fake process and its helper must go away.
    timeout(Duration::from_secs(3), async {
        while !root.join("helper").exists() {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    player.stop().await;
    assert!(waiting.await.unwrap().is_err());
    assert!(player.subscribe().borrow().error.is_none());
    child_is_gone(root).await;

    fs::write(root.join("mode"), "crash").unwrap();
    player.play(item, true, None).await.unwrap();
    timeout(
        Duration::from_secs(3),
        status.wait_for(|s| s.state == PlayerState::Playing),
    )
    .await
    .unwrap()
    .unwrap();
    fs::write(root.join("crash"), b"").unwrap();
    timeout(
        Duration::from_secs(3),
        status.wait_for(|s| s.state == PlayerState::Idle),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(player.subscribe().borrow().item, Some(item));
    assert!(
        player
            .subscribe()
            .borrow()
            .error
            .as_deref()
            .unwrap()
            .contains("mpv exited")
    );
    child_is_gone(root).await;

    fs::write(root.join("mode"), "normal").unwrap();
    player.play(item, true, None).await.unwrap();
    player.shutdown().await;
    assert!(!player.busy());
    assert!(player.subscribe().borrow().error.is_none());
    assert!(player.play(item, true, None).await.is_err());
    child_is_gone(root).await;
    display.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_film_in_parts_resumes_as_one_file_and_the_start_is_used_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let films = root.join("films");
    fs::create_dir(&films).unwrap();
    for part in 1..=2 {
        fs::write(films.join(format!("Example (2026) - cd{part}.mkv")), b"x").unwrap();
    }
    let library = Arc::new(Library::open_in_memory(root.join("art")).unwrap());
    let source = library
        .sync_sources(&[SourceConfig {
            name: "Films".into(),
            path: films,
            kind: SourceKind::Movies,
        }])
        .unwrap()
        .remove(0);
    library.scan(&source, |_| {}).unwrap();
    let item = Item::Movie(library.movies().unwrap()[0].id);
    let files = library.item_files(item).unwrap();
    assert_eq!(files.len(), 2);
    library.set_probe(files[0].id, &Probe::default()).unwrap();
    library
        .save_item_progress(item, 4000.0, Some(7000.0))
        .unwrap();
    let (display, pending) = Supervisor::prepare(DisplayMode::None, CageConfig::default());
    let (_ready, rx) = watch::channel(());
    pending.start(String::new(), rx);
    let mpv = root.join("mpv");
    fs::write(&mpv, FAKE_MPV).unwrap();
    fs::set_permissions(&mpv, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(root.join("mode"), "record").unwrap();
    let config = PlayerConfig {
        mpv: mpv.to_string_lossy().into_owned(),
        ..PlayerConfig::default()
    };
    let player = Player::new(config, display.clone(), false, library);

    player.play(item, false, None).await.unwrap();
    let args = fs::read_to_string(root.join("args")).unwrap();
    assert!(args.contains("\n--start=4000.0\n"), "{args}");
    assert!(args.contains("\n--merge-files=yes\n"), "{args}");
    timeout(Duration::from_secs(3), async {
        while !fs::read_to_string(root.join("commands"))
            .unwrap_or_default()
            .contains(r#"["set_property","start","none"]"#)
        {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the next file must not start at the resume point");
    player.shutdown().await;
    display.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_program_takes_the_gate_and_gives_it_back() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let library = Arc::new(Library::open_in_memory(root.join("art")).unwrap());
    let (display, pending) = Supervisor::prepare(DisplayMode::None, CageConfig::default());
    let (_ready, rx) = watch::channel(());
    pending.start(String::new(), rx);
    let player = Player::new(PlayerConfig::default(), display, false, library);
    let mut status = player.subscribe();
    let app = |script: &str| App {
        name: "Stream".into(),
        program: "sh".into(),
        args: vec!["-c".into(), script.into()],
        env: vec![("ROOT".into(), root.into())],
        mode: None,
    };

    let missing = App {
        program: root.join("absent").into(),
        ..app("")
    };
    let error = format!("{:#}", player.launch(missing).await.unwrap_err());
    assert!(error.contains("Stream: starting"), "{error}");
    assert!(!player.busy());

    // Stop reaches the program first, so it can save, and then its helpers.
    let saves = r#"trap 'echo saved > "$ROOT/saved"; exit 1' TERM
        sleep 60 & echo $! > "$ROOT/helper"; wait"#;
    player.launch(app(saves)).await.unwrap();
    assert!(player.busy());
    {
        let now = player.subscribe();
        let now = now.borrow();
        assert_eq!(now.state, PlayerState::Playing);
        assert_eq!(now.title.as_deref(), Some("Stream"));
        assert_eq!(now.item, None);
    }
    let second = player.launch(app("true")).await.unwrap_err();
    assert!(second.to_string().contains("already playing"));
    timeout(Duration::from_secs(3), async {
        while fs::read_to_string(root.join("helper")).map_or(true, |pid| pid.is_empty()) {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    player.stop().await;
    let idle = |s: &rpimc_player::PlayerStatus| s.state == PlayerState::Idle;
    timeout(Duration::from_secs(3), status.wait_for(idle))
        .await
        .unwrap()
        .unwrap();
    assert!(status.borrow().error.is_none());
    assert!(root.join("saved").exists());
    child_is_gone(root).await;

    // Its own exit is a normal end; a failure says why.
    for (script, error) in [
        ("exit 0", None),
        ("echo 'no display' >&2; exit 3", Some("Stream: no display")),
        ("exit 3", Some("Stream: it stopped unexpectedly")),
    ] {
        player.launch(app(script)).await.unwrap();
        timeout(Duration::from_secs(3), status.wait_for(idle))
            .await
            .unwrap()
            .unwrap();
        match (error, status.borrow().error.as_deref()) {
            (None, None) => {}
            (Some(want), Some(got)) => assert!(got.starts_with(want), "{got}"),
            (want, got) => panic!("wanted {want:?}, got {got:?}"),
        }
    }
}
