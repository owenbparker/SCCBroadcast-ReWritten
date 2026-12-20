//! Port of apps/valhud/valhud/answerkey.py: the answer key for a recorded
//! match: Riot's own record of the finished match (match-details.json,
//! fetched by riotclient after the match), turned into what the HUD should
//! have shown.
//!
//! Rounds are counted from 1 (Riot's roundNum starts at 0). Red attacks first.

use scc_core::pyjson::{py_str, truthy};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::Path;

pub const TEAMS: [&str; 2] = ["Red", "Blue"];

#[derive(Clone, Debug, PartialEq)]
pub struct KeyPlayer {
    pub name: String,
    pub tag: String,
    pub team: String,
    pub agent: String,
    /// [kills, deaths, assists] at the end (null when Riot left one out)
    pub fin: [Value; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyRound {
    pub n: i64,
    pub winner: Value,
    pub result: Value,
    pub score: BTreeMap<String, i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyKill {
    pub round: i64,
    pub time: Value,
    pub killer: Value,
    pub victim: Value,
    pub assistants: Vec<Value>,
}

pub struct AnswerKey {
    pub match_id: Value,
    pub map_id: Value,
    /// puuid -> player, in the file's order
    pub players: Vec<(String, KeyPlayer)>,
    pub rounds: Vec<KeyRound>,
    pub kills: Vec<KeyKill>,
}

fn i_of(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        Some(Value::Bool(b)) => *b as i64,
        _ => 0,
    }
}

fn or_s(v: Option<&Value>) -> String {
    match v {
        Some(x) if truthy(x) => py_str(x),
        _ => String::new(),
    }
}

fn f_of(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

impl AnswerKey {
    pub fn new(details: &Value, agents: Option<&Map<String, Value>>) -> AnswerKey {
        let agents: BTreeMap<String, Value> =
            agents.map(|a| a.iter().map(|(k, v)| (k.to_lowercase(), v.clone())).collect()).unwrap_or_default();
        let info = details.get("matchInfo").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
        let mut players: Vec<(String, KeyPlayer)> = Vec::new();
        for p in details.get("players").and_then(Value::as_array).cloned().unwrap_or_default() {
            let team = p.get("teamId").and_then(Value::as_str).unwrap_or("");
            if !TEAMS.contains(&team) {
                continue; // (observers, coaches)
            }
            let ch = or_s(p.get("characterId"));
            let stats = p.get("stats").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
            let kp = KeyPlayer {
                name: or_s(p.get("gameName")),
                tag: or_s(p.get("tagLine")),
                team: team.into(),
                agent: agents.get(&ch.to_lowercase()).map(py_str).unwrap_or_else(|| ch.clone()),
                fin: ["kills", "deaths", "assists"].map(|k| stats.get(k).cloned().unwrap_or(Value::Null)),
            };
            let sub = py_str(p.get("subject").unwrap_or(&Value::Null));
            match players.iter_mut().find(|(k, _)| *k == sub) {
                Some(e) => e.1 = kp,
                None => players.push((sub, kp)),
            }
        }
        let mut rr: Vec<Value> = details.get("roundResults").and_then(Value::as_array).cloned().unwrap_or_default();
        rr.sort_by_key(|r| i_of(r.get("roundNum")));
        let mut score: BTreeMap<String, i64> = TEAMS.iter().map(|t| (t.to_string(), 0)).collect();
        let mut rounds = Vec::new();
        for r in &rr {
            let winner = r.get("winningTeam").cloned().unwrap_or(Value::Null);
            if let Some(w) = winner.as_str() {
                if let Some(s) = score.get_mut(w) {
                    *s += 1;
                }
            }
            rounds.push(KeyRound {
                n: i_of(r.get("roundNum")) + 1,
                winner,
                result: r.get("roundResult").cloned().unwrap_or(Value::Null),
                score: score.clone(),
            });
        }
        let kills_src: Vec<Value> = match details.get("kills") {
            Some(Value::Null) | None => {
                // (older answers: kills only inside each round's player stats)
                let mut out = Vec::new();
                for r in details.get("roundResults").and_then(Value::as_array).cloned().unwrap_or_default() {
                    for ps in r.get("playerStats").and_then(Value::as_array).cloned().unwrap_or_default() {
                        for k in ps.get("kills").and_then(Value::as_array).cloned().unwrap_or_default() {
                            let mut k = k;
                            if let Some(o) = k.as_object_mut() {
                                o.insert("round".into(), json!(i_of(r.get("roundNum"))));
                            }
                            out.push(k);
                        }
                    }
                }
                out
            }
            Some(v) => v.as_array().cloned().unwrap_or_default(),
        };
        let mut kills: Vec<KeyKill> = kills_src
            .iter()
            .map(|k| KeyKill {
                round: i_of(k.get("round")) + 1,
                time: k.get("roundTime").cloned().unwrap_or(Value::Null),
                killer: k.get("killer").cloned().unwrap_or(Value::Null),
                victim: k.get("victim").cloned().unwrap_or(Value::Null),
                assistants: k.get("assistants").and_then(Value::as_array).cloned().unwrap_or_default(),
            })
            .collect();
        kills.sort_by(|a, b| {
            let ta = if truthy(&a.time) { f_of(&a.time) } else { 0.0 };
            let tb = if truthy(&b.time) { f_of(&b.time) } else { 0.0 };
            (a.round, ta).partial_cmp(&(b.round, tb)).unwrap_or(std::cmp::Ordering::Equal)
        });
        AnswerKey {
            match_id: info.get("matchId").cloned().unwrap_or(Value::Null),
            map_id: info.get("mapId").cloned().unwrap_or(Value::Null),
            players,
            rounds,
            kills,
        }
    }

    pub fn load(path: &Path, agents: Option<&Map<String, Value>>) -> std::io::Result<AnswerKey> {
        let text = std::fs::read_to_string(path)?;
        let v: Value = serde_json::from_str(&text).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        Ok(AnswerKey::new(&v, agents))
    }

    pub fn player(&self, puuid: &str) -> Option<&KeyPlayer> {
        self.players.iter().find(|(k, _)| k == puuid).map(|(_, p)| p)
    }

    /// The score once round n is over (0: before the first).
    pub fn score_after(&self, n: i64) -> BTreeMap<String, i64> {
        if n <= 0 || self.rounds.is_empty() {
            return TEAMS.iter().map(|t| (t.to_string(), 0)).collect();
        }
        self.rounds[(n.min(self.rounds.len() as i64) - 1) as usize].score.clone()
    }

    /// Each player's [kills, deaths, assists] once round n is over.
    pub fn kda_after(&self, n: i64) -> Vec<(String, [i64; 3])> {
        let mut out: Vec<(String, [i64; 3])> = self.players.iter().map(|(k, _)| (k.clone(), [0, 0, 0])).collect();
        let idx = |out: &Vec<(String, [i64; 3])>, v: &Value| -> Option<usize> {
            let s = v.as_str()?;
            out.iter().position(|(k, _)| k == s)
        };
        for k in &self.kills {
            if k.round > n {
                break;
            }
            if let Some(i) = idx(&out, &k.victim) {
                out[i].1[1] += 1;
            }
            if let Some(i) = idx(&out, &k.killer) {
                let team = |v: &Value| v.as_str().and_then(|s| self.player(s)).map(|p| p.team.clone());
                if k.killer != k.victim && team(&k.killer) != team(&k.victim) {
                    out[i].1[0] += 1;
                }
            }
            for a in &k.assistants {
                if let Some(i) = idx(&out, a) {
                    out[i].1[2] += 1;
                }
            }
        }
        out
    }

    pub fn team_agents(&self, team: &str) -> Vec<String> {
        let mut v: Vec<String> = self.players.iter().filter(|(_, p)| p.team == team).map(|(_, p)| p.agent.clone()).collect();
        v.sort();
        v
    }
}
