//! Ported from apps/valhud/tests/test_data_bugs.py: the reader's tests
//! (agent select's header isn't the top bar, the tracker keeps locks and
//! starts names again, agent select names cut short, the 2v2 top bar, K/D/A
//! counted once, score misreads). The rest of that file is the HUD app's
//! (AgentSelect, HudApp, riotclient, cams, map bans, series).
mod common;
use common::*;
use parking_lot::Mutex;
use scc_valreader::killfeed::LiveKda;
use scc_valreader::ocr::{Ocr, Word};
use scc_valreader::pil::Image;
use scc_valreader::reader::{self, Frame};
use scc_valreader::screenreader::{SelectTracker, SendFn};
use scc_valreader::selectreader::{self, set_test_hooks, Layout, Names, TestHooks};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn tracker() -> (SelectTracker, Arc<Mutex<Vec<Value>>>) {
    let sent: Arc<Mutex<Vec<Value>>> = Arc::default();
    let s2 = sent.clone();
    let send: SendFn = Arc::new(move |u| {
        s2.lock().push(u);
        Ok(Value::Null)
    });
    (SelectTracker::new(send), sent)
}

#[test]
fn agent_select_is_not_the_top_bar() {
    for name in ["locked_00.webp", "mixed_38.webp", "hover_62.webp", "empty_70_taskbar.webp"] {
        let f = Frame::new(fixture(&format!("agent_select/{name}")));
        assert!(reader::select_header(&f), "{name}");
        assert_eq!(reader::attacking_side(&f), None, "{name}");
        assert!(!reader::in_match(&f, None), "{name}");
    }
    assert!(!reader::in_match(&Frame::new(fixture("agent_select/loading.webp")), None));
    for path in ["spectate/card_gora46_cypher.webp", "tab_scoreboard.png", "tab_scoreboard_rifles.png"] {
        let f = Frame::new(fixture(path));
        assert!(!reader::select_header(&f), "{path}");
        assert!(reader::in_match(&f, None), "{path}");
    }
}

#[test]
fn agent_select_not_ended_by_a_frame_it_cant_read() {
    let (t, sent) = tracker();
    t.check(&Frame::new(fixture("agent_select/locked_00.webp")), None).unwrap();
    // The same screen with the timer box covered: not read as agent
    // select, but not the match either.
    let mut img = fixture("agent_select/locked_00.webp");
    fill(&mut img, 860, 40, 1060, 120, [20, 20, 20]);
    assert!(t.check(&Frame::new(img), None).unwrap());
    assert!(t.active());
    assert_ne!(sent.lock().last().unwrap()["agent_select"], json!({"active": false}));
}

#[test]
fn tracker_keeps_a_lock_through_misreads() {
    let (t, sent) = tracker();
    let readings = Mutex::new(vec![("Killjoy", true), ("Killjoy", true), ("", false), ("", false), ("", false)].into_iter());
    set_test_hooks(TestHooks {
        read: Some(Box::new(move || {
            let (a, l) = readings.lock().next().unwrap();
            Some(json!({"active": true, "players": [{"team": "defenders", "slot": 1, "agent": a, "locked": l}]}))
        })),
        ..Default::default()
    });
    let blank = Frame::new(Image::new_rgb(16, 16, [0, 0, 0]));
    for _ in 0..5 {
        t.check(&blank, None).unwrap();
    }
    set_test_hooks(TestHooks::default());
    let p = sent.lock().last().unwrap()["agent_select"]["players"][0].clone();
    assert_eq!((p["agent"].as_str(), p["locked"].as_bool()), (Some("Killjoy"), Some(true)));
}

#[test]
fn names_start_again_when_agent_select_comes_back() {
    let send: SendFn = Arc::new(|_| Ok(Value::Null));
    let t = SelectTracker::new(send);
    let blank = Frame::new(Image::new_rgb(16, 16, [0, 0, 0]));
    set_test_hooks(TestHooks { read: Some(Box::new(|| Some(json!({"active": true, "players": []})))), ..Default::default() });
    scc_valreader::set_clock(Some(5_000.0));
    t.check(&blank, None).unwrap();
    let mut old = Names::default();
    old.name.insert(("defenders".into(), 0), "OldSeatName".into());
    t.set_card_names(old);
    // off screen a minute (a remake), now back (the Python moves seen_at a minute back)
    scc_valreader::set_clock(Some(5_060.0));
    t.check(&blank, None).unwrap();
    scc_valreader::set_clock(None);
    set_test_hooks(TestHooks::default());
    let names = t.card_names();
    assert!(names.name.is_empty());
}

#[test]
fn longer_name_takes_over() {
    struct Juw(AtomicUsize);
    impl Ocr for Juw {
        fn words(&self, _: &Image) -> anyhow::Result<Vec<Word>> {
            let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(vec![(if n <= 30 { "Juw" } else { "Juwan" }.to_string(), 0.0, 0.0)])
        }
    }
    let frame = Frame::new(fixture("agent_select/locked_00.webp"));
    let (mut names, ocr, mut layout) = (Names::default(), Juw(AtomicUsize::new(0)), Layout::new());
    for _ in 0..2 {
        selectreader::read(&frame, Some(&ocr), &mut names, Some(&mut layout), &[]).unwrap();
    }
    assert_eq!(names.name[&("defenders".to_string(), 0)], "Juw");
    for _ in 0..3 {
        for v in names.checked.values_mut() {
            *v = 0.0; // (as if two seconds had passed)
        }
        selectreader::read(&frame, Some(&ocr), &mut names, Some(&mut layout), &[]).unwrap();
    }
    assert_eq!(names.name[&("defenders".to_string(), 0)], "Juwan");
}

#[test]
fn two_v_two_bar_tells_the_attackers() {
    let mut img = fixture("spectate/card_gora46_cypher.webp");
    // only the two seats each side of the score left, the map dark behind
    rect(&mut img, 380, 20, 640, 90, [20, 60, 50]);
    rect(&mut img, 1290, 20, 1540, 90, [20, 60, 50]);
    assert_eq!(reader::attacking_side(&Frame::new(img)), Some(R));
}

#[test]
fn kill_bar_read_after_the_scoreboard_isnt_counted_twice() {
    let k = LiveKda::new();
    let (a, v) = ((L, 1), (R, 2));
    k.board(a, 0, 0, 0, None, None);
    k.board(v, 0, 0, 0, None, None);
    k.alive(v, true, None);
    k.alive(v, false, None); // dies: counted
    assert_eq!(k.values(v), Some((0, 1, 0)));
    k.board(a, 1, 0, 0, None, None); // Tab opened: the board has the kill and the death
    k.board(v, 0, 1, 0, None, None);
    assert!(!k.kill(Some(a), v, None)); // the kill bar, read only now
    assert_eq!(k.values(a), Some((1, 0, 0)));
    assert_eq!(k.values(v), Some((0, 1, 0)));
}

fn feed(r: &scc_valreader::screenreader::ScreenReader, left: i64, right: i64) -> Value {
    let mut u = json!({"match": {"score": {"left": left, "right": right}, "round": left + right + 1}});
    r.steady_score(&mut u);
    u["match"].get("score").cloned().unwrap_or(Value::Null)
}

#[test]
fn a_dropped_digit_read_twice_doesnt_count() {
    let (r, _tmp) = quiet_reader();
    let n = Value::Null;
    feed(&r, 11, 9);
    assert_eq!(feed(&r, 11, 9), json!({"left": 11, "right": 9}));
    assert_eq!(feed(&r, 1, 9), n); // "11" read as "1"
    assert_eq!(feed(&r, 1, 9), n); // twice: still not
    assert_eq!(feed(&r, 11, 9), json!({"left": 11, "right": 9}));
    assert_eq!(feed(&r, 12, 9), n); // a round on: second read
    assert_eq!(feed(&r, 12, 9), json!({"left": 12, "right": 9}));
    for _ in 0..4 {
        // a real jump (joined late, a missed read): five reads
        assert_eq!(feed(&r, 14, 12), n);
    }
    assert_eq!(feed(&r, 14, 12), json!({"left": 14, "right": 12}));
    r.main.lock().select_seen = true; // (agent select in between)
    assert_eq!(feed(&r, 0, 0), n); // the next map: second read
    assert_eq!(feed(&r, 0, 0), json!({"left": 0, "right": 0}));
}

#[test]
fn a_drop_to_near_zero_mid_map() {
    let (r, _tmp) = quiet_reader();
    let n = Value::Null;
    feed(&r, 6, 5);
    feed(&r, 6, 5);
    // "6-5" read as "1-1" (or "0-0") mid-map: five reads, not two.
    for _ in 0..3 {
        assert_eq!(feed(&r, 1, 1), n);
    }
    // Once one got through, going back to the score before counts at two.
    for _ in 0..2 {
        feed(&r, 1, 1);
    }
    assert_eq!(feed(&r, 6, 5), n);
    assert_eq!(feed(&r, 6, 5), json!({"left": 6, "right": 5}));
    // A new map after a won one (agent select in between, or a minute
    // with no score read): back to 0-0 at two reads.
    let won = |r: &scc_valreader::screenreader::ScreenReader| {
        for _ in 0..5 {
            feed(r, 12, 5);
        }
        for _ in 0..2 {
            feed(r, 13, 5);
        }
    };
    won(&r);
    r.main.lock().select_seen = true;
    assert_eq!(feed(&r, 0, 0), n);
    assert_eq!(feed(&r, 0, 0), json!({"left": 0, "right": 0}));
    won(&r);
    {
        let mut m = r.main.lock();
        m.score_read_at = m.score_read_at.map(|t| t - 90.0);
    }
    assert_eq!(feed(&r, 0, 0), n);
    assert_eq!(feed(&r, 0, 0), json!({"left": 0, "right": 0}));
}

#[test]
fn near_zero_without_agent_select_needs_five() {
    let (r, _tmp) = quiet_reader();
    for _ in 0..5 {
        feed(&r, 12, 11);
    }
    for _ in 0..4 {
        assert_eq!(feed(&r, 1, 1), Value::Null); // "12-11" read as "1-1": not a new map
    }
    assert_eq!(feed(&r, 1, 1), json!({"left": 1, "right": 1}));
}
