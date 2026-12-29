use std::path::PathBuf;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use rpimc_display::{CageConfig, DisplayMode, Supervisor};
use rpimc_library::{SourceConfig, SourceKind};
use rpimc_player::PlayerConfig;
use tokio::sync::{broadcast, mpsc};
use tower::ServiceExt;

use super::*;
use axum::extract::ConnectInfo;
use std::net::SocketAddr;

struct TestApp {
    state: Arc<AppState>,
    /// As the TV sees it: every request comes from loopback.
    router: Router,
    /// As another machine on the LAN sees it.
    lan: Router,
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
        ])
        .unwrap();
    for source in &sources {
        library.scan(source, |_| {}).unwrap();
    }
    let display = Supervisor::spawn(DisplayMode::None, CageConfig::default(), String::new());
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
        devices: None,
    };
    let state = AppState::new("test-host".into(), "none".into(), services);
    let served = router(state.clone(), &dir.join("web"));
    let from = |addr: &str| {
        let peer: SocketAddr = addr.parse().unwrap();
        served.clone().layer(Extension(ConnectInfo(peer)))
    };
    TestApp {
        state,
        router: from("127.0.0.1:50000"),
        lan: from("192.168.1.50:50000"),
        dir,
    }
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
    app.router
        .clone()
        .oneshot(post_json("/api/ui/ready", r#"{"load_ms":450}"#))
        .await
        .unwrap();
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

fn request(method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Request<Body> {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    req.body(Body::from(body.to_owned())).unwrap()
}

async fn status(router: &Router, req: Request<Body>) -> StatusCode {
    router.clone().oneshot(req).await.unwrap().status()
}

#[tokio::test]
async fn another_machine_must_pair() {
    let app = app("pair");
    let host = ("host", "tv.local:8787");
    let movies = |headers: &[(&str, &str)]| request("GET", "/api/movies", headers, "");
    assert_eq!(
        status(&app.lan, movies(&[host])).await,
        StatusCode::UNAUTHORIZED
    );
    for path in ["/api/health", "/api/events", "/api/shows"] {
        let req = request("GET", path, &[host], "");
        assert_eq!(
            status(&app.lan, req).await,
            StatusCode::UNAUTHORIZED,
            "{path}"
        );
    }
    // A claim to be local does not help from another address.
    let claim = movies(&[("host", "127.0.0.1:8787")]);
    assert_eq!(status(&app.lan, claim).await, StatusCode::UNAUTHORIZED);
    // The page itself loads, so it can offer to pair.
    let page = request("GET", "/", &[host], "");
    assert_eq!(status(&app.lan, page).await, StatusCode::OK);

    let mut events = app.state.events.subscribe();
    let start = request("POST", "/api/pair/start", &[host], "");
    assert_eq!(status(&app.lan, start).await, StatusCode::NO_CONTENT);
    let Event::Pairing {
        code: Some(code), ..
    } = events.recv().await.unwrap()
    else {
        panic!("no code for the TV")
    };

    let wrong = request("POST", "/api/pair", &[host], r#"{"code":"nope"}"#);
    assert_eq!(status(&app.lan, wrong).await, StatusCode::FORBIDDEN);
    let body = format!(r#"{{"code":"{code}","name":"phone"}}"#);
    let res = app
        .lan
        .clone()
        .oneshot(request("POST", "/api/pair", &[host], &body))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let cookie = res.headers()["set-cookie"].to_str().unwrap().to_owned();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
    let cookie = cookie.split(';').next().unwrap();
    let body = to_bytes(res.into_body(), 4096).await.unwrap();
    let token = serde_json::from_slice::<serde_json::Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned();

    let with_cookie = movies(&[host, ("cookie", &format!("theme=x; {cookie}"))]);
    assert_eq!(status(&app.lan, with_cookie).await, StatusCode::OK);
    let bearer = format!("Bearer {token}");
    let with_token = movies(&[host, ("authorization", &bearer)]);
    assert_eq!(status(&app.lan, with_token).await, StatusCode::OK);
    let forged = movies(&[host, ("authorization", "Bearer 00")]);
    assert_eq!(status(&app.lan, forged).await, StatusCode::UNAUTHORIZED);

    // A paired page's ready report must not end the TV's handoff wait.
    let headers = [host, ("authorization", bearer.as_str())];
    let ready = request("POST", "/api/ui/ready", &headers, r#"{"load_ms":1}"#);
    assert_eq!(status(&app.lan, ready).await, StatusCode::OK);
    assert_eq!(app.state.ui_ready().borrow().count, 0);
}

#[tokio::test]
async fn other_sites_are_refused_even_on_the_tv() {
    let app = app("origin");
    let scan = |headers: &[(&str, &str)]| request("POST", "/api/library/scan", headers, "");
    let tv = ("host", "127.0.0.1:8787");
    let ours = scan(&[tv, ("origin", "http://127.0.0.1:8787")]);
    assert_eq!(status(&app.router, ours).await, StatusCode::ACCEPTED);
    for origin in ["http://evil.example", "null", "http://127.0.0.1:9999"] {
        let theirs = scan(&[tv, ("origin", origin)]);
        assert_eq!(
            status(&app.router, theirs).await,
            StatusCode::FORBIDDEN,
            "{origin}"
        );
    }
    // DNS rebinding: a page whose own name resolves to 127.0.0.1.
    let rebound = scan(&[
        ("host", "evil.example:8787"),
        ("origin", "http://evil.example:8787"),
    ]);
    assert_eq!(status(&app.router, rebound).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn without_a_peer_address_nobody_is_local() {
    let app = app("no-peer");
    let bare = router(app.state.clone(), &app.dir.join("web"));
    let req = request("GET", "/api/movies", &[], "");
    assert_eq!(status(&bare, req).await, StatusCode::UNAUTHORIZED);
}
