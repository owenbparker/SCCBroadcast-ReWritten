//! Ported from apps/valhud/tests/test_end_stats.py: the reader's tests
//! (READY ults, nothing read off a board under the timeout banner, the
//! round history's rules, the end-of-match summary screen). Not here:
//! test_merge_fills_it_without_the_agent (game.merge) and SummaryAppTests
//! (HudApp.summary_reading): the HUD server's.
mod common;
use common::*;
use scc_valreader::reader::{self, Agents, Frame};
use serde_json::{json, Value};

fn read(name: &str) -> Value {
    reader::read_frame(&Frame::new(fixture(name)), None, &Agents::new(), None).unwrap()
}

#[test]
fn ult_ready_on_a_real_board() {
    let f = Frame::new(fixture("tab_scoreboard_ult_ready.webp"));
    assert!(reader::scoreboard_open(&f));
    let mut ready = vec![];
    for side in [L, R] {
        for r in 0..5 {
            if reader::ult_ready(&reader::row_cell(&f, side, r, "ult", 3)) {
                ready.push((side, r));
            }
        }
    }
    assert_eq!(ready, vec![(L, 0)]); // carley's READY; "7 / 8" and the rest aren't
}

#[test]
fn ult_numbers_are_never_ready() {
    for name in ["tab_scoreboard.png", "tab_scoreboard_regen.jpg", "tab_scoreboard_rifles.png"] {
        let f = Frame::new(fixture(name));
        reader::scoreboard_open(&f);
        for side in [L, R] {
            for r in 0..5 {
                assert!(!reader::ult_ready(&reader::row_cell(&f, side, r, "ult", 3)), "{name} {side:?} {r}");
            }
        }
    }
}

#[test]
fn ult_ready_fills_the_ult() {
    let update = read("tab_scoreboard_ult_ready.webp");
    let full: Vec<&Value> = update["players"].as_array().unwrap().iter().filter(|p| p.get("ult_ready") == Some(&json!(true))).collect();
    assert_eq!(full.len(), 1);
    let p = full[0];
    if p.get("agent").is_some_and(scc_valreader::truthy) {
        assert_eq!(p["ult_points"], p["ult_max"]);
    }
}

#[test]
fn a_changed_ult_needs_two_reads() {
    let (r, _tmp) = quiet_reader();
    let offer = |p: Value| -> (Value, Value) {
        let mut player = json!({"team": "left", "slot": 1});
        for (k, v) in p.as_object().unwrap() {
            player[k] = v.clone();
        }
        let mut u = json!({"players": [player]});
        r.steady_ults(&mut u);
        let p = &u["players"][0];
        (p.get("ult_points").cloned().unwrap_or(Value::Null), p.get("ult_ready").cloned().unwrap_or(Value::Null))
    };
    let n = Value::Null;
    assert_eq!(offer(json!({"ult_points": 6, "ult_max": 8})), (json!(6), n.clone())); // first reading counts
    assert_eq!(offer(json!({"ult_points": 8, "ult_max": 8})), (n.clone(), n.clone())); // one misread: held
    assert_eq!(offer(json!({"ult_points": 6, "ult_max": 8})), (json!(6), n.clone()));
    assert_eq!(offer(json!({"ult_points": 7, "ult_max": 8})), (n.clone(), n.clone()));
    assert_eq!(offer(json!({"ult_points": 7, "ult_max": 8})), (json!(7), n.clone())); // read twice: counts
    assert_eq!(offer(json!({"ult_ready": true})), (n.clone(), n.clone()));
    assert_eq!(offer(json!({"ult_ready": true})), (n.clone(), json!(true)));
}

#[test]
fn nothing_read_off_a_board_under_the_banner() {
    // (round 6 of owen's Lotus recording: the board under TIMEOUT ACTIVE,
    // its round history under the countdown bar)
    let update = read("timeout/active_tab_open_board_covered.webp");
    assert!(scc_valreader::truthy(&update["match"]["timeout"]));
    assert!(scc_valreader::truthy(&update["match"]["scoreboard_open"]));
    assert!(update["match"].get("rounds").is_none());
    for p in update["players"].as_array().unwrap() {
        for k in ["kills", "deaths", "assists", "ult_points", "ult_ready", "credits", "name"] {
            assert!(p.get(k).is_none(), "{k} in {p}");
        }
    }
}

fn rounds(n: usize, kind: &str) -> Value {
    json!((0..n).map(|_| json!({"winner": "left", "win_type": kind})).collect::<Vec<_>>())
}

#[test]
fn round_history_only_grows() {
    let (r, _tmp) = quiet_reader();
    r.main.lock().set_score(Some((5, 0)));
    let offer = |rs: Value| -> Option<usize> {
        let mut u = json!({"match": {"rounds": rs}});
        r.steady_rounds(&mut u);
        u["match"].get("rounds").map(|v| v.as_array().unwrap().len())
    };
    assert_eq!(offer(rounds(5, "Elimination")), Some(5));
    assert_eq!(offer(rounds(2, "Elimination")), Some(5)); // half covered (the timeout's bar): the five stay
    assert_eq!(offer(rounds(0, "Elimination")), Some(5));
    assert_eq!(r.main.lock().health.held_of("rounds"), 2); // (each different reading counted once)
    r.main.lock().set_score(Some((6, 0)));
    assert_eq!(offer(rounds(6, "Elimination")), Some(6)); // the next round on
    assert_eq!(offer(rounds(9, "Elimination")), Some(6)); // never more than played
}

#[test]
fn a_misread_round_is_put_right_on_the_third_read() {
    let (r, _tmp) = quiet_reader();
    r.main.lock().set_score(Some((3, 0)));
    let mut fixed = rounds(2, "Elimination");
    fixed.as_array_mut().unwrap().extend(rounds(1, "Deactivation").as_array().unwrap().clone());
    r.steady_rounds(&mut json!({"match": {"rounds": rounds(3, "Elimination")}}));
    for want in ["Elimination", "Elimination", "Deactivation"] {
        let mut u = json!({"match": {"rounds": fixed.clone()}});
        r.steady_rounds(&mut u);
        assert_eq!(u["match"]["rounds"][2]["win_type"], want);
    }
}

#[test]
fn new_map_starts_it_again() {
    let (r, _tmp) = quiet_reader();
    r.main.lock().set_score(Some((12, 10)));
    r.steady_rounds(&mut json!({"match": {"rounds": rounds(22, "Elimination")}}));
    r.main.lock().set_score(Some((1, 0)));
    let mut u = json!({"match": {"rounds": rounds(1, "Elimination")}});
    r.steady_rounds(&mut u);
    assert_eq!(u["match"]["rounds"].as_array().unwrap().len(), 1);
}

#[test]
fn summary_found_on_the_summary_only() {
    for name in ["summary/defeat_lotus.webp", "summary/defeat_summit_hover.webp"] {
        let f = Frame::new(fixture(name));
        assert!(reader::summary_open(&f), "{name}");
        assert!(!reader::in_match(&f, None), "{name}");
    }
    for name in ["tab_scoreboard.png", "tab_scoreboard_ult_ready.webp", "timeout/no_timeout_tab.webp", "kill_feed_bar.png"] {
        assert!(!reader::summary_open(&Frame::new(fixture(name))), "{name}");
    }
}

#[test]
fn summary_kda_split_at_the_slashes() {
    let want = [
        ("defeat_lotus.webp", ["18/11/5", "15/8/3", "13/9/5", "13/14/1", "12/6/5", "11/5/6", "9/14/3", "8/13/5", "5/14/8", "4/14/3"]),
        ("defeat_summit_hover.webp", ["22/1/4", "19/7/1", "13/6/5", "10/16/1", "9/7/5", "7/13/5", "5/13/3", "5/13/2", "4/7/4", "1/13/2"]),
    ];
    let (c0, c1) = reader::summary_col("kda");
    for (name, rows) in want {
        let f = Frame::new(fixture(&format!("summary/{name}")));
        for (i, kda) in rows.iter().enumerate() {
            let y = reader::SUMMARY_ROW0 + reader::SUMMARY_ROW_H * i as i64;
            for level in [150u8, 115] {
                let cell = reader::ink(&f.crop(c0, y + 6, c1, y + reader::SUMMARY_ROW_H - 6), 2, level);
                let nums = reader::kda_numbers(&cell).unwrap_or_else(|| panic!("{name} {i}"));
                let wide: Vec<bool> = nums.iter().map(|n| n.width > 22).collect();
                let want: Vec<bool> = kda.split('/').map(|x| x.len() == 2).collect();
                assert_eq!(wide, want, "{name} {i} {level}");
            }
        }
    }
}
