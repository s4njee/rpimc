//! Exercise the real service, HTTP listener and display supervisor without DRM.
use std::fs;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;
use tokio::time::{sleep, timeout};

fn service(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rpimc"));
    cmd.current_dir(root)
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root)
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("RUST_LOG", "info")
        .kill_on_drop(true);
    cmd
}

#[tokio::test]
async fn invalid_settings_identify_the_file_and_recovery_without_echoing_values() {
    for (file, text) in [
        ("config.toml", "[server]\nlisten = 'private-marker'"),
        ("secrets.toml", "# keys\ntmdb = 'private-marker"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rpimc").join(file);
        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        let output = timeout(Duration::from_secs(5), service(dir.path()).output())
            .await
            .unwrap()
            .unwrap();
        assert!(!output.status.success());
        let journal = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!journal.contains("private-marker"));
        assert!(journal.contains(path.to_str().unwrap()), "{journal}");
        assert!(journal.contains("line 2"), "{journal}");
        assert!(
            journal.contains("systemctl restart rpimc.service"),
            "{journal}"
        );
    }
}

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn delayed_ui_and_browser_exit_recover_without_a_lan() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // Pass cage's command through. The first browser exits unexpectedly.
    script(&root.join("cage"), "shift 3; exec \"$@\"");
    script(&root.join("wlr-randr"), "exit 0");
    script(
        &root.join("chromium"),
        r#"
        for url do :; done
        echo "$url" >> launches
        if [ ! -e crashed ]; then touch crashed; exit 1; fi
        exec sleep 30
    "#,
    );
    fs::create_dir(root.join("web")).unwrap();
    fs::write(
        root.join("config.toml"),
        r#"
        [server]
        listen = "192.0.2.1:0"
        web_dir = "web"
        [display]
        mode = "cage"
        [display.cage]
        cage = "./cage"
        chromium = "./chromium"
    "#,
    )
    .unwrap();
    let log = root.join("journal");
    let mut child = service(root)
        .args(["--config", "config.toml", "--ui-query", "?first=1&second=2"])
        .env("PATH", format!("{}:/usr/bin:/bin", root.display()))
        .stdout(fs::File::create(&log).unwrap())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let launches = root.join("launches");
    timeout(Duration::from_secs(10), async {
        while !fs::read_to_string(&log).unwrap().contains("serving") {
            sleep(Duration::from_millis(25)).await;
        }
        sleep(Duration::from_millis(350)).await;
        assert!(
            !launches.exists(),
            "browser launched before the UI was served"
        );
        fs::write(root.join("web/index.html"), "<title>rpimc</title>").unwrap();
        let urls = loop {
            let text = fs::read_to_string(&launches).unwrap_or_default();
            if text.lines().count() >= 2 {
                break text;
            }
            sleep(Duration::from_millis(25)).await;
        };
        let mut lines = urls.lines();
        let url = lines.next().unwrap();
        assert_eq!(lines.next(), Some(url));
        assert!(url.starts_with("http://127.0.0.1:"));
        assert!(url.ends_with("/?first=1&second=2"));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let page = client.get(url).send().await.unwrap();
        assert_eq!(page.text().await.unwrap(), "<title>rpimc</title>");
        let endpoint = reqwest::Url::parse(url)
            .unwrap()
            .join("/api/ui/ready")
            .unwrap();
        let response = client
            .post(endpoint)
            .header("content-type", "application/json")
            .body(r#"{"load_ms":40}"#)
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success());
        while !fs::read_to_string(&log).unwrap().contains("kiosk UI ready") {
            sleep(Duration::from_millis(25)).await;
        }
        assert!(
            Command::new("kill")
                .args(["-TERM", &child.id().unwrap().to_string()])
                .status()
                .await
                .unwrap()
                .success()
        );
        assert!(child.wait().await.unwrap().success());
    })
    .await
    .expect("kiosk startup or shutdown timed out");
}

#[tokio::test]
async fn tv_restart_validates_then_reloads_saved_settings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let reserved = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reserved.local_addr().unwrap();
    fs::write(
        root.join("config.toml"),
        format!("[server]\nlisten = \"{address}\"\n"),
    )
    .unwrap();
    drop(reserved);
    let mut child = service(root)
        .args(["--config", "config.toml"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let settings_url = format!("http://{address}/api/settings");
    let restart_url = format!("{settings_url}/restart");
    let settings = || async {
        client
            .get(&settings_url)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?
            .json::<serde_json::Value>()
            .await
            .ok()
    };
    timeout(Duration::from_secs(15), async {
        let initial = loop {
            if let Some(view) = settings().await {
                break view;
            }
            sleep(Duration::from_millis(25)).await;
        };
        assert_eq!(initial["restart_required"], false);
        let mut preferences = initial["preferences"].clone();
        preferences["audio_languages"] = serde_json::json!(["jpn", "eng"]);
        preferences["hdr_enabled"] = false.into();
        assert_eq!(
            client
                .post(&settings_url)
                .json(&preferences)
                .send()
                .await
                .unwrap()
                .status(),
            204
        );
        assert_eq!(settings().await.unwrap()["restart_required"], true);

        assert_eq!(
            client
                .post(&restart_url)
                .header("Origin", "http://elsewhere.invalid")
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
        let secrets_dir = root.join("rpimc");
        fs::create_dir(&secrets_dir).unwrap();
        let secrets = secrets_dir.join("secrets.toml");
        fs::write(&secrets, "tmdb = 'private-test-marker").unwrap();
        let invalid = client.post(&restart_url).send().await.unwrap();
        assert_eq!(invalid.status(), 409);
        let failure = invalid.text().await.unwrap();
        assert!(failure.contains("secrets.toml"));
        assert!(!failure.contains("private-test-marker"));
        fs::remove_file(secrets).unwrap();

        let pid = child.id().unwrap();
        assert_eq!(
            client.post(&restart_url).send().await.unwrap().status(),
            202
        );
        loop {
            if let Some(view) = settings().await
                && view["restart_required"] == false
            {
                assert_eq!(view["preferences"], preferences);
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(child.id(), Some(pid));
        assert!(
            Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .status()
                .await
                .unwrap()
                .success()
        );
        assert!(child.wait().await.unwrap().success());
    })
    .await
    .expect("settings restart test timed out");
}
