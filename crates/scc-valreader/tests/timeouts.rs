//! Ported from apps/valhud/tests/test_timeouts.py: the timeout banner read
//! off the screen (ReadTimeoutTests), TimeoutWatch (WatchTests) and the
//! technical pause clock (TechPauseTests' ClockWatch tests). Not here: the
//! HUD app's tests (AppTests, test_app_*: HudApp.ingest / game.fields), and
//! test_side_label_read_by_text_recognition (it mock-patches the Python's
//! timeout_panel to None; there's no patching a Rust function: the OCR
//! fallback is covered by the parity harness's synthetic answers, which
//! include the side labels).
mod common;
use common::*;
use scc_valreader::reader::{self, Agents, ClockFace, ClockWatch, Frame};
use scc_valreader::timeouts::TimeoutWatch;
use serde_json::{json, Value};

fn timeout_of(name: &str) -> Option<Value> {
    reader::read_timeout(&Frame::new(fixture(&format!("timeout/{name}"))), None)
}

#[test]
fn starting() {
    assert_eq!(timeout_of("starting_attackers.webp"), Some(json!({"state": "starting", "caller": "attackers", "seconds": null})));
}

#[test]
fn active_with_seconds_from_the_bar() {
    let r = timeout_of("active_attackers_40s.webp").unwrap(); // the bar says 0:40
    assert_eq!((r["state"].as_str(), r["caller"].as_str()), (Some("active"), Some("attackers")));
    let s = r["seconds"].as_i64().unwrap();
    assert!((37..=42).contains(&s), "{r}");
}

#[test]
fn last_seconds() {
    let r = timeout_of("active_ending.webp").unwrap(); // 0:00 / 0:01: the bar is all but gone
    assert_eq!(r["state"], "active");
    assert!(r["seconds"].as_i64().unwrap() <= 2);
}

#[test]
fn tab_closed_defenders() {
    let r = timeout_of("active_defenders_tab_closed.webp").unwrap(); // the bar says 0:52
    assert_eq!((r["state"].as_str(), r["caller"].as_str()), (Some("active"), Some("defenders")));
    let s = r["seconds"].as_i64().unwrap();
    assert!((50..=54).contains(&s), "{r}");
}

#[test]
fn no_timeout() {
    assert_eq!(timeout_of("no_timeout_tab.webp"), None);
    for path in ["tab_scoreboard.png", "tab_scoreboard_rifles.png", "spectate/card_gora46_cypher.webp", "agent_select/locked_00.webp"] {
        assert_eq!(reader::read_timeout(&Frame::new(fixture(path)), None), None, "{path}");
    }
}

#[test]
fn read_frame_reports_it() {
    let read = |n: &str| reader::read_frame(&Frame::new(fixture(&format!("timeout/{n}"))), None, &Agents::new(), None).unwrap();
    assert_eq!(read("starting_attackers.webp")["match"]["timeout"]["state"], "starting");
    assert_eq!(read("no_timeout_tab.webp")["match"]["timeout"], Value::Null);
}

fn active() -> Value {
    json!({"state": "active", "caller": "attackers", "seconds": 50})
}

fn with(v: &Value, k: &str, x: Value) -> Value {
    let mut v = v.clone();
    v[k] = x;
    v
}

fn ev(e: Option<(&'static str, String)>) -> Option<(String, String)> {
    e.map(|(a, b)| (a.to_string(), b))
}

fn s(a: &str, b: &str) -> Option<(String, String)> {
    Some((a.into(), b.into()))
}

#[test]
fn watch_starts_after_two_reads_on_the_calling_team() {
    let mut w = TimeoutWatch::new();
    assert_eq!(ev(w.step(Some(&active()), Some("right"), Some(0.0))), None);
    assert_eq!(ev(w.step(Some(&active()), Some("right"), Some(1.0))), s("start", "right"));
    assert_eq!(w.live(), json!({"state": "active", "team": "right", "seconds": 50}));
    let mut w2 = TimeoutWatch::new();
    let d = with(&active(), "caller", json!("defenders"));
    w2.step(Some(&d), Some("right"), Some(0.0));
    assert_eq!(ev(w2.step(Some(&d), Some("right"), Some(1.0))), s("start", "left"));
}

#[test]
fn watch_one_frame_is_not_a_timeout() {
    let mut w = TimeoutWatch::new();
    w.step(Some(&active()), Some("left"), Some(0.0));
    assert_eq!(ev(w.step(None, Some("left"), Some(1.0))), None);
    assert_eq!(ev(w.step(Some(&active()), Some("left"), Some(2.0))), None);
    assert_eq!(w.live(), json!({}));
}

#[test]
fn watch_a_missed_frame_doesnt_end_it() {
    let mut w = TimeoutWatch::new();
    w.step(Some(&active()), Some("left"), Some(0.0));
    w.step(Some(&active()), Some("left"), Some(1.0));
    assert_eq!(ev(w.step(None, Some("left"), Some(2.0))), None);
    assert_eq!(ev(w.step(Some(&active()), Some("left"), Some(3.0))), None);
    assert_eq!(ev(w.step(None, Some("left"), Some(5.0))), None);
    assert_eq!(ev(w.step(None, Some("left"), Some(7.5))), s("end", "left"));
    assert_eq!(w.live(), json!({}));
}

#[test]
fn watch_ends_by_the_clock_and_after_the_longest_timeout() {
    let mut w = TimeoutWatch::new();
    w.step(Some(&active()), Some("left"), Some(0.0));
    w.step(Some(&active()), Some("left"), Some(1.0));
    assert_eq!(ev(w.check(Some(4.0))), None);
    assert_eq!(ev(w.check(Some(6.0))), s("end", "left"));
    w.step(Some(&active()), Some("left"), Some(10.0));
    w.step(Some(&active()), Some("left"), Some(11.0));
    assert_eq!(ev(w.step(Some(&active()), Some("left"), Some(120.0))), s("end", "left"));
    assert_eq!(ev(w.step(Some(&active()), Some("left"), Some(121.0))), None); // (same banner: not a second timeout)
    assert_eq!(ev(w.step(Some(&active()), Some("left"), Some(122.0))), None);
}

#[test]
fn watch_caller_unknown_waits() {
    let mut w = TimeoutWatch::new();
    let unknown = json!({"state": "active", "caller": null, "seconds": 0});
    w.step(Some(&unknown), Some("left"), Some(0.0));
    assert_eq!(ev(w.step(Some(&unknown), Some("left"), Some(1.0))), None);
    assert_eq!(ev(w.step(Some(&active()), Some("left"), Some(2.0))), s("start", "left"));
}

#[test]
fn clock_face_only_for_m_ss() {
    assert!(reader::clock_face(&Frame::new(fixture("timeout/no_timeout_tab.webp"))).is_some()); // 0:27
    assert!(reader::clock_face(&Frame::new(fixture("timeout/active_defenders_tab_closed.webp"))).is_some()); // 0:37
    // the end of a round: the clock stops on 16.55 for ~7 s (not a pause)
    assert!(reader::clock_face(&Frame::new(fixture("timeout/round_end_clock_16.55.webp"))).is_none());
}

fn faces() -> Vec<ClockFace> {
    [0u8, 50, 100, 150, 200, 250].iter().map(|&v| ClockFace { w: 90, h: 40, px: vec![v; 90 * 40] }).collect()
}

#[test]
fn pause_after_five_seconds_and_back_after_two_running() {
    let f = faces();
    let mut w = ClockWatch::new();
    let see = |w: &mut ClockWatch, face: Option<&ClockFace>, t: f64| w.see(face.cloned(), Some(t), false, true);
    let mut t = 0.0;
    for face in f.iter().take(3) {
        // running: a new face every second
        assert!(!see(&mut w, Some(face), t));
        t += 1.0;
    }
    let last = &f[2];
    while t < 7.0 {
        // stopped (seen 4 times a second)
        see(&mut w, Some(last), t);
        t += 0.25;
    }
    assert!(!see(&mut w, Some(last), 6.5));
    assert!(see(&mut w, Some(last), 7.1)); // 5 s since it last changed (2.0)
    assert!(see(&mut w, None, 8.0)); // (the spike icon, Tab...: stays paused)
    assert!(see(&mut w, Some(last), 20.0));
    assert!(see(&mut w, Some(&f[3]), 21.0)); // ticks again...
    assert!(see(&mut w, Some(&f[4]), 22.0));
    assert!(!see(&mut w, Some(&f[5]), 23.0)); // ...for 2 s: over
}

#[test]
fn one_stray_change_doesnt_end_it() {
    let f = faces();
    let mut w = ClockWatch::new();
    let mut see = |i: usize, t: f64| w.see(Some(f[i].clone()), Some(t), false, true);
    see(0, 0.0);
    assert!(see(0, 5.5));
    see(1, 10.0); // one change, then still again
    assert!(see(1, 12.0));
    assert!(see(2, 16.0)); // (too long after the last: starts counting again)
    assert!(see(3, 17.0));
    assert!(!see(4, 18.0));
}

#[test]
fn a_timeout_isnt_a_tech_pause() {
    let f = faces();
    let mut w = ClockWatch::new();
    w.see(Some(f[0].clone()), Some(0.0), false, true);
    for t in 1..60 {
        assert!(!w.see(Some(f[0].clone()), Some(t as f64), true, true));
    }
}

#[test]
fn only_in_the_buy_phase() {
    let f = faces();
    let mut w = ClockWatch::new();
    for t in 0..30 {
        assert!(!w.see(Some(f[0].clone()), Some(t as f64), false, false));
    }
    // paused in the buy phase, then the round starts: over
    let mut w = ClockWatch::new();
    w.see(Some(f[0].clone()), Some(0.0), false, true);
    assert!(w.see(Some(f[0].clone()), Some(6.0), false, true));
    assert!(w.see(Some(f[0].clone()), Some(7.0), false, false)); // (one read without the banner: crossed)
    assert!(w.see(Some(f[0].clone()), Some(8.0), false, true));
    w.see(Some(f[1].clone()), Some(9.0), false, false);
    assert!(!w.see(Some(f[1].clone()), Some(10.0), false, false));
}
