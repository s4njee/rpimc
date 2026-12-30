use std::path::PathBuf;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use rpimc_display::{CageConfig, DisplayMode, Supervisor};
use rpimc_library::{SourceConfig, SourceKind};
use rpimc_player::PlayerConfig;
use rpimc_shares::{Protocol, Share};
use tokio::sync::{broadcast, mpsc};
use tower::ServiceExt;

use super::*;

struct TestApp {
    state: Arc<AppState>,
    router: Router,
    dir: PathBuf,
}

impl Drop for TestApp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn app(name: &str) -> TestApp {
    let dir = std::env::temp_dir().join(format!("rpimc-server-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("web")).unwrap();
    std::fs::write(
        dir.join("web/index.html"),
        "<!doctype html><title>rpimc</title>",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("movies/Heat (1995)")).unwrap();
    std::fs::write(dir.join("movies/Heat (1995)/Heat (1995).mkv"), b"h").unwrap();
    std::fs::create_dir_all(dir.join("tv/Frieren")).unwrap();
    std::fs::write(dir.join("tv/Frieren/Frieren.S01E01.mkv"), b"1").unwrap();
    std::fs::write(dir.join("tv/Frieren/Frieren.S01E02.mkv"), b"2").unwrap();

    // freya's /mnt/raid6, and its movies folder exported on its own too.
    let raid = dir.join("net/freya-local/raid6");
    std::fs::create_dir_all(raid.join("movies")).unwrap();
    std::fs::create_dir_all(raid.join("lost+found")).unwrap();
    std::fs::write(raid.join("movies/Paprika (2006).mkv"), b"a").unwrap();
    std::fs::write(raid.join("Clip 10.mkv"), b"c").unwrap();
    std::fs::write(raid.join("Clip 2.mkv"), b"c").unwrap();
    std::fs::write(raid.join("empty.mkv"), b"").unwrap();
    std::fs::write(raid.join("notes.txt"), b"n").unwrap();
    std::fs::create_dir_all(dir.join("net/freya-local/movies")).unwrap();
    std::fs::write(dir.join("net/freya-local/movies/Paprika (2006).mkv"), b"a").unwrap();

    let library = Arc::new(Library::open_in_memory(dir.join("art")).unwrap());
    let sources = library
        .sync_sources(&[
            SourceConfig {
                name: "Films".into(),
                path: dir.join("movies"),
                kind: SourceKind::Movies,
            },
            SourceConfig {
                name: "TV".into(),
                path: dir.join("tv"),
                kind: SourceKind::Shows,
            },
            SourceConfig {
                name: "movies on freya".into(),
                path: dir.join("net/freya-local/movies"),
                kind: SourceKind::Movies,
            },
        ])
        .unwrap();
    for source in &sources {
        library.scan(source, |_| {}).unwrap();
    }
    let (display, pending) = Supervisor::prepare(DisplayMode::None, CageConfig::default());
    let player = Player::new(PlayerConfig::default(), display, false, library.clone());
    let services = Services {
        library,
        player,
        events: broadcast::channel(16).0,
        rescan: mpsc::channel(1).0,
        tmdb: None,
        anilist: Arc::new(AniList::new(Arc::new(rpimc_scrape::Replay::new(
            dir.join("fixtures"),
        )))),
        anime_titles: Default::default(),
        http: Arc::new(rpimc_scrape::Replay::new(dir.join("fixtures"))),
        scrape_wake: Default::default(),
        network: Some(Arc::new(Network::unmounted(
            dir.join("net"),
            &[
                Share::new("freya.local", Protocol::Nfs, "/mnt/raid6"),
                Share::new("freya.local", Protocol::Nfs, "/mnt/raid6/movies"),
            ],
        ))),
        recent_errors: Default::default(),
        settings: None,
        streetlight: StreetlightConfig {
            client: dir.join("streetlight-client"),
            args: vec!["freya.local".into()],
        },
    };
    let state = AppState::new("test-host".into(), "none".into(), services);
    pending.start(String::new(), state.ui_ready());
    let router = router(state.clone(), &dir.join("web"), true);
    TestApp { state, router, dir }
}

async fn get_json(app: &TestApp, path: &str) -> (StatusCode, serde_json::Value) {
    let res = app
        .router
        .clone()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let body = to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap_or_default())
}

fn post_json(path: &str, body: &str) -> Request<Body> {
    Request::post(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_owned()))
        .unwrap()
}

#[tokio::test]
async fn health_reports_host_and_mode() {
    let app = app("health");
    let (status, body) = get_json(&app, "/api/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["host"], "test-host");
    assert_eq!(body["display_mode"], "none");
}

#[tokio::test]
async fn other_devices_reach_only_the_phone_page() {
    let app = app("lan");
    std::fs::write(app.dir.join("web/phone.html"), "phone").unwrap();
    std::fs::write(app.dir.join("web/phone.js"), "phone").unwrap();
    let closed = router(app.state.clone(), &app.dir.join("web"), false);
    let status = async |peer: &str, method: &str, path: &str, host: &str, origin: Option<&str>| {
        let peer: std::net::SocketAddr = peer.parse().unwrap();
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", host)
            .header("content-type", "application/json")
            .extension(axum::extract::ConnectInfo(peer));
        if let Some(origin) = origin {
            request = request.header("origin", origin);
        }
        closed
            .clone()
            .oneshot(request.body(Body::from("{}")).unwrap())
            .await
            .unwrap()
            .status()
    };
    const PHONE: &str = "192.168.1.50:40000";
    const TV: &str = "127.0.0.1:40000";
    let lan = "192.168.1.2:8787";
    let kiosk = "127.0.0.1:8787";
    for (method, path) in [
        ("GET", "/"),
        ("GET", "/movies/1"),
        ("GET", "/api/movies"),
        ("GET", "/api/shows"),
        ("GET", "/api/shares"),
        ("GET", "/api/events"),
        ("GET", "/api/sources"),
        ("GET", "/api/settings"),
        ("POST", "/api/movies/1/play"),
        ("POST", "/api/movies/1/watched"),
        ("POST", "/api/library/scan"),
        ("POST", "/api/player/stop"),
        ("POST", "/api/bench"),
        ("POST", "/api/ui/ready"),
        // Paths are compared as sent, so spelling one differently is no way in.
        ("GET", "/phone.html/../api/movies"),
        ("GET", "//api/movies"),
    ] {
        assert_eq!(
            status(PHONE, method, path, lan, None).await,
            StatusCode::FORBIDDEN,
            "{method} {path}"
        );
        // Claiming to be the kiosk doesn't help another device.
        assert_eq!(
            status(PHONE, method, path, kiosk, None).await,
            StatusCode::FORBIDDEN,
            "{method} {path}"
        );
    }
    for path in ["/phone.html", "/phone.js", "/api/health"] {
        assert_eq!(status(PHONE, "GET", path, lan, None).await, StatusCode::OK);
    }
    // Reaches its handler, which wants a pairing code.
    assert_ne!(
        status(PHONE, "POST", "/api/phone/keys", lan, None).await,
        StatusCode::FORBIDDEN
    );
    for path in ["/", "/api/movies", "/api/shows"] {
        assert_eq!(status(TV, "GET", path, kiosk, None).await, StatusCode::OK);
    }
    // A web page in the kiosk's browser, or a name pointed at loopback.
    assert_eq!(
        status(
            TV,
            "POST",
            "/api/player/stop",
            kiosk,
            Some("http://evil.example")
        )
        .await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status(TV, "GET", "/api/movies", "evil.example:8787", None).await,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn unknown_paths_get_the_app_shell() {
    let app = app("shell");
    let res = app
        .router
        .clone()
        .oneshot(Request::get("/movies/42").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let body = to_bytes(res.into_body(), 4096).await.unwrap();
    assert!(
        std::str::from_utf8(&body)
            .unwrap()
            .contains("<title>rpimc</title>")
    );
}

#[tokio::test]
async fn ready_reports_wake_waiters() {
    let app = app("ready");
    let mut rx = app.state.ui_ready();
    for (peer, expected) in [
        ("192.0.2.1:9000", StatusCode::FORBIDDEN),
        ("127.0.0.1:9000", StatusCode::OK),
    ] {
        let mut request = post_json("/api/ui/ready", r#"{"load_ms":450}"#);
        request
            .headers_mut()
            .insert("host", "127.0.0.1:8787".parse().unwrap());
        request
            .extensions_mut()
            .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
        let response = app.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), expected);
        assert_eq!(rx.has_changed().unwrap(), expected == StatusCode::OK);
    }
    assert!(rx.has_changed().unwrap());
    assert_eq!(rx.borrow_and_update().load_ms, Some(450));
}

#[tokio::test]
async fn movies_list_and_watched_toggle() {
    let app = app("movies");
    let (status, body) = get_json(&app, "/api/movies").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body[0]["title"], "Heat");
    assert_eq!(body[0]["watched"], false);
    let id = body[0]["id"].as_i64().unwrap();

    let res = app
        .router
        .clone()
        .oneshot(post_json(
            &format!("/api/movies/{id}/watched"),
            r#"{"watched":true}"#,
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let (_, body) = get_json(&app, "/api/movies").await;
    assert_eq!(body[0]["watched"], true);
}

#[tokio::test]
async fn a_film_without_a_poster_is_404() {
    let app = app("poster");
    let (_, body) = get_json(&app, "/api/movies").await;
    let id = body[0]["id"].as_i64().unwrap();
    let (status, _) = get_json(&app, &format!("/api/movies/{id}/poster")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn playing_an_unknown_film_is_an_error_not_a_hang() {
    let app = app("play-missing");
    let res = app
        .router
        .clone()
        .oneshot(post_json("/api/movies/999/play", "{}"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!app.state.player.busy());
}

#[tokio::test]
async fn detail_and_manual_match() {
    let app = app("detail");
    let (_, body) = get_json(&app, "/api/movies").await;
    let id = body[0]["id"].as_i64().unwrap();
    let (status, detail) = get_json(&app, &format!("/api/movies/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["card"]["title"], "Heat");
    assert_eq!(detail["files"].as_array().unwrap().len(), 1);

    let res = app
        .router
        .clone()
        .oneshot(post_json(
            &format!("/api/movies/{id}/match"),
            r#"{"tmdb_id":949}"#,
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let (_, detail) = get_json(&app, &format!("/api/movies/{id}")).await;
    assert_eq!(detail["tmdb_id"], 949);
    assert_eq!(detail["card"]["match_state"], "manual");

    let (status, _) = get_json(&app, "/api/movies/9999").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn candidates_need_a_tmdb_key() {
    let app = app("candidates");
    let (_, body) = get_json(&app, "/api/movies").await;
    let id = body[0]["id"].as_i64().unwrap();
    let (status, body) = get_json(&app, &format!("/api/movies/{id}/candidates")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body["error"].as_str().unwrap().contains("secrets.toml"));
}

#[tokio::test]
async fn shows_series_and_episode_watched() {
    let app = app("shows");
    let (status, shows) = get_json(&app, "/api/shows").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shows[0]["title"], "Frieren");
    assert_eq!(shows[0]["episodes"], 2);
    let (_, anime) = get_json(&app, "/api/anime").await;
    assert_eq!(anime.as_array().unwrap().len(), 0);

    let id = shows[0]["id"].as_i64().unwrap();
    let (_, detail) = get_json(&app, &format!("/api/series/{id}")).await;
    let first = detail["seasons"][0]["episodes"][0]["id"].as_i64().unwrap();
    assert_eq!(detail["next_up"].as_i64(), Some(first));

    let res = app
        .router
        .clone()
        .oneshot(post_json(
            &format!("/api/episodes/{first}/watched"),
            r#"{"watched":true}"#,
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let (_, detail) = get_json(&app, &format!("/api/series/{id}")).await;
    assert_eq!(detail["seasons"][0]["episodes"][0]["watched"], true);
    assert_eq!(detail["card"]["unwatched"], 1);
}

async fn post_status(app: &TestApp, path: &str, body: &str) -> StatusCode {
    let request = post_json(path, body);
    app.router.clone().oneshot(request).await.unwrap().status()
}

#[tokio::test]
async fn shares_are_listed_and_browsed() {
    let app = app("browse");
    let (status, body) = get_json(&app, "/api/files/shares").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["searching"], false);
    let raid = &body["shares"][0];
    assert_eq!(
        (&raid["id"], &raid["server"], &raid["remote"]),
        (
            &"freya-local/raid6".into(),
            &"freya".into(),
            &"/mnt/raid6".into()
        )
    );

    let (status, top) = get_json(&app, "/api/files/list?share=freya-local/raid6").await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = top["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["movies", "Clip 2.mkv", "Clip 10.mkv"]);
    assert_eq!(top["empty_videos"], 1);

    for bad in [
        "share=freya-local/raid6&path=..",
        "share=freya-local/raid6&path=/etc",
        "share=nope/raid6",
    ] {
        let (status, _) = get_json(&app, &format!("/api/files/list?{bad}")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{bad}");
    }
}

#[tokio::test]
async fn a_browsed_file_shares_the_librarys_play_state() {
    let app = app("browse-state");
    let film = r#"{"share":"freya-local/raid6","path":"movies/Paprika (2006).mkv","watched":true}"#;
    assert_eq!(
        post_status(&app, "/api/files/watched", film).await,
        StatusCode::NO_CONTENT
    );
    let (_, movies) = get_json(&app, "/api/movies").await;
    let paprika = movies.as_array().unwrap();
    let paprika = paprika.iter().find(|m| m["title"] == "Paprika").unwrap();
    assert_eq!(paprika["watched"], true, "the film's card is watched too");
    let (_, dir) = get_json(&app, "/api/files/list?share=freya-local/raid6&path=movies").await;
    assert_eq!(dir["entries"][0]["watched"], true);

    // A file no source holds keeps its own.
    let clip = r#"{"share":"freya-local/raid6","path":"Clip 2.mkv","watched":true}"#;
    assert_eq!(
        post_status(&app, "/api/files/watched", clip).await,
        StatusCode::NO_CONTENT
    );
    let (_, top) = get_json(&app, "/api/files/list?share=freya-local/raid6").await;
    assert_eq!(top["entries"][1]["watched"], true);
    assert_eq!(top["entries"][2]["watched"], false);

    let notes = r#"{"share":"freya-local/raid6","path":"notes.txt"}"#;
    assert_eq!(
        post_status(&app, "/api/files/play", notes).await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test]
async fn streetlight_opens_its_viewer_once_installed() {
    use std::os::unix::fs::PermissionsExt;

    let app = app("streetlight");
    let open = || async {
        let request = post_json("/api/streetlight/open", "{}");
        let res = app.router.clone().oneshot(request).await.unwrap();
        res.status()
    };
    let (_, body) = get_json(&app, "/api/streetlight").await;
    assert_eq!(body["installed"], false);
    assert_eq!(open().await, StatusCode::UNPROCESSABLE_ENTITY);

    let client = app.dir.join("streetlight-client");
    let script = "#!/bin/sh\necho \"$1 $GDK_BACKEND\" > \"$0.args\"\nexec sleep 60\n";
    std::fs::write(&client, script).unwrap();
    std::fs::set_permissions(&client, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (_, body) = get_json(&app, "/api/streetlight").await;
    assert_eq!(body["installed"], true);
    assert_eq!(open().await, StatusCode::NO_CONTENT);
    assert_eq!(open().await, StatusCode::CONFLICT);

    let mut status = app.state.player.subscribe();
    let args = app.dir.join("streetlight-client.args");
    let wait = std::time::Duration::from_secs(3);
    tokio::time::timeout(wait, async {
        while !std::fs::read_to_string(&args).is_ok_and(|a| a == "freya.local wayland\n") {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    app.state.player.stop().await;
    let ended = status.wait_for(|s| s.state == rpimc_player::PlayerState::Idle);
    let ended = tokio::time::timeout(wait, ended).await.unwrap().unwrap();
    assert!(ended.error.is_none());
}
