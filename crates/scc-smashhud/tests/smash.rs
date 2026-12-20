//! Port of apps/smashhud/tests/test_smash.py: the stock icons counted
//! (StockRowTest), the crews' score kept (CrewTrackerTest), and the HUD's
//! web server (AppTest).
//!
//! The test frames are test_smash.py's own, made by
//! `tools/parity_dump.py --fixtures tests/fixtures` (only the boxes around
//! the stock icons are kept: the reader looks nowhere else).

use scc_capture::RgbImage;
use scc_smashhud::app::HudApp;
use scc_smashhud::config::{self, Dirs};
use scc_smashhud::crews::{CrewTracker, Event};
use scc_smashhud::reader::StockReader;
use scc_smashhud::stocks::StockRow;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures")
}

fn all() -> &'static Value {
    static ALL: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    ALL.get_or_init(|| serde_json::from_slice(&std::fs::read(fixtures().join("frames.json")).unwrap()).unwrap())
}

fn boxes() -> [[f64; 4]; 2] {
    let b = &all()["boxes"];
    let one = |s: &str| {
        let v: Vec<f64> = b[s].as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
        [v[0], v[1], v[2], v[3]]
    };
    [one("left"), one("right")]
}

/// test_smash.py's `frame(...)` by its fixture name: a 1920x1080 frame,
/// black but for the boxes' areas.
fn frame(name: &str) -> RgbImage {
    let places = &all()["frames"][name]["places"];
    assert!(places.is_array(), "no fixture {}", name);
    let png = image::open(fixtures().join(format!("{}.png", name))).unwrap().to_rgb8();
    let mut img = RgbImage::black(1920, 1080);
    for p in places.as_array().unwrap() {
        let v: Vec<usize> = p.as_array().unwrap().iter().map(|n| n.as_u64().unwrap() as usize).collect();
        let (x, y, w, h, at) = (v[0], v[1], v[2], v[3], v[4]);
        for r in 0..h {
            for c in 0..w {
                let s = png.get_pixel(c as u32, (at + r) as u32).0;
                let o = ((y + r) * 1920 + x + c) * 3;
                img.rgb[o..o + 3].copy_from_slice(&s);
            }
        }
    }
    img
}

// --- StockRowTest ------------------------------------------------------------------

#[test]
fn counts_icons_as_they_go() {
    let left = boxes()[0];
    let mut row = StockRow::new(3);
    assert_eq!(row.read(&frame("f3_3"), Some(&left)), Some(3));
    for n in [2, 1, 0] {
        assert_eq!(row.read(&frame(&format!("f{}_3_s{}", n, n)), Some(&left)), Some(n));
    }
}

#[test]
fn icons_lined_up_in_the_middle() {
    let left = boxes()[0];
    let mut row = StockRow::new(3);
    row.read(&frame("f3_3"), Some(&left));
    assert_eq!(row.read(&frame("f2_3_c"), Some(&left)), Some(2));
    assert_eq!(row.read(&frame("f1_3_c"), Some(&left)), Some(1));
}

#[test]
fn nothing_until_an_icon_is_seen() {
    let left = boxes()[0];
    let mut row = StockRow::new(3);
    assert_eq!(row.read(&frame("f0_0"), Some(&left)), None);
    assert_eq!(row.read(&frame("f3_3"), None), None);
}

#[test]
fn a_new_character_is_learnt() {
    let left = boxes()[0];
    let mut row = StockRow::new(3);
    row.read(&frame("f3_3"), Some(&left));
    let first = row.character;
    assert_eq!(row.read(&frame("f3_3_c72"), Some(&left)), Some(3));
    assert_eq!(row.character, first + 1);
    assert_eq!(row.read(&frame("f2_3_c72"), Some(&left)), Some(2));
}

// --- CrewTrackerTest ---------------------------------------------------------------

/// Feeds a CrewTracker readings over time; collects its events.
struct Feeder {
    t: f64,
    tracker: CrewTracker,
    events: Vec<Event>,
}

impl Feeder {
    fn new() -> Feeder {
        Feeder { t: 0.0, tracker: CrewTracker::new(3), events: vec![] }
    }
    fn hold_c(&mut self, left: i64, right: i64, seconds: f64, chars: (i64, i64)) -> &mut Feeder {
        let end = self.t + seconds;
        while self.t < end {
            let e = self.tracker.feed(self.t, [Some(left), Some(right)], [Some(chars.0), Some(chars.1)]);
            self.events.extend(e);
            self.t += 0.2;
        }
        self
    }
    fn hold(&mut self, left: i64, right: i64) -> &mut Feeder {
        self.hold_c(left, right, 1.0, (1, 2))
    }
    fn hold_for(&mut self, left: i64, right: i64, seconds: f64) -> &mut Feeder {
        self.hold_c(left, right, seconds, (1, 2))
    }
    fn lost(&self) -> (i64, i64) {
        let mut out = (0, 0);
        for e in &self.events {
            if let Event::Lost(s, n) = e {
                if *s == 0 {
                    out.0 += n
                } else {
                    out.1 += n
                }
            }
        }
        out
    }
    fn outs(&self) -> Vec<usize> {
        self.events.iter().filter_map(|e| if let Event::Out(s) = e { Some(*s) } else { None }).collect()
    }
}

#[test]
fn stocks_lost_in_a_game() {
    let mut f = Feeder::new();
    f.hold(3, 3).hold(2, 3).hold(2, 2).hold(1, 2);
    assert_eq!(f.lost(), (2, 1));
}

#[test]
fn flicker_isnt_counted() {
    let mut f = Feeder::new();
    f.hold(3, 3).hold_for(2, 3, 0.4).hold(3, 3).hold_for(2, 3, 0.2).hold(3, 3);
    assert_eq!(f.lost(), (0, 0));
}

#[test]
fn knocked_out_then_next_game_with_carried_stocks() {
    let mut f = Feeder::new();
    f.hold(3, 3).hold(2, 3).hold(1, 3).hold(1, 2).hold(0, 2);
    assert_eq!(f.lost(), (3, 1));
    assert_eq!(f.outs(), vec![0]);
    f.hold_for(0, 0, 7.0); // results screen
    // Next game: a new left player; the right player starts on 3 and SDs down to the 2 they kept.
    f.hold_c(3, 3, 1.0, (5, 2)).hold_c(3, 2, 1.0, (5, 2)).hold_c(2, 2, 1.0, (5, 2)).hold_c(2, 1, 1.0, (5, 2));
    assert_eq!(f.lost(), (4, 2));
}

#[test]
fn game_over_screen_isnt_a_ko_for_both() {
    // The last KO isn't seen before GAME!: both rows go at once. Fewer stocks lost.
    let mut f = Feeder::new();
    f.hold(3, 3).hold(1, 3).hold(1, 2).hold_for(0, 0, 7.0);
    assert_eq!(f.lost(), (3, 1));
    assert_eq!(f.outs(), vec![0]);
}

#[test]
fn tie_is_settled_by_who_changes_character() {
    let mut f = Feeder::new();
    f.hold(3, 3).hold(1, 3).hold(1, 1).hold_for(0, 0, 7.0);
    assert_eq!(f.lost(), (2, 2));
    f.hold_c(3, 3, 1.0, (1, 9)); // the right crew sent someone new: they lost
    assert_eq!(f.lost(), (2, 3));
    assert_eq!(f.outs(), vec![1]);
    // The left player kept 1 stock: SDs from 3 to 1 aren't counted.
    f.hold_c(2, 3, 1.0, (1, 9)).hold_c(1, 3, 1.0, (1, 9));
    assert_eq!(f.lost(), (2, 3));
}

#[test]
fn a_short_gap_isnt_the_end_of_the_game() {
    let mut f = Feeder::new();
    f.hold(3, 3).hold_for(0, 0, 3.0).hold(3, 3);
    assert_eq!(f.lost(), (0, 0));
    assert!(f.tracker.in_game);
}

#[test]
fn check_event_when_unsure() {
    // (both on 1, then neither changes character: the operator checks)
    let mut f = Feeder::new();
    f.hold(3, 3).hold(1, 3).hold(1, 1).hold_for(0, 0, 7.0).hold(3, 3);
    assert!(f.events.iter().any(|e| matches!(e, Event::Check(_))));
}

// --- AppTest -----------------------------------------------------------------------

struct Hud {
    app: Arc<HudApp>,
    _dir: tempfile::TempDir,
    port: u16,
}

impl Drop for Hud {
    fn drop(&mut self) {
        self.app.stop();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn hud() -> Hud {
    let dir = tempfile::tempdir().unwrap();
    let port = free_port();
    let d = Dirs::new(dir.path().to_path_buf(), scc_core::paths::part_web("smashhud"));
    let store = config::open(&d.config_path());
    store.update(&json!({"http_port": port})).unwrap();
    let app = HudApp::new(store, d, false);
    scc_smashhud::server::start(&app).unwrap();
    Hud { app, _dir: dir, port }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().http_status_as_error(false).proxy(None).build().new_agent()
}

impl Hud {
    fn get_raw(&self, path: &str) -> (u16, Vec<u8>) {
        let r = agent().get(&format!("http://127.0.0.1:{}{}", self.port, path)).call().unwrap();
        let s = r.status().as_u16();
        (s, r.into_body().read_to_vec().unwrap())
    }
    fn get(&self, path: &str) -> Vec<u8> {
        let (s, b) = self.get_raw(path);
        assert_eq!(s, 200, "{} {}", path, String::from_utf8_lossy(&b));
        b
    }
    fn post_raw(&self, path: &str, body: &Value) -> (u16, Value) {
        let r = agent()
            .post(&format!("http://127.0.0.1:{}{}", self.port, path))
            .header("Content-Type", "application/json")
            .send(body.to_string().as_bytes())
            .unwrap();
        let s = r.status().as_u16();
        (s, serde_json::from_slice(&r.into_body().read_to_vec().unwrap()).unwrap_or(Value::Null))
    }
    fn post(&self, path: &str, body: Value) -> Value {
        let (s, v) = self.post_raw(path, &body);
        assert_eq!(s, 200, "{} {}", path, v);
        v
    }
}

#[test]
fn pages() {
    let h = hud();
    for path in ["/control", "/scoreboard", "/shell.js", "/enginelink.js", "/fonts/Anton-Regular.ttf"] {
        assert!(!h.get(path).is_empty());
    }
    let (s, b) = h.get_raw("/nope.html");
    assert_eq!((s, serde_json::from_slice::<Value>(&b).unwrap()), (404, json!({"error": "not found"})));
}

#[test]
fn score_by_hand_and_from_the_reader() {
    let h = hud();
    h.post("/api/config", json!({"left": {"players": ["Alpha", "Bravo", "Charlie"]}}));
    let s = h.post("/api/stocks", json!({"reset": true, "total": 12}));
    assert_eq!((&s["scoreboard"]["left"]["stocks"], &s["scoreboard"]["left"]["name"]), (&json!(12), &json!("Alpha")));
    let s = h.post("/api/stocks", json!({"side": "right", "delta": -1}));
    assert_eq!(s["scoreboard"]["right"]["stocks"], 11);
    h.app.on_reader(&[Event::Lost(0, 3), Event::Out(0)]).unwrap();
    let sb = h.app.scoreboard().unwrap();
    assert_eq!((&sb["left"]["stocks"], &sb["left"]["name"], &sb["right"]["name"]), (&json!(9), &json!("Bravo"), &json!("PLAYER 2")));
    h.app.on_reader(&[Event::Lost(0, 20)]).unwrap();
    assert_eq!(h.app.scoreboard().unwrap()["left"]["stocks"], 0);
    // Swap sides: the crew, who's on stage and its stocks go with it.
    let s = h.post("/api/swap", json!({}));
    assert_eq!((&s["scoreboard"]["right"]["name"], &s["scoreboard"]["right"]["stocks"]), (&json!("Bravo"), &json!(0)));
    assert_eq!((&s["scoreboard"]["left"]["name"], &s["scoreboard"]["left"]["stocks"]), (&json!("PLAYER 2"), &json!(11)));
    h.post("/api/swap", json!({}));
    // (a side that isn't one, and a crew without a side)
    assert_eq!(h.post_raw("/api/wins", &json!({"side": "middle"})), (400, json!({"error": "side must be left or right"})));
    assert_eq!(h.post_raw("/api/wins", &json!({"delta": 1})), (400, json!({"error": "None"})));
}

#[test]
fn tournament_logo() {
    use base64::Engine;
    let h = hud();
    let png = std::fs::read(scc_core::paths::part_web("smashhud").join("assets").join("app_icon.png")).unwrap();
    let data = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&png));
    let s = h.post("/api/logo", json!({"name": "My Cup.png", "data": data}));
    assert_eq!(s["scoreboard"]["logo"], "logos/My Cup.png");
    assert_eq!(h.get("/logos/My%20Cup.png"), png);
    let s = h.post("/api/logo", json!({}));
    assert_eq!(s["scoreboard"]["logo"], "assets/logo.png");
    let (st, v) = h.post_raw("/api/sponsor", &json!({"name": "x", "data": "nope"}));
    assert_eq!((st, v), (400, json!({"error": "send a PNG, JPG, WebP or SVG image"})));
}

#[test]
fn engine_tournament_logos_square_and_wide() {
    // The engine's 1:1 and wide logos both come in; the scoreboard shows the one picked.
    let h = hud();
    let fetch = |url: &str| -> Result<Vec<u8>, String> {
        match url {
            "http://e/sq.png" => Ok(b"\x89PNG square".to_vec()),
            "http://e/wide.png" => Ok(b"\x89PNG wide".to_vec()),
            other => Err(format!("'{}'", other)),
        }
    };
    let g = json!({"left": {}, "right": {}, "tournament_logo_url": "http://e/sq.png", "tournament_logo_wide_url": "http://e/wide.png"});
    h.app.engine_apply_global(&g, &fetch).unwrap();
    let cfg = h.app.config.get();
    let sq = cfg["tournament_logo"].as_str().unwrap().to_string();
    let wide = cfg["tournament_logo_wide"].as_str().unwrap().to_string();
    assert!(sq.starts_with("logos/engine-tournament-"), "{}", sq);
    assert!(wide.starts_with("logos/engine-tournament-wide-"), "{}", wide);
    assert_eq!(h.app.scoreboard().unwrap()["logo"], json!(sq));
    let s = h.post("/api/config", json!({"tournament_logo_kinds": {"scoreboard": "wide"}}));
    assert_eq!(s["scoreboard"]["logo"], json!(wide));
    // A logo of its own (chosen here) shows whichever is picked.
    let s = h.post("/api/logo", json!({}));
    assert_eq!(s["scoreboard"]["logo"], "assets/logo.png");
    h.post("/api/config", json!({"tournament_logo_kinds": {"scoreboard": "square"}}));
    // Nothing to take: an error.
    let e = h.app.engine_apply_global(&json!({}), &fetch).unwrap_err();
    assert_eq!(e.to_string(), "The engine's Global configuration has no team names, tournament logo or sponsors yet");
}

#[test]
fn engine_teams_and_players() {
    let h = hud();
    let fetch = |url: &str| -> Result<Vec<u8>, String> {
        if url.ends_with("/api/roster/links") {
            Ok(br#"{"sides": {"left": {"members": [{"name": "Ann", "ign": "a"}, {"name": "", "ign": "Bo"}, {"name": "", "ign": ""}]}}}"#.to_vec())
        } else {
            Err("no".into())
        }
    };
    let g = json!({"left": {"name": "Reds", "short": "REDSTEAMXX", "score": 1}, "right": {"score": "2"}, "best_of": 5, "stage": "Top 8"});
    let done = h.app.engine_apply_global(&g, &fetch).unwrap();
    assert_eq!(done, "left: Reds (2 players), right: None");
    let cfg = h.app.config.get();
    assert_eq!(cfg["left"]["players"], json!(["Ann", "Bo"]));
    assert_eq!(cfg["left"]["short"], "REDSTEAM");
    assert_eq!((&cfg["left"]["wins"], &cfg["right"]["wins"]), (&json!(1), &json!(2)));
    assert_eq!((&cfg["best_of"], &cfg["match"]), (&json!(5), &json!("Top 8")));
}

#[test]
fn reader_box() {
    let h = hud();
    let s = h.post("/api/reader/box", json!({"side": "left", "box": [0.5, 0.9, 0.3, 0.95]}));
    assert_eq!(s["config"]["reader"]["boxes"]["left"], json!([0.3, 0.9, 0.5, 0.95]));
    let (st, v) = h.post_raw("/api/reader/box", &json!({"side": "left", "box": [0.5, 0.9, 0.501, 0.95]}));
    assert_eq!((st, v), (400, json!({"error": "That box is too small: drag around the stock icons"})));
    let (st, v) = h.post_raw("/api/reader/box", &json!({"side": "left", "box": [0.5, 0.9]}));
    assert_eq!((st, v), (400, json!({"error": "not enough values to unpack (expected 4, got 2)"})));
}

#[test]
fn engine_snapshot() {
    let h = hud();
    let snap = h.app.engine_snapshot().unwrap();
    assert!(snap["fields"].get("left_stocks").is_some());
    assert_eq!(snap["hud"]["graphics"][0]["path"], "/scoreboard");
    let b = h.app.builder_snapshot().unwrap();
    assert_eq!(b["stage"], "Grand Finals");
    assert_eq!(b["series"]["left"]["name"], "PLAYER 1");
}

#[test]
fn reader_reads_frames() {
    let h = hud();
    let [l, r] = boxes();
    h.app.config.update(&json!({"reader": {"boxes": {"left": l, "right": r}}})).unwrap();
    let got = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let g2 = got.clone();
    let reader = StockReader::new(
        h.app.config.clone(),
        h.app.log.clone(),
        Box::new(move |e| {
            g2.lock().extend(e);
            Ok(())
        }),
    );
    let mut t = 0.0f64;
    for n in [3, 3, 3, 3, 3, 3, 2, 2, 2, 2, 2, 2] {
        let seed = (t * 10.0) as i64;
        let name = if n == 3 && seed == 0 { "f3_3".to_string() } else { format!("f{}_3_s{}", n, seed) };
        reader.read(&frame(&name), Some(t)).unwrap();
        t += 0.2;
    }
    assert_eq!(*got.lock(), vec![Event::Lost(0, 1)]);
}

#[test]
fn reader_info_and_sources() {
    let h = hud();
    let s: Value = serde_json::from_slice(&h.get("/api/state")).unwrap();
    let r = &s["app"]["reader"];
    assert_eq!((&r["on"], &r["running"], &r["counts"]), (&json!(false), &json!(false), &json!({"left": null, "right": null})));
    let src: Value = serde_json::from_slice(&h.get("/api/reader/sources")).unwrap();
    assert!(src["devices"].is_array() && src["windows"].is_array() && src["screens"].is_array());
    #[cfg(not(windows))]
    {
        let (st, b) = h.get_raw("/api/reader/frame");
        assert_eq!(st, 404);
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert!(v["error"].as_str().unwrap().starts_with("capture device 1 won't open"), "{}", v);
    }
}
