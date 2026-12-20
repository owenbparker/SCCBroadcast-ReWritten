//! Port of apps/valhud/valhud/game.py: the VALORANT game state the HUD
//! draws, and the flat fields for vMix.
//!
//! A state is a JSON object (the Python dict, key for key):
//!
//! ```text
//! {"connected": bool,
//!  "match": {"map", "round", "phase", "timer", "score": {"left", "right"},
//!            "attackers", "spike": {"state", "timer", "carrier"},
//!            "round_winner", "win_type", "rounds": [...], "observed"},
//!  "players": [10 players: left team slots 1-5, then right team slots 1-5]}
//! ```
//!
//! Live data arrives as partial updates (see [`merge`]). The agent and
//! weapon tables are the reader's (`scc_valreader::game`).

use scc_core::pyjson::truthy;
use scc_core::util::get;
use serde_json::{json, Map, Value};

pub use scc_valreader::game::{agent_name, weapon_name, AGENTS, ULT_MAX, WEAPONS};

pub const SIDES: [&str; 2] = ["left", "right"];

pub fn ult_max(agent: &str) -> Option<i64> {
    scc_valreader::game::ult_max(agent)
}

pub fn weapon_price(name: &str) -> Option<i64> {
    WEAPONS.iter().find(|(w, _)| *w == name).map(|(_, p)| *p)
}

/// `agent_name(text)` of any JSON value (`str(text or "")`).
pub fn agent_name_v(v: &Value) -> String {
    agent_name(&scc_core::util::s(v))
}

/// `SEATS_2V2`: a 2v2 on the spectator top bar sits in the left team's seats
/// 4 and 5 and the right team's 1 and 2; the HUD shows them as 1 and 2.
pub fn seat_2v2(team: &str, slot: i64) -> Option<i64> {
    match (team, slot) {
        ("left", 4) | ("right", 1) => Some(1),
        ("left", 5) | ("right", 2) => Some(2),
        _ => None,
    }
}

fn seat_of(p: &Value) -> Option<i64> {
    let team = p.get("team")?.as_str()?;
    let slot = p.get("slot")?;
    // (Python dict keys: 4 and 4.0 and True are the same key; a slot is an int)
    let slot = if slot.is_boolean() { slot.as_bool().map(|b| b as i64)? } else { slot.as_f64().filter(|f| f.fract() == 0.0)? as i64 };
    seat_2v2(team, slot)
}

/// `two_a_side(update)`: a screen reading (seats as on the top bar) with a
/// 2v2's seats moved to players 1 and 2 of each team, the empty seats left out.
pub fn two_a_side(update: &Value) -> Value {
    let mut out = update.clone();
    if let Some(players) = update.get("players").and_then(Value::as_array) {
        let moved: Vec<Value> = players
            .iter()
            .filter(|p| p.is_object())
            .filter_map(|p| {
                let s = seat_of(p)?;
                let mut q = p.clone();
                q["slot"] = json!(s);
                Some(q)
            })
            .collect();
        out["players"] = Value::Array(moved);
    }
    let spike = update.get("match").and_then(|m| m.get("spike"));
    if let Some(spike) = spike.filter(|s| s.is_object()) {
        if truthy(get(spike, "carrier")) {
            let carrier = &spike["carrier"];
            let seat = match carrier.as_array() {
                Some(a) if a.len() == 2 => seat_of(&json!({"team": a[0], "slot": a[1]})),
                _ => None,
            };
            let mut m = update["match"].clone();
            let mut sp = spike.clone();
            sp["carrier"] = match seat {
                Some(s) => json!([carrier[0], s]),
                None => Value::Null,
            };
            m["spike"] = sp;
            out["match"] = m;
        }
    }
    out
}

fn num(v: &Value) -> i64 {
    // (`x or 0` then compared or added: numbers as they are)
    match v {
        Value::Number(n) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64),
        Value::Bool(b) => *b as i64,
        _ => 0,
    }
}

/// `int(v or 0)`.
pub fn int0(v: &Value) -> i64 {
    match v {
        Value::Null => 0,
        other => scc_core::util::int(other, 0),
    }
}

/// `round_won(state, update)`: the update with this round added to the round
/// history (and as the round's winner) when its score is one round on from
/// the state's. How it was won is told from the spike and who's left.
pub fn round_won(state: &Value, update: &Value) -> Value {
    let m = get(state, "match");
    let Some(new) = update.get("match").and_then(|m| m.get("score")).filter(|s| s.is_object()) else {
        return update.clone();
    };
    if update["match"].get("rounds").is_some() {
        return update.clone();
    }
    let old = get(m, "score");
    let rounds: Vec<Value> = get(m, "rounds").as_array().cloned().unwrap_or_default();
    let up: Vec<&str> = SIDES.iter().copied().filter(|s| num(get(new, s)) == num(get(old, s)) + 1).collect();
    let others: Vec<&str> =
        SIDES.iter().copied().filter(|s| !up.contains(s) && num(get(new, s)) == num(get(old, s))).collect();
    let played: i64 = SIDES.iter().map(|s| num(get(old, s))).sum();
    if up.len() != 1 || others.len() != 1 || rounds.len() as i64 != played {
        return update.clone();
    }
    let winner = up[0];
    let mut spike = get(get(m, "spike"), "state").as_str().unwrap_or("").to_string();
    if !matches!(spike.as_str(), "planted" | "defused" | "detonated") {
        let pr = get(m, "planted_round");
        let target = SIDES.iter().map(|s| int0(get(old, s))).sum::<i64>() + 1;
        if pr.as_f64() == Some(target as f64) {
            spike = "planted".into(); // (this round's plant: the icon's gone now)
        }
    }
    let attackers = get(m, "attackers").as_str().filter(|s| !s.is_empty()).unwrap_or("left");
    let players = get(state, "players").as_array().cloned().unwrap_or_default();
    let seated: Vec<&Value> = players.iter().filter(|p| truthy(get(p, "agent")) || truthy(get(p, "name"))).collect();
    let alive = |side: &str| seated.iter().filter(|p| get(p, "team") == side && truthy(get(p, "alive"))).count();
    let known = seated.iter().any(|p| !truthy(get(p, "alive")));
    let loser = if winner == "left" { "right" } else { "left" };
    let how = if matches!(spike.as_str(), "planted" | "defused" | "detonated") {
        if winner != attackers {
            "Deactivation"
        } else if spike != "detonated" && known && alive(loser) == 0 {
            "Elimination"
        } else {
            "Detonation"
        }
    } else if winner != attackers && known && alive(loser) > 0 {
        "Time"
    } else {
        "Elimination"
    };
    let mut out = update.clone();
    let mut mm = update["match"].clone();
    let mut rs = rounds;
    rs.push(json!({"winner": winner, "win_type": how}));
    mm["rounds"] = Value::Array(rs);
    mm["round_winner"] = json!(winner);
    mm["win_type"] = json!(how);
    out["match"] = mm;
    out
}

pub fn empty_player(team: &str, slot: i64) -> Value {
    json!({"team": team, "slot": slot, "name": "", "agent": "", "alive": true, "health": 100, "shield": 0,
           "regen_shield": false, "credits": 800, "weapon": "Classic", "kills": 0, "deaths": 0, "assists": 0,
           "ult_points": 0, "ult_max": 7, "abilities": {"C": [0, 1], "Q": [0, 1], "E": [0, 1]}, "spike": false})
}

pub fn empty_state() -> Value {
    let players: Vec<Value> = SIDES.iter().flat_map(|t| (1..=5).map(move |s| empty_player(t, s))).collect();
    json!({"connected": false,
           "match": {"map": "", "round": 0, "phase": "", "timer": 0, "score": {"left": 0, "right": 0},
                     "attackers": "left", "spike": {"state": "", "timer": 0, "carrier": null},
                     "round_winner": "", "win_type": "", "rounds": [],
                     "observed": null},
           "players": players})
}

/// `_clamp(v, lo, hi)`: `int(round(float(v)))` clamped, `lo` when it isn't a number.
pub fn clamp(v: &Value, lo: i64, hi: i64) -> i64 {
    let f = match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(*b as i64 as f64),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    match f {
        Some(f) if f.is_finite() => {
            // (Python's round: half to even)
            let r = f.round_ties_even() as i64;
            r.clamp(lo, hi)
        }
        _ => lo,
    }
}

fn is_slot(v: &Value) -> Option<i64> {
    // `isinstance(slot, int) and 1 <= slot <= 5` (True is an int in Python)
    match v {
        Value::Bool(b) => Some(*b as i64),
        Value::Number(n) if n.is_i64() || n.is_u64() => n.as_i64(),
        _ => None,
    }
    .filter(|s| (1..=5).contains(s))
}

fn in_range_1_5(v: &Value) -> bool {
    // `slot in range(1, 6)`: 3.0 is in it, True is 1
    match v {
        Value::Bool(_) => true,
        Value::Number(n) => n.as_f64().map(|f| f.fract() == 0.0 && (1.0..=5.0).contains(&f)).unwrap_or(false),
        _ => false,
    }
}

/// `merge(state, update)`: a partial update applied to a state (a new state).
/// An update looks like {"match": {...}, "players": [{"team", "slot", ...}]}.
/// Unknown keys are ignored.
pub fn merge(state: &Value, update: &Value) -> Value {
    let mut out = state.clone();
    merge_in(&mut out, update);
    out
}

/// In-place [`merge`].
pub fn merge_in(out: &mut Value, update: &Value) {
    let empty = json!({});
    let m = update.get("match").filter(|m| truthy(m)).unwrap_or(&empty);
    if let Some(o) = m.get("observed") {
        if o.is_null() {
            out["match"]["observed"] = Value::Null;
        } else if o.is_object() && matches!(get(o, "team").as_str(), Some("left" | "right")) && in_range_1_5(get(o, "slot")) {
            if truthy(o) {
                out["match"]["observed"] = json!({"team": o["team"], "slot": o["slot"]});
            } else {
                out["match"]["observed"] = Value::Null;
            }
        }
    }
    let was = out["match"].get("phase").cloned().unwrap_or(Value::Null);
    for key in ["map", "round", "phase", "timer", "attackers", "round_winner", "win_type", "rounds"] {
        if let Some(v) = m.get(key) {
            out["match"][key] = v.clone();
        }
    }
    // The last round's winner stays up through the buy phase, and goes when
    // the next round's under way.
    if m.get("phase").and_then(Value::as_str) == Some("combat") && was.as_str() == Some("buy") && m.get("round_winner").is_none() {
        out["match"]["round_winner"] = json!("");
        out["match"]["win_type"] = json!("");
    }
    for key in ["score", "spike"] {
        if let Some(Value::Object(src)) = m.get(key) {
            if let Some(dst) = out["match"].get_mut(key).and_then(Value::as_object_mut) {
                for (k, v) in src {
                    dst.insert(k.clone(), v.clone());
                }
            }
        }
    }
    // The round the spike was last seen planted in.
    if let Some(sp) = m.get("spike").filter(|s| s.is_object()) {
        if matches!(get(sp, "state").as_str(), Some("planted" | "defused" | "detonated")) {
            let total: i64 = out["match"]["score"].as_object().map(|o| o.values().map(int0).sum()).unwrap_or(0);
            out["match"]["planted_round"] = json!(total + 1);
        }
    }
    // Never more rounds of history than have been played.
    let played: i64 = out["match"]["score"].as_object().map(|o| o.values().map(int0).sum()).unwrap_or(0);
    if let Some(rs) = out["match"].get_mut("rounds").and_then(Value::as_array_mut) {
        if rs.len() as i64 > played {
            rs.truncate(played.max(0) as usize);
        }
    }
    let Some(players) = update.get("players").and_then(Value::as_array) else { return };
    for p in players {
        let team = get(p, "team").as_str().unwrap_or("");
        let Some(side_i) = SIDES.iter().position(|s| *s == team) else { continue };
        let Some(slot) = is_slot(get(p, "slot")) else { continue };
        let Some(pmap) = p.as_object() else { continue };
        let target = &mut out["players"][side_i * 5 + slot as usize - 1];
        for (key, value) in pmap {
            if key == "team" || key == "slot" || target.get(key).is_none() {
                continue;
            }
            let value = match key.as_str() {
                "agent" => {
                    let a = agent_name_v(value);
                    if let Some(u) = ult_max(&a) {
                        if !pmap.contains_key("ult_max") {
                            target["ult_max"] = json!(u);
                        }
                    }
                    json!(a)
                }
                "weapon" => json!(weapon_name(&scc_core::util::s(value))),
                "health" => json!(clamp(value, 0, 100)),
                "shield" => {
                    let c = clamp(value, 0, 50);
                    json!(if c >= 50 { 50 } else if c > 0 { 25 } else { 0 })
                }
                "abilities" => {
                    let mut all: Map<String, Value> = target["abilities"].as_object().cloned().unwrap_or_default();
                    if let Some(v) = value.as_object() {
                        for (k, x) in v {
                            all.insert(k.clone(), x.clone());
                        }
                    }
                    let kept: Map<String, Value> = all
                        .into_iter()
                        .filter(|(k, _)| matches!(k.as_str(), "C" | "Q" | "E"))
                        .map(|(k, v)| {
                            let l = match &v {
                                Value::Array(a) => Value::Array(a.clone()),
                                Value::String(s) => Value::Array(s.chars().map(|c| json!(c.to_string())).collect()),
                                Value::Object(o) => Value::Array(o.keys().map(|k| json!(k)).collect()),
                                other => other.clone(),
                            };
                            (k, l)
                        })
                        .collect();
                    Value::Object(kept)
                }
                _ => value.clone(),
            };
            target[key.as_str()] = value;
        }
        if pmap.contains_key("health") && !pmap.contains_key("alive") {
            let h = target["health"].as_i64().unwrap_or(0);
            target["alive"] = json!(h > 0);
        }
        if truthy(get(p, "ult_ready")) && !pmap.contains_key("ult_points") {
            target["ult_points"] = target["ult_max"].clone(); // (READY on the board, agent not known yet)
        }
    }
}

/// `with_overrides(state, cfg)`: names typed in the control panel replace the feed's.
pub fn with_overrides(state: &Value, cfg: &Value) -> Value {
    let mut out = state.clone();
    apply_overrides(&mut out, cfg);
    out
}

pub fn apply_overrides(out: &mut Value, cfg: &Value) {
    let names = get(cfg, "player_names");
    if let Some(ps) = out.get_mut("players").and_then(Value::as_array_mut) {
        for p in ps {
            let team = get(p, "team").as_str().unwrap_or("").to_string();
            let slot = get(p, "slot").as_i64().unwrap_or(0);
            let typed = typed_name(names, &team, slot);
            if !typed.is_empty() {
                p["name"] = json!(typed);
            }
        }
    }
}

/// `own[slot - 1].strip()` of the typed names (cfg["player_names"][team]), "" when none.
pub fn typed_name(names: &Value, team: &str, slot: i64) -> String {
    let typed = names.get(team).and_then(Value::as_array);
    match typed {
        Some(t) if slot >= 1 && slot as usize <= t.len() => scc_core::util::s(&t[slot as usize - 1]).trim().to_string(),
        _ => String::new(),
    }
}

/// `_norm(text)`: lower case letters and digits only.
pub fn norm(text: &str) -> String {
    text.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

pub fn norm_v(v: &Value) -> String {
    norm(&scc_core::util::s(v))
}

/// `observed_player(state, text)`: {"team", "slot"} of the player whose name
/// is in `text` (what the observer client read by the spectated player's
/// health), or None. Close spellings count.
pub fn observed_player(state: &Value, text: &str) -> Option<(String, i64)> {
    let words: Vec<String> = text
        .split(|c: char| c.is_whitespace() || c == '/' || c == '|')
        .map(norm)
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        return None;
    }
    let joined: String = words.concat();
    let mut best: Option<&Value> = None;
    let mut best_score = 0.0f64;
    for p in get(state, "players").as_array().into_iter().flatten() {
        let name = norm_v(get(p, "name"));
        if name.chars().count() < 2 {
            continue;
        }
        let score = if joined.contains(&name) && (name.chars().count() >= 3 || words.contains(&name)) {
            1.0 + name.chars().count() as f64 / 100.0
        } else {
            let raw = scc_core::util::s(get(p, "name"));
            let parts: Vec<String> = raw.split_whitespace().map(norm).collect();
            let k = parts.len().max(1);
            (0..words.len())
                .map(|i| {
                    let run: String = words[i..(i + k).min(words.len())].concat();
                    scc_valreader::difflib::ratio(&name, &run)
                })
                .fold(0.0f64, f64::max)
        };
        if score > best_score {
            best = Some(p);
            best_score = score;
        }
    }
    let b = best?;
    if best_score < 0.8 {
        return None;
    }
    Some((get(b, "team").as_str().unwrap_or("").to_string(), get(b, "slot").as_i64().unwrap_or(0)))
}

/// `observed_by_agent(state, agent, side)`: the player on that agent
/// ("attackers" / "defenders" says which team when both have one).
pub fn observed_by_agent(state: &Value, agent: Option<&str>, side: Option<&str>) -> Option<(String, i64)> {
    let agent = agent.filter(|a| !a.is_empty()).map(agent_name).unwrap_or_default();
    if agent.is_empty() {
        return None;
    }
    let attackers = get(get(state, "match"), "attackers").as_str().filter(|s| !s.is_empty()).unwrap_or("left");
    let defenders = if attackers == "left" { "right" } else { "left" };
    let team = match side {
        Some("attackers") => Some(attackers),
        Some("defenders") => Some(defenders),
        _ => None,
    };
    let found: Vec<&Value> = get(state, "players")
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| get(p, "agent").as_str() == Some(agent.as_str()) && team.map(|t| get(p, "team") == t).unwrap_or(true))
        .collect();
    if found.len() == 1 {
        Some((get(found[0], "team").as_str().unwrap_or("").to_string(), get(found[0], "slot").as_i64().unwrap_or(0)))
    } else {
        None
    }
}

fn mmss(secs: &Value) -> String {
    let t = match secs {
        Value::Number(n) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0).trunc() as i64),
        Value::Bool(b) => *b as i64,
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    };
    format!("{}:{:02}", t.div_euclid(60), t.rem_euclid(60))
}

fn upper(v: &Value) -> String {
    scc_core::util::s(v).to_uppercase()
}

/// `fields(state, cfg)`: flat name -> value fields for vMix / GT Title
/// Designer (CSV, JSON, XML).
pub fn fields(state: &Value, cfg: &Value) -> Map<String, Value> {
    let m = get(state, "match");
    let size = if team_size_is_2(cfg) { 2 } else { 5 };
    let empty = vec![];
    let players = get(state, "players").as_array().unwrap_or(&empty);
    let playing: Vec<&Value> = players.iter().filter(|p| get(p, "slot").as_i64().unwrap_or(0) <= size).collect();
    let mut f = Map::new();
    f.insert("CONNECTED".into(), json!(if truthy(get(state, "connected")) { "LIVE" } else { "WAITING" }));
    f.insert("MAP".into(), get(m, "map").clone());
    f.insert("ROUND".into(), get(m, "round").clone());
    f.insert("PHASE".into(), json!(upper(get(m, "phase"))));
    f.insert("TIMER".into(), json!(mmss(get(m, "timer"))));
    f.insert("SPIKE".into(), json!(upper(get(get(m, "spike"), "state"))));
    f.insert("ROUND WINNER".into(), json!(upper(get(m, "round_winner"))));
    f.insert("WIN TYPE".into(), get(m, "win_type").clone());
    for side in SIDES {
        let s = side.to_uppercase();
        let team = get(cfg, side);
        f.insert(format!("TEAM {}", s), get(team, "name").clone());
        f.insert(format!("TRI-CODE {}", s), get(team, "tricode").clone());
        f.insert(format!("TEAM LOGO {}", s), get(team, "logo").clone());
        f.insert(format!("SCORE {}", s), get(get(m, "score"), side).clone());
        f.insert(format!("SERIES {}", s), team.get("wins").cloned().unwrap_or(json!(0)));
        f.insert(format!("SIDE {}", s), json!(if get(m, "attackers") == side { "ATK" } else { "DEF" }));
        f.insert(
            format!("ALIVE {}", s),
            json!(playing.iter().filter(|p| get(p, "team") == side && truthy(get(p, "alive"))).count()),
        );
        f.insert(format!("CREDITS {}", s), sum_credits(&playing, side));
        f.insert(format!("TIMEOUTS {}", s), json!(int0(get(get(cfg, "timeouts"), side))));
    }
    // A tactical timeout on now.
    let live = get(m, "timeout");
    let tc = get(cfg, "timeout_call").as_str().filter(|t| SIDES.contains(t));
    let lt = get(live, "team").as_str().filter(|t| SIDES.contains(t));
    let call = tc.or(lt).unwrap_or("");
    let state_s = get(live, "state");
    f.insert(
        "TIMEOUT".into(),
        json!(if call.is_empty() { String::new() } else if truthy(state_s) { upper(state_s) } else { "ACTIVE".into() }),
    );
    f.insert("TIMEOUT SIDE".into(), json!(call.to_uppercase()));
    f.insert("TIMEOUT TEAM".into(), if call.is_empty() { json!("") } else { get(get(cfg, call), "name").clone() });
    f.insert("TIMEOUT TRI-CODE".into(), if call.is_empty() { json!("") } else { get(get(cfg, call), "tricode").clone() });
    let secs = if !call.is_empty() && get(live, "team") == call { live.get("seconds").filter(|v| !v.is_null()) } else { None };
    f.insert("TIMEOUT SECONDS".into(), secs.cloned().unwrap_or(json!("")));
    f.insert("TIMEOUT TIMER".into(), json!(secs.map(mmss).unwrap_or_default()));
    f.insert("TECH PAUSE".into(), json!(if truthy(get(cfg, "tech_pause")) { "1" } else { "" }));
    // The series' maps (MAP 1..5).
    let maps = get(cfg, "maps").as_array().cloned().unwrap_or_default();
    let blank = json!({});
    for n in 1..=5usize {
        let mp = maps.get(n - 1).filter(|x| x.is_object()).unwrap_or(&blank);
        let sc = mp.get("score").filter(|x| x.is_object()).unwrap_or(&blank);
        let win = get(mp, "winner").as_str().filter(|w| SIDES.contains(w)).unwrap_or("");
        f.insert(format!("MAP {} NAME", n), or_blank(get(mp, "name")));
        f.insert(format!("MAP {} SCORE LEFT", n), sc.get("left").filter(|v| !v.is_null()).cloned().unwrap_or(json!("")));
        f.insert(format!("MAP {} SCORE RIGHT", n), sc.get("right").filter(|v| !v.is_null()).cloned().unwrap_or(json!("")));
        let w = if win.is_empty() {
            json!("")
        } else {
            let t = get(cfg, win);
            if truthy(get(t, "tricode")) {
                t["tricode"].clone()
            } else if truthy(get(t, "name")) {
                t["name"].clone()
            } else {
                json!(win.to_uppercase())
            }
        };
        f.insert(format!("MAP {} WINNER", n), w);
    }
    f.insert("CURRENT MAP".into(), json!(int0(get(cfg, "current_map")) + 1));
    for p in players {
        let k = format!("{} P{}", upper(get(p, "team")), get(p, "slot").as_i64().unwrap_or(0));
        let alive = truthy(get(p, "alive"));
        f.insert(format!("{} NAME", k), get(p, "name").clone());
        f.insert(format!("{} AGENT", k), get(p, "agent").clone());
        f.insert(format!("{} ALIVE", k), json!(if alive { "1" } else { "0" }));
        f.insert(format!("{} HP", k), if alive { get(p, "health").clone() } else { json!(0) });
        f.insert(format!("{} SHIELD", k), get(p, "shield").clone());
        let sh = get(p, "shield").as_f64().unwrap_or(0.0);
        let st = if truthy(get(p, "regen_shield")) {
            "REGEN"
        } else if sh >= 50.0 {
            "HEAVY"
        } else if sh > 0.0 {
            "LIGHT"
        } else {
            ""
        };
        f.insert(format!("{} SHIELD TYPE", k), json!(st));
        f.insert(format!("{} CREDITS", k), get(p, "credits").clone());
        f.insert(format!("{} WEAPON", k), get(p, "weapon").clone());
        f.insert(format!("{} K", k), get(p, "kills").clone());
        f.insert(format!("{} D", k), get(p, "deaths").clone());
        f.insert(format!("{} A", k), get(p, "assists").clone());
        f.insert(format!("{} FK", k), p.get("first_kills").cloned().unwrap_or(json!(0)));
        f.insert(
            format!("{} ULT", k),
            json!(format!("{}/{}", scc_core::pyjson::py_str(get(p, "ult_points")), scc_core::pyjson::py_str(get(p, "ult_max")))),
        );
        let agent = scc_core::util::s(get(p, "agent"));
        f.insert(
            format!("{} AGENT IMAGE", k),
            json!(if truthy(get(p, "agent")) { format!("hud/Resources/Agentes/{0}/{0}.png", agent) } else { String::new() }),
        );
    }
    f
}

/// `cfg.get("team_size") == 2`.
pub fn team_size_is_2(cfg: &Value) -> bool {
    get(cfg, "team_size").as_f64() == Some(2.0) && !get(cfg, "team_size").is_boolean()
}

fn or_blank(v: &Value) -> Value {
    if truthy(v) {
        v.clone()
    } else {
        json!("")
    }
}

fn sum_credits(playing: &[&Value], side: &str) -> Value {
    let mut i: i64 = 0;
    let mut f: f64 = 0.0;
    let mut float = false;
    for p in playing.iter().filter(|p| get(p, "team") == side) {
        match get(p, "credits") {
            Value::Number(n) if n.is_f64() => {
                float = true;
                f += n.as_f64().unwrap_or(0.0);
            }
            v => i += num(v),
        }
    }
    if float {
        json!(f + i as f64)
    } else {
        json!(i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_basics() {
        let s = empty_state();
        let s = merge(&s, &json!({"match": {"round": 3, "score": {"left": 2}}, "players": [{"team": "left", "slot": 1, "agent": "jett", "health": 0}]}));
        assert_eq!(s["match"]["round"], 3);
        assert_eq!(s["match"]["score"], json!({"left": 2, "right": 0}));
        assert_eq!(s["players"][0]["agent"], "Jett");
        assert_eq!(s["players"][0]["ult_max"], 8);
        assert_eq!(s["players"][0]["alive"], false);
    }

    #[test]
    fn clamp_rounds_half_even() {
        assert_eq!(clamp(&json!(2.5), 0, 100), 2);
        assert_eq!(clamp(&json!("x"), 0, 100), 0);
        assert_eq!(clamp(&json!(170), 0, 100), 100);
    }
}
