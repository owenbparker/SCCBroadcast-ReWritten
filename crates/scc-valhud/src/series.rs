//! Port of apps/valhud/valhud/series.py: the series, kept up to date from the
//! match: the maps from Map Bans, who won each map (and by what score), the
//! series score, and when the HUD clears after a map.
//!
//! * A map is won at 13 rounds with a lead of 2. Its score and winner are
//!   kept on the map, and the winner's series score goes up.
//! * A minute after a map's won the in-game HUD clears; the stats stay until
//!   the next map's agent select starts, which also makes the next map the
//!   current one.
//! * Once the Map Bans picks (and decider) are in, they're the series' maps.
//! * A map set by hand on Control > Series & maps ("manual": true) is the
//!   operator's: the reader, Map Bans and agent select leave it as it is.

use crate::game::{self, int0, SIDES};
use crate::mapbans;
use scc_core::log::Log;
use scc_core::pyjson::truthy;
use scc_core::store::JsonStore;
use scc_core::util::{get, now, s};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// Seconds from a map's last round to the HUD clearing.
pub const CLEAR_AFTER: f64 = 60.0;

pub type Seat = (String, i64);

/// `map_winner(score)`: "left" / "right" once a map's won at this score.
pub fn map_winner(left: i64, right: i64) -> Option<&'static str> {
    if left.max(right) >= 13 && (left - right).abs() >= 2 {
        Some(if left > right { "left" } else { "right" })
    } else {
        None
    }
}

fn score_of(v: &Value) -> (i64, i64) {
    (int0(get(v, "left")), int0(get(v, "right")))
}

fn best_of(cfg: &Value) -> i64 {
    let v = get(cfg, "best_of");
    if truthy(v) {
        scc_core::util::int(v, 3)
    } else {
        3
    }
}

/// The picks and the decider, in order.
fn chosen(cfg: &Value) -> Option<Vec<Value>> {
    let bo = best_of(cfg);
    if bo != 1 && bo != 3 {
        return None;
    }
    Some(
        mapbans::steps(cfg, &format!("bo{}", bo))
            .into_iter()
            .filter(|st| matches!(get(st, "action").as_str(), Some("pick" | "decider")))
            .collect(),
    )
}

/// `maps_from_bans(cfg)`: [{"name", "picked_by"}] for the series' maps, from
/// the Map Bans page, or None until they're all chosen.
pub fn maps_from_bans(cfg: &Value) -> Option<Vec<Value>> {
    let ch = chosen(cfg)?;
    if ch.is_empty() || !ch.iter().all(|st| truthy(get(st, "map"))) {
        return None;
    }
    Some(
        ch.iter()
            .map(|st| {
                json!({"name": get(st, "map"),
                       "picked_by": if get(st, "action") == "pick" { get(st, "team").clone() } else { json!("") }})
            })
            .collect(),
    )
}

/// `attack_first_from_bans(cfg, index)`: who attacks first on the series'
/// map `index`, from the side picked for it in Map Bans.
pub fn attack_first_from_bans(cfg: &Value, index: i64) -> Option<&'static str> {
    let ch = chosen(cfg)?;
    let maps = get(cfg, "maps").as_array().cloned().unwrap_or_default();
    if index < 0 || index as usize >= ch.len() || index as usize >= maps.len() {
        return None;
    }
    let st = &ch[index as usize];
    if get(st, "map") != get(&maps[index as usize], "name") {
        return None;
    }
    let side_team = get(st, "side_team").as_str().filter(|t| SIDES.contains(t))?;
    let side = get(st, "side").as_str().filter(|x| matches!(*x, "attack" | "defence"))?;
    let other = if side_team == "left" { "right" } else { "left" };
    Some(if side == "attack" {
        if side_team == "left" {
            "left"
        } else {
            "right"
        }
    } else {
        other
    })
}

/// `_score(value)`: {"left", "right"} as whole numbers 0-99, or None.
pub fn clean_score(value: &Value) -> Result<Value, String> {
    if !value.is_object() {
        return Ok(Value::Null);
    }
    let (l, r) = (get(value, "left"), get(value, "right"));
    let blank = |v: &Value| v.is_null() || v.as_str() == Some("");
    if blank(l) && blank(r) {
        return Ok(Value::Null);
    }
    let int = |v: &Value| -> Result<i64, String> {
        if !truthy(v) {
            return Ok(0);
        }
        match v {
            Value::Number(n) => Ok(n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0).trunc() as i64)),
            Value::Bool(b) => Ok(*b as i64),
            Value::String(t) => t.trim().parse::<i64>().map_err(|_| "bad".to_string()),
            _ => Err("bad".into()),
        }
    };
    match (int(l), int(r)) {
        (Ok(a), Ok(b)) => Ok(json!({"left": a.clamp(0, 99), "right": b.clamp(0, 99)})),
        _ => Ok(Value::Null),
    }
}

/// `clean_map(m)`: one map of the series as edited on the Control page.
pub fn clean_map(m: &Value) -> Value {
    let blank = json!({});
    let m = if m.is_object() { m } else { &blank };
    let name: String = s(get(m, "name")).chars().take(40).collect();
    let side = |k: &str| get(m, k).as_str().filter(|x| SIDES.contains(x)).unwrap_or("").to_string();
    let mut out = json!({"name": name, "picked_by": side("picked_by"), "winner": side("winner"),
                         "score": clean_score(get(m, "score")).unwrap_or(Value::Null)});
    if truthy(get(m, "manual")) {
        out["manual"] = json!(true);
    }
    out
}

pub fn wins_needed(cfg: &Value) -> i64 {
    best_of(cfg).div_euclid(2) + 1
}

/// `edit_maps(cfg, maps, current_map)`: the changes to the config for the
/// series' maps edited by hand. Each team's series score moves by the maps
/// it gained or lost.
pub fn edit_maps(cfg: &Value, maps: &[Value], current_map: Option<&Value>) -> Value {
    let new: Vec<Value> = maps.iter().take(5).map(clean_map).collect();
    let old = get(cfg, "maps").as_array().cloned().unwrap_or_default();
    let mut changes = Map::new();
    changes.insert("maps".into(), json!(new));
    let need = wins_needed(cfg);
    for side in SIDES {
        let gained = new.iter().filter(|m| get(m, "winner") == side).count() as i64;
        let lost = old.iter().filter(|m| get(m, "winner") == side).count() as i64;
        let delta = gained - lost;
        if delta != 0 {
            let wins = (int0(get(get(cfg, side), "wins")) + delta).clamp(0, need.max(0));
            changes.insert(side.into(), json!({"wins": wins}));
        }
    }
    let cur_v = match current_map {
        Some(v) if !v.is_null() => v.clone(),
        _ => get(cfg, "current_map").clone(),
    };
    let cur = match &cur_v {
        Value::Null => 0,
        Value::Number(n) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0).trunc() as i64),
        Value::Bool(b) => *b as i64,
        Value::String(t) => t.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    };
    let cm = if new.is_empty() { 0 } else { cur.min(new.len() as i64 - 1).max(0) };
    changes.insert("current_map".into(), json!(cm));
    Value::Object(changes)
}

/// Watches the live match (see `HudApp::refresh`) and moves the series on.
pub struct Series {
    pub config: Arc<JsonStore>,
    pub log: Arc<Log>,
    /// when the current map was won (0: it hasn't been)
    pub won_at: f64,
    /// the in-game HUD is cleared (after a won map)
    pub cleared: bool,
    /// the fields kept for the stats while cleared
    pub stats: Option<Map<String, Value>>,
    /// The last game that ended, for the GFX Engine to save ("game_end",
    /// see scc-gfxengine's gamelog.rs).
    pub game_end: Option<Value>,
    last_score: Option<(i64, i64)>,
    won_score: Option<(i64, i64)>,
    pub low: Option<(f64, (i64, i64))>,
    bans: Option<String>,
    side_key: Option<(i64, Option<&'static str>)>,
    round: Option<(Value, bool)>,
    round_kills_at: HashMap<Seat, i64>,
    /// (team, slot) -> rounds they got the first kill in, this map
    pub first_kills: HashMap<Seat, i64>,
    fk_round: Option<u64>,
    round_n: u64,
    buy_round: Option<u64>,
    buy_credits: HashMap<Seat, i64>,
    aces: Vec<(u64, String, i64)>,
    ace_now: Option<(u64, Value)>,
}

impl Series {
    pub const NEW_MAP_AFTER: f64 = 15.0;

    pub fn new(config: Arc<JsonStore>, log: Arc<Log>) -> Series {
        Series {
            config,
            log,
            won_at: 0.0,
            cleared: false,
            stats: None,
            game_end: None,
            last_score: None,
            won_score: None,
            low: None,
            bans: None,
            side_key: None,
            round: None,
            round_kills_at: HashMap::new(),
            first_kills: HashMap::new(),
            fk_round: None,
            round_n: 0,
            buy_round: None,
            buy_credits: HashMap::new(),
            aces: vec![],
            ace_now: None,
        }
    }

    fn cfg(&self) -> Value {
        self.config.get()
    }

    fn update(&self, change: Value) {
        if let Err(e) = self.config.update(&change) {
            self.log.error(format!("Couldn't save the settings: {}", e));
        }
    }

    // --- Map Bans -> maps -----------------------------------------------------

    /// `sync_maps()`: the maps from Map Bans when they change there (and who
    /// attacks first on the current map, from its side pick).
    pub fn sync_maps(&mut self) {
        self.sync_maps_inner();
        let cfg = self.cfg();
        let i = int0(get(&cfg, "current_map"));
        let side = attack_first_from_bans(&cfg, i);
        let key = (i, side);
        if Some(key) != self.side_key {
            self.side_key = Some(key);
            if let Some(side) = side {
                if get(&cfg, "attack_first") != side {
                    self.update(json!({"attack_first": side}));
                    let name = s(get(get(&cfg, side), "name"));
                    self.log.info(format!(
                        "Map {}: {} attacks first (the side picked in Map Bans)",
                        i + 1,
                        if name.is_empty() { side.to_string() } else { name }
                    ));
                }
            }
        }
    }

    fn sync_maps_inner(&mut self) {
        let cfg = self.cfg();
        let picked = maps_from_bans(&cfg);
        let key = scc_core::pyjson::dumps(&json!(picked));
        if Some(&key) == self.bans.as_ref() {
            return;
        }
        let first = self.bans.is_none();
        self.bans = Some(key);
        let Some(picked) = picked else { return };
        let maps: Vec<Value> = get(&cfg, "maps").as_array().cloned().unwrap_or_default();
        let n = picked.len().min(maps.len());
        let names: Vec<&Value> = maps[..n].iter().map(|m| get(m, "name")).collect();
        let pickers: Vec<Value> = maps[..n].iter().map(|m| m.get("picked_by").cloned().unwrap_or(json!(""))).collect();
        let want_names: Vec<&Value> = picked.iter().map(|p| get(p, "name")).collect();
        let want_pickers: Vec<Value> = picked.iter().map(|p| get(p, "picked_by").clone()).collect();
        if names == want_names && pickers == want_pickers {
            return;
        }
        if first && maps.iter().take(1).all(|m| truthy(get(m, "winner"))) {
            return; // (a series already under way when the app started: left alone)
        }
        let mut out = Vec::new();
        for (i, p) in picked.iter().enumerate() {
            let blank = json!({});
            let old = maps.get(i).unwrap_or(&blank);
            if truthy(get(old, "manual")) {
                out.push(old.clone());
                continue;
            }
            let keep = get(old, "name") == get(p, "name");
            out.push(json!({"name": p["name"], "picked_by": p["picked_by"],
                            "winner": if keep { old.get("winner").cloned().unwrap_or(json!("")) } else { json!("") },
                            "score": if keep { get(old, "score").clone() } else { Value::Null }}));
        }
        self.update(json!({"maps": out}));
        self.log.info(format!(
            "Maps from Map Bans: {}",
            picked.iter().map(|p| s(get(p, "name"))).collect::<Vec<_>>().join(", ")
        ));
    }

    // --- the live match -------------------------------------------------------

    /// `round_kills(state)`: each player's kills this round, as "round_kills".
    pub fn round_kills(&mut self, state: &mut Value) {
        let m = &state["match"];
        let key = (get(m, "round").clone(), get(m, "phase") == "buy");
        let phase_buy = get(m, "phase") == "buy";
        if Some(&key) != self.round.as_ref() {
            self.round = Some(key);
            self.round_n += 1;
            self.round_kills_at = players(state).iter().map(|p| (seat(p), int0(get(p, "kills")))).collect();
        }
        if let Some(ps) = state["players"].as_array_mut() {
            for p in ps {
                let st = seat(p);
                let kills = int0(get(p, "kills"));
                let start = match self.round_kills_at.get(&st) {
                    Some(v) if kills >= *v => *v,
                    _ => {
                        self.round_kills_at.insert(st.clone(), kills);
                        kills
                    }
                };
                p["round_kills"] = json!(if !phase_buy { (kills - start).max(0) } else { 0 });
            }
        }
        self.first_kill(state);
        self.spent(state);
        self.ace(state);
    }

    fn spent(&mut self, state: &mut Value) {
        if get(&state["match"], "phase") != "buy" {
            self.buy_credits.clear();
            for p in state["players"].as_array_mut().into_iter().flatten() {
                p["spent"] = json!(0);
            }
            return;
        }
        if self.buy_round != Some(self.round_n) {
            self.buy_round = Some(self.round_n);
            self.buy_credits.clear();
        }
        for p in state["players"].as_array_mut().into_iter().flatten() {
            let st = seat(p);
            let credits = int0(get(p, "credits"));
            let most = self.buy_credits.get(&st).copied().unwrap_or(0).max(credits);
            self.buy_credits.insert(st, most);
            p["spent"] = json!(most - credits);
        }
    }

    fn ace(&mut self, state: &mut Value) {
        if !players(state).iter().any(|p| truthy(get(p, "kills"))) {
            self.aces.clear();
            self.ace_now = None;
        }
        let rnd = self.round_n;
        if self.ace_now.as_ref().map(|a| a.0 != rnd).unwrap_or(false) {
            self.ace_now = None;
        }
        let size = if self.config.with(|c| int0(get(c, "team_size")) == 2 && truthy(get(c, "team_size"))) { 2 } else { 5 };
        let phase_buy = get(&state["match"], "phase") == "buy";
        let round_no = get(&state["match"], "round").clone();
        for p in players(state).iter() {
            if int0(get(p, "round_kills")) >= size && !phase_buy && !self.aces.iter().any(|a| a.0 == rnd) {
                let st = seat(p);
                self.aces.push((rnd, st.0.clone(), st.1));
                self.ace_now = Some((
                    rnd,
                    json!({"team": st.0, "slot": st.1, "round": if truthy(&round_no) { round_no.clone() } else { json!(0) },
                           "n": self.aces.len()}),
                ));
            }
        }
        let m = state["match"].as_object_mut().unwrap();
        match &self.ace_now {
            Some((_, a)) => {
                m.insert("ace".into(), a.clone());
            }
            None => {
                m.shift_remove("ace");
            }
        }
    }

    fn first_kill(&mut self, state: &mut Value) {
        if !players(state).iter().any(|p| truthy(get(p, "kills"))) {
            self.first_kills.clear();
            self.fk_round = None;
        }
        let rnd = self.round_n;
        if get(&state["match"], "phase") != "buy" && self.fk_round != Some(rnd) {
            let got: Vec<&Value> = players(state).iter().filter(|p| truthy(get(p, "round_kills"))).collect();
            if !got.is_empty() {
                self.fk_round = Some(rnd);
                if got.len() == 1 && int0(get(got[0], "round_kills")) == 1 {
                    *self.first_kills.entry(seat(got[0])).or_insert(0) += 1;
                }
            }
        }
        for p in state["players"].as_array_mut().into_iter().flatten() {
            p["first_kills"] = json!(self.first_kills.get(&seat(p)).copied().unwrap_or(0));
        }
    }

    /// `watch(state, fields)`: a live state: a won map is recorded. Returns
    /// the state to show (empty once the HUD's cleared), or None for the
    /// same state.
    pub fn watch(&mut self, state: &Value, fields: &Map<String, Value>) -> Option<Value> {
        let score = &state["match"]["score"];
        let now_s = score_of(score);
        let before = self.last_score;
        self.last_score = Some(now_s);
        let winner = map_winner(now_s.0, now_s.1);
        // Only when the score got there a round at a time.
        if let (Some(w), Some(b)) = (winner, before) {
            if now_s.0 + now_s.1 == b.0 + b.1 + 1 && map_winner(b.0, b.1).is_none() {
                self.map_won(w, now_s, fields);
            }
        }
        let last = self.won_score.or(before);
        let sum = |x: (i64, i64)| x.0 + x.1;
        if sum(now_s) >= 3 {
            self.low = None;
        } else if self.low.is_none() {
            if let (Some(b), Some(l)) = (before, last) {
                if sum(now_s) < sum(b) && sum(l) >= 12 && sum(now_s) < sum(l) - 5 && (self.won_at != 0.0 || Self::ended(b)) {
                    self.low = Some((now(), b)); // (the score before the drop)
                }
            }
        }
        if let Some((t, b)) = self.low {
            if now() - t >= Self::NEW_MAP_AFTER && truthy(get(state, "connected")) {
                self.low = None;
                self.log.info("A new map's score: the next map has started");
                self.last_score = Some(b); // (the last map's last score, for a last round never read)
                self.agent_select_started();
                self.last_score = Some(now_s);
                return None;
            }
        }
        if !self.cleared && self.won_at != 0.0 && now() - self.won_at >= CLEAR_AFTER {
            self.cleared = true;
            self.log.info("Map over a minute ago: the in-game HUD is cleared (stats kept until agent select)");
        }
        if self.cleared {
            let mut out = game::empty_state();
            out["connected"] = get(state, "connected").clone();
            return Some(out);
        }
        None
    }

    /// `timeouts_back()`: both teams' two tactical timeouts back, and no
    /// timeout or tech pause card left up.
    pub fn timeouts_back(&self) {
        let cfg = self.cfg();
        let t = get(&cfg, "timeouts");
        let two = t.as_object().map(|o| o.len() == 2 && o.get("left") == Some(&json!(2)) && o.get("right") == Some(&json!(2))).unwrap_or(false);
        if two && !truthy(get(&cfg, "timeout_call")) && !truthy(get(&cfg, "tech_pause")) {
            return;
        }
        self.update(json!({"timeouts": {"left": 2, "right": 2}, "timeout_call": "", "tech_pause": false}));
        self.log.info("Tactical timeouts back to 2 each");
    }

    fn map_won(&mut self, winner: &str, score: (i64, i64), fields: &Map<String, Value>) {
        self.timeouts_back();
        let cfg = self.cfg();
        let at = now();
        // (as it was: the teams, the map and the sides can all change after)
        let map = get(&cfg, "maps").as_array().and_then(|m| m.get(int0(get(&cfg, "current_map")).max(0) as usize)).map(|m| s(get(m, "name"))).unwrap_or_default();
        self.game_end = Some(json!({"key": format!("{:.0}", at), "at": at, "map": map, "mode": "", "winner": winner,
            "score": {"left": score.0, "right": score.1},
            "teams": {"left": get(get(&cfg, "left"), "name"), "right": get(get(&cfg, "right"), "name")}, "fields": fields}));
        let mut maps: Vec<Value> = get(&cfg, "maps").as_array().cloned().unwrap_or_default();
        let i = int0(get(&cfg, "current_map"));
        let ok = i >= 0 && (i as usize) < maps.len();
        if ok && truthy(get(&maps[i as usize], "manual")) {
            self.won_at = now();
            self.won_score = Some(score);
            self.stats = Some(fields.clone());
            let name = s(get(&maps[i as usize], "name"));
            self.log.info(format!(
                "Map {} ({}) read as won {}-{}: kept as set by hand on the Control page",
                i + 1,
                if name.is_empty() { "?".into() } else { name },
                score.0,
                score.1
            ));
            return;
        }
        if !ok || truthy(get(&maps[i as usize], "winner")) {
            return;
        }
        let iu = i as usize;
        maps[iu]["winner"] = json!(winner);
        maps[iu]["score"] = json!({"left": score.0, "right": score.1});
        let wins = wins_needed(&cfg).min(int0(get(get(&cfg, winner), "wins")) + 1);
        let mut change = Map::new();
        change.insert("maps".into(), json!(maps));
        change.insert(winner.into(), json!({"wins": wins}));
        self.update(Value::Object(change));
        self.won_at = now();
        self.won_score = Some(score);
        self.stats = Some(fields.clone());
        let name = s(get(&maps[iu], "name"));
        let tri = |side: &str| scc_core::pyjson::py_str(get(get(&cfg, side), "tricode"));
        let lw = if winner == "left" { wins.to_string() } else { scc_core::pyjson::py_str(&cfg["left"].get("wins").cloned().unwrap_or(json!(0))) };
        let rw = if winner == "right" { wins.to_string() } else { scc_core::pyjson::py_str(&cfg["right"].get("wins").cloned().unwrap_or(json!(0))) };
        self.log.info(format!(
            "Map {} ({}) won by {} {}-{}: series {} {}-{} {}",
            i + 1,
            if name.is_empty() { "?".into() } else { name },
            tri(winner),
            score.0,
            score.1,
            tri("left"),
            lw,
            rw,
            tri("right")
        ));
    }

    /// Could the map have ended a round after this score?
    fn ended(score: (i64, i64)) -> bool {
        map_winner(score.0 + 1, score.1).is_some() || map_winner(score.0, score.1 + 1).is_some()
    }

    fn last_round_missed(&mut self) {
        if self.won_at != 0.0 {
            return;
        }
        let Some((left, right)) = self.last_score else { return };
        let stats = self.stats.clone().unwrap_or_default();
        if left.max(right) >= 13 && left != right {
            let side = if left > right { "left" } else { "right" };
            self.log.info(format!("The map ended at {}-{} (sudden-death overtime): won by the team ahead", left, right));
            self.map_won(side, (left, right), &stats);
            return;
        }
        let ends: Vec<(&str, (i64, i64))> = [("left", (left + 1, right)), ("right", (left, right + 1))]
            .into_iter()
            .filter(|(_, sc)| map_winner(sc.0, sc.1).is_some())
            .collect();
        if ends.len() == 1 {
            let (side, score) = ends[0];
            self.log.info(format!(
                "The map ended at {}-{} without its last round read: won {}-{}",
                left, right, score.0, score.1
            ));
            self.map_won(side, score, &stats);
        }
    }

    /// `agent_select_started()`: the next map's agent select: it's the
    /// current map now, and the last map's HUD and stats are done with.
    /// Returns True when the match data should start again from empty.
    pub fn agent_select_started(&mut self) -> bool {
        self.last_round_missed();
        let cfg = self.cfg();
        let maps = get(&cfg, "maps").as_array().cloned().unwrap_or_default();
        let i = int0(get(&cfg, "current_map"));
        let done = i >= 0 && (i as usize) < maps.len() && truthy(get(&maps[i as usize], "winner"));
        if done && ((i + 1) as usize) < maps.len() {
            self.update(json!({"current_map": i + 1}));
            let name = s(get(&maps[(i + 1) as usize], "name"));
            self.log.info(format!(
                "Agent select: map {} ({}) is the current map",
                i + 2,
                if name.is_empty() { "?".into() } else { name }
            ));
        }
        let reset = done || self.cleared;
        if reset {
            self.timeouts_back();
        }
        self.won_at = 0.0;
        self.cleared = false;
        self.stats = None;
        self.last_score = None;
        self.won_score = None;
        self.low = None;
        reset
    }

    pub fn last_score(&self) -> Option<(i64, i64)> {
        self.last_score
    }
    pub fn set_last_score(&mut self, s: Option<(i64, i64)>) {
        self.last_score = s;
    }
}

fn players(state: &Value) -> &[Value] {
    state["players"].as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn seat(p: &Value) -> Seat {
    (s(get(p, "team")), get(p, "slot").as_i64().unwrap_or(0))
}
