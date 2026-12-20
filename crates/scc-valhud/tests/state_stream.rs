//! Port of apps/valhud/tests/test_state_stream.py: the overlay pages follow
//! the state pushed by the app (/api/state/stream); streams end when the
//! page goes and when the app stops; GET /api/perf and POST /api/perf/frame.
mod common;

use common::*;
use serde_json::json;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

fn server() -> (T, u16) {
    let port = free_port();
    let t = app_with(json!({"http_port": port, "https_port": free_port()}));
    scc_valhud::server::start(&t.app).unwrap();
    (t, port)
}

#[test]
fn stream_sends_the_state_and_its_changes() {
    let (_t, port) = server();
    let mut s = Stream::open(port, "/api/state/stream");
    assert_eq!(s.header("content-type"), Some("text/event-stream"));
    let first = s.event();
    let plain = get(port, "/api/state").json();
    let keys = |v: &serde_json::Value| v.as_object().unwrap().keys().cloned().collect::<BTreeSet<_>>();
    assert_eq!(keys(&first), keys(&plain));
    for key in ["game", "fields", "updated_at", "config", "output_dir", "app", "cams", "agent_select", "auto_sides", "map_bans"] {
        assert!(plain.get(key).is_some(), "{key}");
    }
    post(port, "/api/ingest", &json!({"source": "test", "match": {"map": "Bind", "round": 3},
                                      "players": [{"team": "left", "slot": 1, "agent": "Jett", "credits": 4200}]}));
    let t0 = Instant::now();
    let mut seen = false;
    for _ in 0..20 {
        if s.event()["game"]["match"]["map"] == "Bind" {
            seen = true;
            break;
        }
    }
    assert!(seen, "the change never came");
    assert!(t0.elapsed() < Duration::from_secs(2));
}

#[test]
fn unchanged_state_is_not_sent_again_and_again() {
    let (_t, port) = server();
    let mut s = Stream::open(port, "/api/state/stream");
    s.event();
    let got = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let g = got.clone();
    std::thread::spawn(move || {
        while let Some(line) = s.line() {
            if line.contains("data: ") {
                g.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
    });
    std::thread::sleep(Duration::from_secs(2));
    assert!(got.load(std::sync::atomic::Ordering::SeqCst) <= 1);
}

#[test]
fn stream_ends_when_the_app_stops() {
    let (t, port) = server();
    let mut s = Stream::open(port, "/api/state/stream");
    s.event();
    t.app.stop();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(5) {
        if s.line().is_none() {
            break;
        }
    }
    assert!(t0.elapsed() < Duration::from_secs(3));
}

#[test]
fn stream_ends_when_the_page_goes() {
    // (a page that's gone is noticed at the next send: STREAM_AGAIN at the latest)
    let (t, port) = server();
    let mut s = Stream::open(port, "/api/state/stream");
    s.event();
    // (each stream holds a weak reference to the app while it runs)
    let watching = || std::sync::Arc::weak_count(&t.app);
    let before = watching();
    drop(s);
    let t0 = Instant::now();
    while watching() >= before && t0.elapsed() < Duration::from_secs(8) {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(watching() < before, "the stream kept going after the page went");
}

#[test]
fn perf() {
    let (_t, port) = server();
    let r = post(port, "/api/perf/frame", &json!({"page": "/scc2027/index.html", "fps": 59.6, "long_frames": 2, "worst_ms": 80}));
    assert!(r.get("watch").is_some());
    let perf = get(port, "/api/perf").json();
    assert_eq!(perf["pid"], std::process::id());
    assert!(perf["frames"].as_array().unwrap().iter().any(|f| f["page"] == "/scc2027/index.html" && f["long_frames"] == 2));
    assert!(perf["stall"]["running"].as_bool().unwrap());
    assert!(perf["threads"].as_array().unwrap().iter().any(|t| t["name"].as_str().is_some_and(|n| !n.is_empty())));
    assert_eq!(get(port, "/api/state").json()["app"]["perf_watch"], true);
    let r = request(port, "POST", "/api/perf/frame", Some(br#"["not","an","object"]"#));
    assert_eq!(r.status, 400);
}

#[test]
fn pages_use_the_stream() {
    let (_t, port) = server();
    for page in ["/scc2027/index.html", "/hud/Console.html", "/scoreboard/Console.html", "/select/Console.html", "/agent-select-champions.html"] {
        assert!(get(port, page).text().contains("/statefeed.js"), "{page}");
    }
    let js = get(port, "/statefeed.js").text();
    assert!(js.contains("/api/state/stream"));
    assert!(js.contains("/api/state\""));
}
