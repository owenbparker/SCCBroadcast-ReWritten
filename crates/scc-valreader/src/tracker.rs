//! Port of apps/valhud/valhud/tracker.py: the new reader's brain, in shadow
//! mode. It gets the same raw readings as the HUD, keeps the match by the
//! game's rules (the score moves one round at a time; teams Red / Blue
//! placed from the agents) and says what the HUD would show (`view`).

use crate::reader::Side;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};

pub const TEAMS: [&str; 2] = ["Red", "Blue"];

/// `ScoreKeeper`: the score, moved only the way the game moves it.
#[derive(Clone, Debug, Default)]
pub struct ScoreKeeper {
    pub score: Option<(i64, i64)>,
    pending: Option<(i64, i64)>,
    count: u32,
    pub new_map: bool,
    pub read_at: f64,
    pub rejected: u64,
}

impl ScoreKeeper {
    pub const STEP_READS: u32 = 2;
    pub const NEW_MAP_READS: u32 = 2;
    pub const ODD_READS: u32 = 12;
    pub const GAP: f64 = 90.0;

    pub fn agent_select(&mut self) {
        self.new_map = true;
    }

    pub fn offer(&mut self, left: i64, right: i64, now: Option<f64>, history: Option<(i64, i64)>, eliminated: Option<Side>) -> Option<(i64, i64)> {
        let now = now.unwrap_or_else(scc_core::util::now);
        let cand = (left, right);
        if self.score.is_some() && now - self.read_at > Self::GAP && !self.new_map {
            self.score = None;
        }
        self.read_at = now;
        if Some(cand) == self.score {
            self.pending = None;
            self.count = 0;
            return self.score;
        }
        if Some(cand) == self.pending {
            self.count += 1;
        } else {
            self.pending = Some(cand);
            self.count = 1;
        }
        let need = self.reads_needed(cand, history, eliminated);
        if self.count >= need {
            self.score = Some(cand);
            self.pending = None;
            self.count = 0;
            if cand == (0, 0) {
                self.new_map = false;
            }
        } else if self.count == 1 {
            self.rejected += 1;
        }
        self.score
    }

    fn reads_needed(&self, cand: (i64, i64), history: Option<(i64, i64)>, eliminated: Option<Side>) -> u32 {
        if history == Some(cand) {
            return 1;
        }
        let Some((l0, r0)) = self.score else { return Self::STEP_READS };
        let (l1, r1) = cand;
        if cand == (0, 0) && self.new_map {
            return Self::NEW_MAP_READS;
        }
        if (l1, r1) == (l0 + 1, r0) || (l1, r1) == (l0, r0 + 1) {
            let winner = if l1 > l0 { Side::Left } else { Side::Right };
            if eliminated.is_some_and(|e| e != winner) {
                return 1;
            }
            return Self::STEP_READS;
        }
        Self::ODD_READS
    }
}

/// `SideKeeper`: which team (Red / Blue) the top bar shows on the left.
#[derive(Clone, Debug, Default)]
pub struct SideKeeper {
    pub left: Option<&'static str>,
    votes: [u32; 2],
}

impl SideKeeper {
    pub fn reset(&mut self) {
        *self = SideKeeper::default();
    }

    pub fn observe(&mut self, top_agents: &BTreeMap<(Side, i64), String>, roster: &[Value]) -> Option<&'static str> {
        if roster.is_empty() {
            return self.left;
        }
        let team_agents: Vec<Vec<String>> = TEAMS
            .iter()
            .map(|t| {
                let mut v: Vec<String> = roster
                    .iter()
                    .filter(|p| p.get("team").and_then(Value::as_str) == Some(t))
                    .filter_map(|p| p.get("agent").filter(|a| scc_core::pyjson::truthy(a)).map(scc_core::pyjson::py_str))
                    .collect();
                v.sort();
                v
            })
            .collect();
        let left: Vec<&String> = top_agents.iter().filter(|((s, _), _)| *s == Side::Left).map(|(_, a)| a).collect();
        if left.is_empty() {
            return self.left;
        }
        let mut uniq: Vec<&String> = left.clone();
        uniq.sort();
        uniq.dedup();
        let overlap: Vec<usize> = (0..2)
            .map(|t| uniq.iter().map(|a| left.iter().filter(|x| x == &a).count().min(team_agents[t].iter().filter(|x| x == a).count())).sum())
            .collect();
        if overlap[0] == overlap[1] {
            return self.left;
        }
        let best = if overlap[1] > overlap[0] { 1 } else { 0 };
        self.votes[best] += 1;
        if self.votes[best] >= 3 && self.votes[best] > 2 * self.votes[1 - best] {
            self.left = Some(TEAMS[best]);
        }
        self.left
    }

    pub fn team_of(&self, side: Side) -> Option<&'static str> {
        let left = self.left?;
        Some(if side == Side::Left { left } else if left == "Red" { "Blue" } else { "Red" })
    }
}

/// `Tracker`: the shadow tracker.
#[derive(Clone, Debug, Default)]
pub struct Tracker {
    pub score: ScoreKeeper,
    pub sides: SideKeeper,
    pub roster: Vec<Value>,
    pub agents: BTreeMap<(Side, i64), String>,
    agent_votes: HashMap<(Side, i64), Vec<(String, u32)>>,
    pub names: HashMap<(Side, i64), String>,
    name_pending: HashMap<(Side, i64), String>,
}

impl Tracker {
    pub fn new() -> Tracker {
        Tracker::default()
    }

    pub fn agent_select(&mut self) {
        self.score.agent_select();
        self.sides.reset();
        self.agents.clear();
        self.agent_votes.clear();
        self.names.clear();
        self.name_pending.clear();
    }

    pub fn riot_roster(&mut self, players: &[Value]) {
        self.roster = players
            .iter()
            .filter(|p| matches!(p.get("team").and_then(Value::as_str), Some("Red" | "Blue")))
            .cloned()
            .collect();
    }

    pub fn observe(&mut self, update: &Value, now: Option<f64>) {
        let now = now.unwrap_or_else(scc_core::util::now);
        let m = update.get("match").cloned().unwrap_or(json!({}));
        for s in update.get("seen_agents").and_then(Value::as_array).cloned().unwrap_or_default() {
            let (Some(side), Some(slot), Some(agent)) = (s.get(0).and_then(Value::as_str).and_then(Side::parse), s.get(1).and_then(Value::as_i64), s.get(2).and_then(Value::as_str)) else {
                continue;
            };
            let key = (side, slot);
            let votes = self.agent_votes.entry(key).or_default();
            let n = match votes.iter_mut().find(|(a, _)| a == agent) {
                Some(v) => {
                    v.1 += 1;
                    v.1
                }
                None => {
                    votes.push((agent.to_string(), 1));
                    1
                }
            };
            if n >= 3 {
                self.agents.insert(key, agent.to_string());
                self.agent_votes.insert(key, vec![]);
            }
        }
        let agents = self.agents.clone();
        self.sides.observe(&agents, &self.roster);
        for p in update.get("players").and_then(Value::as_array).cloned().unwrap_or_default() {
            let name = p.get("name").filter(|n| scc_core::pyjson::truthy(n)).map(scc_core::pyjson::py_str);
            if let (Some(name), Some(side), Some(slot)) = (name, p.get("team").and_then(Value::as_str).and_then(Side::parse), p.get("slot").and_then(Value::as_i64)) {
                let key = (side, slot);
                if self.name_pending.get(&key) == Some(&name) {
                    self.names.insert(key, name.clone());
                }
                self.name_pending.insert(key, name);
            }
        }
        let s = m.get("score_shape").filter(|v| scc_core::pyjson::truthy(v)).or_else(|| m.get("score")).cloned();
        if let Some(s) = s.filter(|v| scc_core::pyjson::truthy(v)) {
            if let (Some(l), Some(r)) = (s.get("left").and_then(Value::as_i64), s.get("right").and_then(Value::as_i64)) {
                let mut history = None;
                if let Some(rounds) = m.get("rounds").and_then(Value::as_array).filter(|r| !r.is_empty()) {
                    let count = |w: &str| rounds.iter().filter(|r| r.get("winner").and_then(Value::as_str) == Some(w)).count() as i64;
                    let h = (count("left"), count("right"));
                    if h.0 + h.1 == l + r {
                        history = Some(h);
                    }
                }
                let elim = eliminated(update);
                self.score.offer(l, r, Some(now), history, elim);
            }
        }
    }

    pub fn player_for(&self, side: Side, slot: i64) -> Option<&Value> {
        let team = self.sides.team_of(side)?;
        let agent = self.agents.get(&(side, slot))?;
        let m: Vec<&Value> = self
            .roster
            .iter()
            .filter(|p| p.get("team").and_then(Value::as_str) == Some(team) && p.get("agent").and_then(Value::as_str) == Some(agent.as_str()))
            .collect();
        if m.len() == 1 {
            Some(m[0])
        } else {
            None
        }
    }

    pub fn view(&self) -> Value {
        let mut players = vec![];
        for side in Side::BOTH {
            for slot in 1..=5 {
                let mut p = Map::new();
                p.insert("team".into(), json!(side.as_str()));
                p.insert("slot".into(), json!(slot));
                if let Some(a) = self.agents.get(&(side, slot)) {
                    p.insert("agent".into(), json!(a));
                }
                let who = self.player_for(side, slot);
                if let Some(who) = who.filter(|w| w.get("name").map(scc_core::pyjson::truthy).unwrap_or(false)) {
                    p.insert("name".into(), who["name"].clone());
                    p.insert("puuid".into(), who.get("puuid").cloned().unwrap_or(Value::Null));
                } else if let Some(n) = self.names.get(&(side, slot)).filter(|n| !n.is_empty()) {
                    p.insert("name".into(), json!(n));
                }
                players.push(Value::Object(p));
            }
        }
        let mut m = Map::new();
        if let Some((l, r)) = self.score.score {
            m.insert("score".into(), json!({"left": l, "right": r}));
        }
        if let Some(left) = self.sides.left {
            m.insert("left_team".into(), json!(left));
        }
        json!({"source": "screen", "match": m, "players": players})
    }
}

fn eliminated(update: &Value) -> Option<Side> {
    let players = update.get("players").and_then(Value::as_array)?;
    for side in Side::BOTH {
        let seats: Vec<&Value> = players.iter().filter(|p| p.get("team").and_then(Value::as_str) == Some(side.as_str())).collect();
        if !seats.is_empty() && seats.iter().all(|p| p.get("alive") == Some(&Value::Bool(false))) {
            return Some(side);
        }
    }
    None
}
