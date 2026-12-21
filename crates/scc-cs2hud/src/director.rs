//! Observer suggestions: who is worth watching now, from the game state.
//! Each alive player gets a score with the reasons, best first:
//! a clutch (last alive of their team), defusing / planting / carrying the
//! bomb, just in a fight (lost health in the last seconds, or shot someone
//! in HLAE mode), kills this round, and a little for the AWP.

use std::collections::HashMap;

use serde_json::{json, Value};

#[derive(Default)]
pub struct Director {
    hp: HashMap<String, i64>,
    /// steamid -> when they last lost health (monotonic s)
    hurt: HashMap<String, f64>,
    /// steamid -> when they last hurt someone (HLAE player_hurt)
    hitting: HashMap<String, f64>,
    round: i64,
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

impl Director {
    pub fn new() -> Director {
        Director::default()
    }

    /// After each game update.
    pub fn update(&mut self, m: &Value, now: f64) {
        let round = m["round"]["number"].as_i64().unwrap_or(0);
        if round != self.round {
            self.round = round;
            self.hurt.clear();
            self.hitting.clear();
            self.hp.clear();
        }
        for p in m["players"].as_array().cloned().unwrap_or_default() {
            let id = s(&p["steamid"]);
            let hp = p["health"].as_i64().unwrap_or(0);
            if let Some(before) = self.hp.insert(id.clone(), hp) {
                if hp < before {
                    self.hurt.insert(id, now);
                }
            }
        }
    }

    /// HLAE player_hurt: the attacker is in a fight.
    pub fn hurt_event(&mut self, attacker: &str, now: f64) {
        if !attacker.is_empty() {
            self.hitting.insert(attacker.to_string(), now);
        }
    }

    /// `[{steamid, name, slot, side, score, why: [..]}]`, best first (alive players only).
    pub fn suggest(&self, m: &Value, now: f64) -> Vec<Value> {
        let players = m["players"].as_array().cloned().unwrap_or_default();
        let alive = |side: &str| players.iter().filter(|p| s(&p["side"]) == side && p["alive"] == true).count();
        let phase = s(&m["round"]["phase_name"]);
        let live = matches!(phase.as_str(), "live" | "bomb" | "defuse");
        let mut out: Vec<Value> = Vec::new();
        for p in &players {
            if p["alive"] != true {
                continue;
            }
            let id = s(&p["steamid"]);
            let side = s(&p["side"]);
            let other = if side == "ct" { "t" } else { "ct" };
            let mut score = 0.0;
            let mut why: Vec<String> = Vec::new();
            let (mine, theirs) = (alive(&side), alive(other));
            if live && mine == 1 && theirs >= 1 {
                score += 50.0 + 5.0 * theirs as f64;
                why.push(format!("1v{theirs} clutch"));
            }
            if phase == "defuse" && side == "ct" {
                // (the defuser: the CT nearest the bomb)
                if let (Some(bp), Some(pp)) = (m["bomb"]["position"].as_array(), p["position"].as_array()) {
                    let d: f64 = bp.iter().zip(pp).map(|(a, b)| (a.as_f64().unwrap_or(0.0) - b.as_f64().unwrap_or(0.0)).powi(2)).sum::<f64>().sqrt();
                    if d < 120.0 {
                        score += 60.0;
                        why.push("defusing".into());
                    }
                }
            }
            if p["has_bomb"] == true && live && phase != "bomb" {
                score += 15.0;
                why.push("has the bomb".into());
            }
            let recent = |t: Option<&f64>, secs: f64| t.map(|t| now - t < secs).unwrap_or(false);
            if recent(self.hitting.get(&id), 3.0) {
                score += 30.0;
                why.push("shooting".into());
            } else if recent(self.hurt.get(&id), 3.0) {
                score += 25.0;
                why.push("in a fight".into());
            }
            let rk = p["round_kills"].as_i64().unwrap_or(0);
            if rk > 0 {
                score += 6.0 * rk as f64;
                why.push(format!("{rk} kill{} this round", if rk == 1 { "" } else { "s" }));
            }
            if p["weapons"].as_array().map(|w| w.iter().any(|x| x["name"] == "awp")).unwrap_or(false) {
                score += 4.0;
                why.push("AWP".into());
            }
            score += p["health"].as_f64().unwrap_or(0.0) / 100.0; // (ties: healthier first)
            out.push(json!({"steamid": id, "name": p["name"], "slot": p["slot"], "side": side, "score": (score * 10.0).round() / 10.0,
                            "why": why, "watched": s(&m["observed"]) == id}));
        }
        out.sort_by(|a, b| b["score"].as_f64().partial_cmp(&a["score"].as_f64()).unwrap_or(std::cmp::Ordering::Equal));
        out
    }
}

/// The console command that puts the camera on a player.
pub fn watch_command(name: &str) -> Option<String> {
    let n = name.replace(['"', ';', '\n', '\r'], "");
    (!n.trim().is_empty()).then(|| format!("spec_player \"{n}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: &str, side: &str, alive: bool, hp: i64) -> Value {
        json!({"steamid": id, "name": id, "slot": 1, "side": side, "alive": alive, "health": hp, "round_kills": 0, "weapons": [], "position": [0.0, 0.0, 0.0]})
    }

    #[test]
    fn clutch_and_fights() {
        let mut d = Director::new();
        let mut m = json!({"round": {"number": 5, "phase_name": "live"}, "observed": "",
                           "players": [p("a", "ct", true, 100), p("b", "ct", false, 0), p("x", "t", true, 100), p("y", "t", true, 100)]});
        d.update(&m, 1.0);
        m["players"][2]["health"] = json!(40);
        d.update(&m, 2.0);
        let s = d.suggest(&m, 2.5);
        assert_eq!(s[0]["steamid"], "a");
        assert_eq!(s[0]["why"][0], "1v2 clutch");
        assert_eq!(s[1]["steamid"], "x");
        assert_eq!(s[1]["why"][0], "in a fight");
        assert!(d.suggest(&m, 9.0)[1]["why"].as_array().unwrap().is_empty());
        assert_eq!(watch_command("a\"b;c").as_deref(), Some("spec_player \"abc\""));
    }
}
