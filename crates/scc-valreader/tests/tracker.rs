//! Ported from apps/valhud/tests/test_tracker.py: the new reader's rules
//! (tracker.rs): score, sides, players.
mod common;
use common::*;
use scc_valreader::reader::Side;
use scc_valreader::tracker::{ScoreKeeper, SideKeeper, Tracker};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn roster() -> Vec<Value> {
    vec![
        json!({"puuid": "r1", "name": "TenZ", "team": "Red", "agent": "Jett"}),
        json!({"puuid": "r2", "name": "Zekken", "team": "Red", "agent": "Omen"}),
        json!({"puuid": "b1", "name": "Derke", "team": "Blue", "agent": "Sova"}),
        json!({"puuid": "b2", "name": "Boaster", "team": "Blue", "agent": "Omen"}), // (Omen on both: fine)
    ]
}

fn frame(score: Option<(i64, i64)>, names: &[((Side, i64), &str)], rounds: Option<Value>) -> Value {
    let (left, right) = (["Sova", "Omen"], ["Jett", "Omen"]);
    let (mut players, mut seen) = (vec![], vec![]);
    for (side, agents) in [(L, left), (R, right)] {
        for (i, a) in agents.iter().enumerate() {
            let slot = i as i64 + 1;
            let mut p = json!({"team": side.as_str(), "slot": slot, "alive": true});
            if let Some((_, n)) = names.iter().find(|(s, _)| *s == (side, slot)) {
                p["name"] = json!(n);
            }
            players.push(p);
            seen.push(json!([side.as_str(), slot, a]));
        }
    }
    let mut m = json!({});
    if let Some((l, r)) = score {
        m["score"] = json!({"left": l, "right": r});
    }
    if let Some(r) = rounds {
        m["rounds"] = r;
    }
    json!({"source": "screen", "match": m, "players": players, "seen_agents": seen})
}

fn feed(k: &mut ScoreKeeper, reads: &[(i64, i64)], t0: f64) -> Option<(i64, i64)> {
    let mut out = None;
    for (i, s) in reads.iter().enumerate() {
        out = k.offer(s.0, s.1, Some(t0 + i as f64 * 0.5), None, None);
    }
    out
}

#[test]
fn round_won_counts_at_the_second_read() {
    let mut k = ScoreKeeper::default();
    assert_eq!(feed(&mut k, &[(5, 4), (5, 4)], 0.0), Some((5, 4)));
    assert_eq!(k.offer(6, 4, Some(2.0), None, None), Some((5, 4)));
    assert_eq!(k.offer(6, 4, Some(2.5), None, None), Some((6, 4)));
}

#[test]
fn misread_doesnt_get_through() {
    let mut k = ScoreKeeper::default();
    feed(&mut k, &[(12, 11), (12, 11)], 0.0);
    // "12-11" read as "1-1" a few times, then right again
    let mut reads = vec![(1, 1); 5];
    reads.push((12, 11));
    assert_eq!(feed(&mut k, &reads, 5.0), Some((12, 11)));
    assert_eq!(feed(&mut k, &[(1, 0), (10, 11), (12, 1)], 10.0), Some((12, 11)));
    assert!(k.rejected >= 3);
}

#[test]
fn new_map_after_agent_select() {
    let mut k = ScoreKeeper::default();
    feed(&mut k, &[(13, 9), (13, 9)], 0.0);
    assert_eq!(feed(&mut k, &[(0, 0), (0, 0)], 5.0), Some((13, 9))); // (no agent select seen)
    k.agent_select();
    assert_eq!(feed(&mut k, &[(0, 0), (0, 0)], 10.0), Some((0, 0)));
}

#[test]
fn a_real_jump_still_gets_through_slowly() {
    let mut k = ScoreKeeper::default();
    feed(&mut k, &[(3, 3), (3, 3)], 0.0);
    assert_eq!(feed(&mut k, &[(5, 3); 11], 2.0), Some((3, 3)));
    assert_eq!(k.offer(5, 3, Some(8.0), None, None), Some((5, 3)));
}

#[test]
fn elimination_and_round_history() {
    let mut k = ScoreKeeper::default();
    feed(&mut k, &[(2, 2), (2, 2)], 0.0);
    assert_eq!(k.offer(3, 2, Some(2.0), None, Some(R)), Some((3, 2))); // (right all dead: left won)
    assert_eq!(k.offer(3, 4, Some(3.0), Some((3, 4)), None), Some((3, 4))); // (odd, but the history agrees)
}

#[test]
fn gap_starts_afresh() {
    let mut k = ScoreKeeper::default();
    feed(&mut k, &[(2, 2), (2, 2)], 0.0);
    assert_eq!(feed(&mut k, &[(7, 5), (7, 5)], 500.0), Some((7, 5)));
}

#[test]
fn sides_from_agents() {
    let mut s = SideKeeper::default();
    let top: BTreeMap<(Side, i64), String> =
        [((L, 1), "Sova"), ((L, 2), "Omen"), ((R, 1), "Jett")].into_iter().map(|(k, v)| (k, v.to_string())).collect();
    for _ in 0..3 {
        s.observe(&top, &roster());
    }
    assert_eq!((s.team_of(L), s.team_of(R)), (Some("Blue"), Some("Red")));
}

#[test]
fn mirror_comp_stays_unknown() {
    let mut s = SideKeeper::default();
    let roster = vec![json!({"team": "Red", "agent": "Jett"}), json!({"team": "Blue", "agent": "Jett"})];
    let top: BTreeMap<(Side, i64), String> = [((L, 1), "Jett".to_string())].into_iter().collect();
    for _ in 0..5 {
        s.observe(&top, &roster);
    }
    assert_eq!(s.left, None);
}

#[test]
fn names_come_from_the_roster_by_agent() {
    let mut t = Tracker::new();
    t.riot_roster(&roster());
    for i in 0..6 {
        // (agents steady after 3 reads, then sides after 3 more)
        t.observe(&frame(Some((0, 0)), &[((L, 1), "Derk"), ((R, 2), "Zek")], None), Some(i as f64));
    }
    let v = t.view();
    let by = |side: &str, slot: i64| v["players"].as_array().unwrap().iter().find(|p| p["team"] == side && p["slot"] == slot).unwrap().clone();
    assert_eq!(by("left", 1)["name"], "Derke"); // (Riot ID beats the cut-off OCR name)
    assert_eq!(by("left", 2)["name"], "Boaster"); // (Omen on the left = Blue's Omen)
    assert_eq!(by("right", 2)["name"], "Zekken");
    assert_eq!(v["match"]["score"], json!({"left": 0, "right": 0}));
    assert_eq!(v["match"]["left_team"], "Blue");
}

#[test]
fn without_the_roster_names_need_two_reads() {
    let mut t = Tracker::new();
    t.observe(&frame(Some((0, 0)), &[((L, 1), "chr")], None), Some(0.0));
    t.observe(&frame(Some((0, 0)), &[((L, 1), "chronicle")], None), Some(1.0));
    assert!(t.view()["players"][0].get("name").is_none());
    t.observe(&frame(Some((0, 0)), &[((L, 1), "chronicle")], None), Some(2.0));
    assert_eq!(t.view()["players"][0]["name"], "chronicle");
}

#[test]
fn agent_select_starts_a_new_map() {
    let mut t = Tracker::new();
    t.riot_roster(&roster());
    for i in 0..3 {
        t.observe(&frame(Some((13, 7)), &[], None), Some(i as f64));
    }
    t.agent_select();
    assert!(t.agents.is_empty());
    for i in 0..3 {
        t.observe(&frame(Some((0, 0)), &[], None), Some(10.0 + i as f64));
    }
    assert_eq!(t.view()["match"]["score"], json!({"left": 0, "right": 0}));
}

#[test]
fn round_history_settles_the_score() {
    let mut t = Tracker::new();
    t.observe(&frame(Some((1, 1)), &[], None), Some(0.0));
    t.observe(&frame(Some((1, 1)), &[], None), Some(1.0));
    let rounds = json!([{"winner": "left"}, {"winner": "right"}, {"winner": "right"}]);
    t.observe(&frame(Some((1, 2)), &[], Some(rounds)), Some(2.0));
    assert_eq!(t.view()["match"]["score"], json!({"left": 1, "right": 2}));
}
