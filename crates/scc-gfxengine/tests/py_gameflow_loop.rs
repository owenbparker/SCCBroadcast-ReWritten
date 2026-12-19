//! Port of apps/gfxengine/tests/test_gameflow.py and test_coloured_loop.py.
//! (test_design_tools.py checks the web files are the same in two apps; not
//! Rust code, nothing to port.)

mod common;

use common::{engine, root, table};
use scc_gfxengine::gameflow::{rows, GameFlow};
use scc_gfxengine::media::{self, LoopBaker};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn hp() -> Value {
    json!({"mode": "hardpoint", "map": "Reactor U92", "map_no": 1, "state": "final", "score": [153, 250], "hills": 5,
           "marks": [[0, 0], [29, 8], [153, 250]], "labels": ["P1", "P2"], "per_hill": [[40, 43], [27, 45], [49, 39], [31, 60], [6, 63]]})
}

fn hj() -> Value {
    json!({"mode": "hijack", "map": "", "map_no": 3, "state": "halftime", "score": [39, 167], "halves": [[39, 167], null],
           "stats": [{"throws": 2, "dunks": 0, "runoff": 9, "avg": 19.5}, {"throws": 1, "dunks": 3, "runoff": 62, "avg": 41.8}],
           "line": [[0, 0, 0, 1]], "drives": []})
}

#[test]
fn gameflow_rows() {
    let t = table(rows(&hp()));
    let x = |k: &str| t[k].clone();
    assert_eq!(
        (x("Title"), x("Subtitle"), x("Panel title"), x("Status")),
        ("HARDPOINT // REACTOR U92".into(), "GAME FLOW / MAP 1".into(), "POINTS PER HILL".into(), "FINAL".into())
    );
    assert_eq!((x("P1 left"), x("P5 right"), x("P6 left"), x("Right score")), ("40".into(), "63".into(), "".into(), "250".into()));
    let data: Value = serde_json::from_str(&x("Data")).unwrap();
    assert_eq!(data["marks"].as_array().unwrap().last().unwrap(), &json!([153, 250]));
    let j = table(rows(&hj()));
    let y = |k: &str| j[k].as_str();
    assert_eq!(
        (y("Title"), y("Panel title"), y("Status"), y("1st half right"), y("2nd half left"), y("Right avg")),
        ("HIJACK", "POINTS PER HALF", "HALFTIME", "167", "", "41.8")
    );
    let none = table(rows(&json!({})));
    assert_eq!((none["Title"].as_str(), none["Data"].as_str()), ("", ""));
}

#[test]
fn gameflow_kept_until_the_next_game() {
    let tmp = tempfile::tempdir().unwrap();
    let g = GameFlow::open(tmp.path());
    assert!(g.update(&hp()));
    assert!(!g.update(&hp()));
    assert!(!g.update(&json!({}))); // (no game yet in the HUD: the last one stays)
    assert!(!g.update(&json!({"mode": "search"})));
    assert_eq!(table(GameFlow::open(tmp.path()).rows())["Right score"], "250"); // (an engine restart)
    assert!(g.update(&hj()));
    g.clear();
    assert_eq!(table(GameFlow::open(tmp.path()).rows())["Mode"], "");
}

#[test]
fn gameflow_in_the_pack() {
    let data: Value = scc_core::pyjson::loads(&std::fs::read_to_string(root().join("starter").join("project.json")).unwrap()).unwrap();
    let comp = data["compositions"].as_array().unwrap().iter().find(|c| c["name"] == "Game flow").unwrap();
    assert!(data["pack_new"].as_array().unwrap().contains(&json!("Game flow")));
    assert!(data["pack_history"].get("Game flow").is_some());
    let mut parts: Vec<&str> = comp["layers"].as_array().unwrap().iter().filter(|l| l["type"] == "gameflow").map(|l| l["part"].as_str().unwrap()).collect();
    parts.sort();
    assert_eq!(parts, vec!["chart", "panel"]);
    for l in comp["layers"].as_array().unwrap() {
        let src = l.get("src").and_then(Value::as_str).unwrap_or("");
        if !src.is_empty() && !src.contains("{{") {
            assert!(root().join("starter").join(src).is_file(), "{}", src);
        }
    }
}

#[test]
fn gameflow_ingest() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine(tmp.path(), true);
    assert!(e.ws().snapshot()["compositions"].as_array().unwrap().iter().any(|c| c["name"] == "Game flow"));
    e.ingest(&json!({"source": "Call of Duty HUD", "game": "cod", "fields": {}, "gameflow": hp()}), "127.0.0.1").unwrap();
    e.ingest(&json!({"source": "Call of Duty HUD", "game": "cod", "fields": {}, "gameflow": {}}), "127.0.0.1").unwrap();
    let t = common::table_json(&e.data_snapshot()["tables"]["Game flow"]);
    assert_eq!(t["Title"], "HARDPOINT // REACTOR U92");
    e.stop();
}

// --- test_coloured_loop.py ------------------------------------------------------

fn grey_clip(dir: &Path) -> std::path::PathBuf {
    let src = dir.join("loop.webm");
    // (a mid-grey clip: grey 128 * brightness 1.5 = 192, times the colour)
    let st = std::process::Command::new(media::ffmpeg_path().unwrap())
        .args(["-loglevel", "error", "-f", "lavfi", "-i", "color=c=0x808080:s=64x36:d=1:r=30", "-c:v", "libvpx-vp9", "-pix_fmt", "yuv420p"])
        .arg(&src)
        .status()
        .unwrap();
    assert!(st.success());
    src
}

fn pixel(path: &Path) -> (i32, i32, i32) {
    let out = std::process::Command::new(media::ffmpeg_path().unwrap())
        .args(["-loglevel", "error", "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-vf", "scale=in_color_matrix=bt709:in_range=tv", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
        .output()
        .unwrap();
    let raw = out.stdout;
    let mid = (18 * 64 + 32) * 3;
    (raw[mid] as i32, raw[mid + 1] as i32, raw[mid + 2] as i32)
}

#[test]
fn coloured_loop_tint_matches_the_live_look() {
    if media::ffmpeg_path().is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let src = grey_clip(tmp.path());
    let out = media::tint_loop(&src, &tmp.path().join("out.mp4"), "#ff8000", 1.5, 2).unwrap();
    let (r, g, b) = pixel(&out);
    assert!((r - 192).abs() < 8, "{}", r);
    assert!((g - 96).abs() < 8, "{}", g);
    assert!(b < 8, "{}", b);
}

#[test]
fn coloured_loop_baker_makes_it_once() {
    if media::ffmpeg_path().is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let src = grey_clip(tmp.path());
    let done = Arc::new(AtomicUsize::new(0));
    let baker = LoopBaker::new(tmp.path().join("cache"));
    let d = done.clone();
    baker.set_on_done(move || {
        d.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(baker.get(Some(&src), "#2fa85a", 1.6), json!({"pending": true}));
    assert_eq!(baker.get(Some(&src), "#2fa85a", 1.6), json!({"pending": true})); // (not twice)
    let mut got = Value::Null;
    for _ in 0..300 {
        got = baker.get(Some(&src), "#2FA85A", 1.6);
        if got.get("file").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(got.get("file").is_some(), "{}", got);
    assert!(baker.file(got["file"].as_str().unwrap()).is_some());
    assert_eq!(done.load(Ordering::SeqCst), 1);
    assert!(baker.file("../settings.json").is_none());
    assert_eq!(baker.get(Some(&src), "not a colour", 1.6), json!({"error": "Not a colour"}));
    assert_eq!(baker.get(Some(&tmp.path().join("nope.webm")), "#fff", 1.0), json!({"error": "No such video"}));
}
