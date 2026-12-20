//! Port of apps/valhud/valhud/replay.py: replay report: how well the reader
//! read a recorded match, checked against Riot's own record of it (the
//! answer key, [`crate::answerkey`]).
//!
//! For each recording with a match-details.json it scores the readings the
//! HUD got live (events.jsonl): did the score show every real score, and
//! nothing else; were each player's kills / deaths / assists right after
//! each round; were the names right. Later readers are scored the same way
//! by replaying the recording's frames through them (`score_readings` takes
//! any list of readings). `examples/replay.rs` is `python -m valhud.replay`.

use crate::answerkey::AnswerKey;
use scc_core::pyjson::{py_str, truthy};
use scc_valreader::tracker::Tracker;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::Path;

/// Seconds after a round's score shows that its K/D/A are checked.
pub const SETTLE: f64 = 3.0;

pub type Readings = Vec<(f64, Value)>;

fn f_of(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn i_of(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64),
        Value::String(s) => s.trim().parse().unwrap_or(0),
        Value::Bool(b) => *b as i64,
        _ => 0,
    }
}

/// `[(t, kind, data)]` from a recording's events.jsonl.
pub fn load_events(folder: &Path) -> Vec<(f64, String, Value)> {
    let Ok(text) = std::fs::read_to_string(folder.join("events.jsonl")) else { return vec![] };
    let mut out = Vec::new();
    for line in text.lines() {
        let Ok(e) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(d) = e.get("data").filter(|d| d.is_object()) {
            let t = e.get("t").filter(|v| truthy(v));
            out.push((f_of(t), e.get("kind").and_then(Value::as_str).unwrap_or("").to_string(), d.clone()));
        }
    }
    out
}

/// `[(t, update)]`: what the HUD got live ("reading", screen readings
/// only), or what the new reader would have shown ("shadow").
pub fn load_readings(folder: &Path, kind: &str) -> Readings {
    load_events(folder)
        .into_iter()
        .filter(|(_, k, d)| {
            k == kind && (kind != "reading" || matches!(d.get("source"), None | Some(Value::Null)) || d.get("source") == Some(&json!("screen")))
        })
        .map(|(t, _, d)| (t, d))
        .collect()
}

/// `[(t, update)]` from each frame's own reading, before any steadying:
/// "ocr" its text recognition's score, "shape" its digits by shape.
pub fn raw_readings(folder: &Path, how: &str) -> Readings {
    let mut out = Vec::new();
    for (t, kind, d) in load_events(folder) {
        if kind != "obs" {
            continue;
        }
        let mut m: Map<String, Value> = d.get("match").and_then(Value::as_object).cloned().unwrap_or_default();
        let score = m.shift_remove("score_shape");
        let players: Vec<Value> = if how == "shape" {
            m.shift_remove("score");
            if let Some(s) = score.filter(truthy) {
                m.insert("score".into(), s);
            }
            d.get("players")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|p| {
                    let mut p = p.as_object().cloned().unwrap_or_default();
                    match p.get("kda_shape").filter(|v| truthy(v)).cloned() {
                        Some(k) => {
                            p.insert("kills".into(), k[0].clone());
                            p.insert("deaths".into(), k[1].clone());
                            p.insert("assists".into(), k[2].clone());
                        }
                        None => {
                            for x in ["kills", "deaths", "assists"] {
                                p.shift_remove(x);
                            }
                        }
                    }
                    Value::Object(p)
                })
                .collect()
        } else {
            d.get("players").filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default()
        };
        let mut d2 = d.clone();
        d2["match"] = Value::Object(m);
        d2["players"] = Value::Array(players);
        out.push((t, d2));
    }
    out
}

/// The new reader (the tracker, as it is now) run again over the raw
/// readings kept with the recording: `[(t, update)]` it would have shown.
pub fn rerun(folder: &Path) -> Readings {
    let mut tr = Tracker::new();
    let mut out = Vec::new();
    for (t, kind, d) in load_events(folder) {
        if kind == "reading" && d.get("riot_roster").map(Value::is_object).unwrap_or(false) {
            let mut ps = Vec::new();
            for side in ["left", "right"] {
                for q in d["riot_roster"].get(side).and_then(Value::as_array).cloned().unwrap_or_default() {
                    ps.push(json!({"puuid": q.get("puuid"), "name": q.get("name"), "team": q.get("team_id"), "agent": q.get("agent")}));
                }
            }
            tr.riot_roster(&ps);
        } else if kind == "reading" && d.get("agent_select").and_then(|a| a.get("active")).map(truthy).unwrap_or(false) {
            tr.agent_select();
        } else if kind == "obs" {
            tr.observe(&d, Some(t));
            out.push((t, tr.view()));
        }
    }
    out
}

fn norm(name: &Value) -> String {
    let s = if truthy(name) { py_str(name) } else { String::new() };
    s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

fn players_of(u: &Value) -> Vec<Value> {
    u.get("players").filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default()
}

type Seat = (String, Value);

fn seat_of(p: &Value) -> Seat {
    (p.get("team").and_then(Value::as_str).unwrap_or("").to_string(), p.get("slot").cloned().unwrap_or(Value::Null))
}

/// `{"left": "Red"/"Blue", "right": ...}`: the team whose agents the top bar
/// shows on that side (most readings agreeing).
pub fn which_side(readings: &Readings, key: &AnswerKey) -> BTreeMap<String, String> {
    let mut left: Vec<(Seat, String)> = Vec::new();
    for (_, u) in readings {
        for p in players_of(u) {
            let agent = p.get("agent").filter(|v| truthy(v)).map(py_str);
            if let (Some(a), Some("left")) = (agent, p.get("team").and_then(Value::as_str)) {
                let s = seat_of(&p);
                match left.iter_mut().find(|(k, _)| *k == s) {
                    Some(e) => e.1 = a,
                    None => left.push((s, a)),
                }
            }
        }
    }
    let mut l: Vec<String> = left.into_iter().map(|(_, a)| a).collect();
    l.sort();
    let (red, blue) = (key.team_agents("Red"), key.team_agents("Blue"));
    let overlap = |a: &[String], b: &[String]| -> usize {
        let mut set: Vec<&String> = a.iter().collect();
        set.sort();
        set.dedup();
        set.iter().map(|x| a.iter().filter(|y| y == x).count().min(b.iter().filter(|y| y == x).count())).sum()
    };
    let mut out = BTreeMap::new();
    if overlap(&l, &red) >= overlap(&l, &blue) {
        out.insert("left".into(), "Red".into());
        out.insert("right".into(), "Blue".into());
    } else {
        out.insert("left".into(), "Blue".into());
        out.insert("right".into(), "Red".into());
    }
    out
}

/// (side, slot) -> puuid, by agent (agents are unique within a team).
pub fn seat_players(readings: &Readings, key: &AnswerKey, sides: &BTreeMap<String, String>) -> Vec<(Seat, String)> {
    let mut agents: Vec<(Seat, String)> = Vec::new();
    for (_, u) in readings {
        for p in players_of(u) {
            let team = p.get("team").and_then(Value::as_str).unwrap_or("");
            if truthy(p.get("agent").unwrap_or(&Value::Null)) && sides.contains_key(team) {
                let s = seat_of(&p);
                let a = py_str(&p["agent"]);
                match agents.iter_mut().find(|(k, _)| *k == s) {
                    Some(e) => e.1 = a,
                    None => agents.push((s, a)),
                }
            }
        }
    }
    let mut out = Vec::new();
    for (seat, agent) in agents {
        let team = &sides[&seat.0];
        let m: Vec<&String> = key.players.iter().filter(|(_, p)| &p.team == team && p.agent == agent).map(|(k, _)| k).collect();
        if m.len() == 1 {
            out.push((seat, m[0].clone()));
        }
    }
    out
}

/// The report for one list of readings against the key.
pub fn score_readings(readings: &Readings, key: &AnswerKey) -> Value {
    let sides = which_side(readings, key);
    let seats = seat_players(readings, key, &sides);
    let n_rounds = key.rounds.len() as i64;
    let real_lr: Vec<(i64, i64)> = (0..=n_rounds)
        .map(|n| {
            let s = key.score_after(n);
            (s[&sides["left"]], s[&sides["right"]])
        })
        .collect();

    // Score: every score the HUD showed, in order (repeats dropped).
    let mut shown: Vec<(i64, i64)> = Vec::new();
    let mut first_at: Vec<((i64, i64), f64)> = Vec::new();
    for (t, u) in readings {
        let s = u.get("match").filter(|v| truthy(v)).and_then(|m| m.get("score")).cloned().unwrap_or(Value::Null);
        if !truthy(&s) || s.get("left").map(Value::is_null).unwrap_or(true) || s.get("right").map(Value::is_null).unwrap_or(true) {
            continue;
        }
        let v = (i_of(&s["left"]), i_of(&s["right"]));
        if shown.last() != Some(&v) {
            shown.push(v);
        }
        if !first_at.iter().any(|(k, _)| *k == v) {
            first_at.push((v, *t));
        }
    }
    let first = |v: &(i64, i64)| first_at.iter().find(|(k, _)| k == v).map(|(_, t)| *t);
    let wrong: Vec<(i64, i64)> = shown.iter().filter(|v| !real_lr.contains(v)).cloned().collect();
    let rounds_shown = real_lr[1..].iter().filter(|v| first(v).is_some()).count();

    // K/D/A: a few seconds after each round's score first shows.
    let mut latest: Vec<(Seat, [i64; 3])> = Vec::new();
    let mut timeline: Vec<(f64, Vec<(Seat, [i64; 3])>)> = Vec::new();
    for (t, u) in readings {
        for p in players_of(u) {
            let seat = seat_of(&p);
            if ["kills", "deaths", "assists"].iter().all(|k| p.get(*k).map(|v| !v.is_null()).unwrap_or(false)) {
                let k = [i_of(&p["kills"]), i_of(&p["deaths"]), i_of(&p["assists"])];
                match latest.iter_mut().find(|(s, _)| *s == seat) {
                    Some(e) => e.1 = k,
                    None => latest.push((seat, k)),
                }
            }
        }
        timeline.push((*t, latest.clone()));
    }
    let (mut checked, mut right, mut kill_error) = (0i64, 0i64, 0i64);
    let mut per_round = Vec::new();
    for n in 1..=n_rounds {
        let Some(at) = first(&real_lr[n as usize]) else { continue };
        let mut snap: Option<&Vec<(Seat, [i64; 3])>> = None;
        for (t, state) in &timeline {
            if *t > at + SETTLE {
                break;
            }
            snap = Some(state);
        }
        let Some(snap) = snap.filter(|s| !s.is_empty()) else { continue };
        let truth = key.kda_after(n);
        let mut ok = 0;
        for (seat, pid) in &seats {
            if let Some((_, have)) = snap.iter().find(|(s, _)| s == seat) {
                let want = truth.iter().find(|(k, _)| k == pid).map(|(_, v)| *v).unwrap_or([0, 0, 0]);
                checked += 1;
                if *have == want {
                    right += 1;
                    ok += 1;
                }
                kill_error += (have[0] - want[0]).abs();
            }
        }
        per_round.push(json!({"round": n, "players_right": ok, "players": seats.len()}));
    }

    // Names: the last name each seat had.
    let mut names: Vec<(Seat, Value)> = Vec::new();
    for (_, u) in readings {
        for p in players_of(u) {
            if truthy(p.get("name").unwrap_or(&Value::Null)) {
                let s = seat_of(&p);
                match names.iter_mut().find(|(k, _)| *k == s) {
                    Some(e) => e.1 = p["name"].clone(),
                    None => names.push((s, p["name"].clone())),
                }
            }
        }
    }
    let name_right = seats
        .iter()
        .filter(|(seat, pid)| {
            let have = names.iter().find(|(k, _)| k == seat).map(|(_, n)| n.clone()).unwrap_or(Value::Null);
            norm(&have) == norm(&json!(key.player(pid).map(|p| p.name.clone()).unwrap_or_default()))
        })
        .count();
    let wrong_j: Vec<Value> = wrong.iter().take(20).map(|(a, b)| json!([a, b])).collect();
    json!({
        "rounds": n_rounds, "sides": sides, "players_matched": seats.len(),
        "score": {"rounds_shown": rounds_shown, "wrong_scores_shown": wrong.len(), "wrong": wrong_j},
        "kda": {"checked": checked, "right": right, "kill_error": kill_error, "per_round": per_round},
        "names": {"right": name_right, "of": seats.len()},
    })
}

/// kind: "reading" (what the HUD showed live), "shadow" (what the new reader
/// showed live, in shadow mode), "rerun" (the new reader as it is now, run
/// again over the recording), or each frame's own raw reading: "ocr" (text
/// recognition) and "shape" (digits by shape).
pub fn report(folder: &Path, agents: Option<&Map<String, Value>>, kind: &str) -> Value {
    let s = folder.to_string_lossy();
    let trimmed = s.trim_end_matches(['/', '\\']);
    let name = trimmed.rsplit(['/', '\\']).next().unwrap_or("").to_string();
    let details = folder.join("match-details.json");
    if !details.is_file() {
        return json!({"recording": name, "kind": kind, "error": "no match-details.json (no answer key)"});
    }
    let key = match AnswerKey::load(&details, agents) {
        Ok(k) => k,
        Err(e) => return json!({"recording": name, "kind": kind, "error": e.to_string()}),
    };
    let readings = match kind {
        "rerun" => rerun(folder),
        "ocr" | "shape" => raw_readings(folder, kind),
        _ => load_readings(folder, kind),
    };
    let mut out = score_readings(&readings, &key);
    out["recording"] = json!(name);
    out["kind"] = json!(kind);
    out
}

pub fn summary(r: &Value) -> String {
    let kind = r.get("kind").map(py_str).unwrap_or_else(|| "reading".into());
    let rec = py_str(&r["recording"]);
    if truthy(r.get("error").unwrap_or(&Value::Null)) {
        return format!("{} [{}]: {}", rec, kind, py_str(&r["error"]));
    }
    let (s, k, n) = (&r["score"], &r["kda"], &r["names"]);
    let pct = |a: &Value, b: &Value| {
        let (a, b) = (i_of(a), i_of(b));
        if b != 0 {
            format!("{:.0}%", 100.0 * a as f64 / b as f64)
        } else {
            "-".into()
        }
    };
    format!(
        "{} [{}]: score showed {} of {} rounds, {} wrong scores shown; K/D/A right {} ({} kills off in total); names right {} of {}",
        rec,
        kind,
        s["rounds_shown"],
        r["rounds"],
        s["wrong_scores_shown"],
        pct(&k["right"], &k["checked"]),
        k["kill_error"],
        n["right"],
        n["of"]
    )
}
