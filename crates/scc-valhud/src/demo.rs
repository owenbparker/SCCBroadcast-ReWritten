//! Port of apps/valhud/valhud/demo.py: a simulated VALORANT match, so the HUD
//! can be set up and tested without a game: buy phases, fights, the spike,
//! the economy, ultimates and half time.
//!
//! Not a faithful model of the game, just believable numbers that move (its
//! random numbers aren't Python's: a seeded demo is repeatable in itself,
//! not the same match as the Python's).

use crate::game::{empty_state, merge, ult_max, weapon_price, SIDES};
use rand::rngs::StdRng;
use rand::seq::IndexedRandom;
use rand::{Rng, SeedableRng};
use scc_core::util::monotonic;
use serde_json::{json, Value};

pub const BUY_TIME: f64 = 30.0;
pub const ROUND_TIME: f64 = 100.0;
pub const SPIKE_TIME: f64 = 45.0;
pub const END_TIME: f64 = 7.0;
pub const DEMO_AGENTS: [[&str; 5]; 2] = [["Jett", "Sova", "Omen", "Killjoy", "Fade"], ["Raze", "Viper", "Skye", "Cypher", "Breach"]];
pub const DEMO_NAMES: [[&str; 5]; 2] = [["Ace", "Bolt", "Cipher", "Dash", "Echo"], ["Flux", "Grit", "Halo", "Ion", "Jinx"]];
pub const RIFLES: [&str; 2] = ["Vandal", "Phantom"];

pub struct DemoGame {
    pub speed: f64,
    pub team_size: i64,
    rng: StdRng,
    pub attack_first: String,
    pub state: Value,
    loss_streak: [i64; 2],
    last: Option<f64>,
    bought: bool,
}

fn side_i(s: &str) -> usize {
    if s == "left" {
        0
    } else {
        1
    }
}

fn other(s: &str) -> &'static str {
    if s == "left" {
        "right"
    } else {
        "left"
    }
}

fn i(v: &Value) -> i64 {
    v.as_i64().unwrap_or_else(|| v.as_f64().unwrap_or(0.0) as i64)
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

/// A number as Python keeps it: whole ints stay ints (`max(0, timer - dt)`).
fn num(x: f64) -> Value {
    json!(x)
}

impl DemoGame {
    pub fn new(speed: f64, seed: Option<u64>, attack_first: &str, map_name: &str, team_size: i64) -> DemoGame {
        let rng = match seed {
            Some(s) => StdRng::seed_from_u64(s),
            None => StdRng::from_os_rng(),
        };
        let mut g = DemoGame {
            speed,
            team_size: if team_size == 2 { 2 } else { 5 },
            rng,
            attack_first: attack_first.to_string(),
            state: Value::Null,
            loss_streak: [0, 0],
            last: None,
            bought: false,
        };
        g.reset(map_name);
        g
    }

    /// `__init__`'s match part (also how a finished match starts again).
    fn reset(&mut self, map_name: &str) {
        let mut state = empty_state();
        state["connected"] = json!(true);
        state["match"]["map"] = json!(map_name);
        let mut players = Vec::new();
        for (t, side) in SIDES.iter().enumerate() {
            for n in 0..self.team_size as usize {
                let agent = DEMO_AGENTS[t][n];
                players.push(json!({"team": side, "slot": n + 1, "name": DEMO_NAMES[t][n], "agent": agent,
                                    "ult_max": ult_max(agent), "credits": 800}));
            }
        }
        self.state = merge(&state, &json!({"players": players}));
        self.loss_streak = [0, 0];
        self.last = None;
        self.new_round();
    }

    // --- the source interface (as used by the app) ------------------------

    pub fn fetch(&mut self) -> Value {
        let now = monotonic();
        let dt = match self.last {
            None => 0.0,
            Some(l) => (now - l) * self.speed,
        };
        self.last = Some(now);
        self.advance(dt);
        self.state.clone()
    }

    /// Run the match forward (in game seconds), a second at a time.
    pub fn advance(&mut self, mut seconds: f64) {
        while seconds > 0.0 {
            let step = seconds.min(1.0);
            self.tick(step);
            seconds -= step;
        }
    }

    // --- the match --------------------------------------------------------

    /// Indexes of the players (in the state's list) on `side` / alive or not.
    fn players(&self, side: Option<&str>, alive: Option<bool>) -> Vec<usize> {
        let ps = self.state["players"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        (0..ps.len())
            .filter(|&k| {
                let p = &ps[k];
                i(&p["slot"]) <= self.team_size
                    && side.map(|s| p["team"] == s).unwrap_or(true)
                    && alive.map(|a| p["alive"] == a).unwrap_or(true)
            })
            .collect()
    }

    fn p(&mut self, k: usize) -> &mut Value {
        &mut self.state["players"][k]
    }

    fn attackers(&self, round_no: i64) -> String {
        let first = self.attack_first.clone();
        let o = other(&first).to_string();
        if round_no <= 12 {
            return first;
        }
        if round_no <= 24 {
            return o;
        }
        if round_no % 2 != 0 {
            first
        } else {
            o
        } // overtime swaps every round
    }

    fn new_round(&mut self) {
        let round = i(&self.state["match"]["round"]) + 1;
        self.state["match"]["round"] = json!(round);
        if round == 1 || round == 13 || (round > 24 && round % 2 != 0) {
            for k in self.players(None, None) {
                let p = self.p(k);
                p["credits"] = json!(if round == 1 || round == 13 { 800 } else { 5000 });
                p["weapon"] = json!("Classic");
                p["shield"] = json!(0);
                p["regen_shield"] = json!(false);
                p["abilities"] = json!({"C": [0, 2], "Q": [0, 1], "E": [1, 1]});
            }
        }
        let atk = self.attackers(round);
        let m = &mut self.state["match"];
        m["attackers"] = json!(atk);
        m["phase"] = json!("buy");
        m["timer"] = json!(BUY_TIME as i64);
        m["round_winner"] = json!("");
        m["win_type"] = json!("");
        m["spike"] = json!({"state": "carried", "timer": 0, "carrier": null});
        for k in self.players(None, None) {
            let used = {
                let p = self.p(k);
                p["alive"] = json!(true);
                p["health"] = json!(100);
                p["spike"] = json!(false);
                scc_core::pyjson::truthy(&p["shield"])
            };
            if used && self.rng.random::<f64>() < 0.5 {
                let p = self.p(k);
                p["shield"] = json!(0); // used up last round
                p["regen_shield"] = json!(false);
            }
        }
        let atks = self.players(Some(&atk), None);
        if let Some(&c) = atks.choose(&mut self.rng) {
            self.state["players"][c]["spike"] = json!(true);
            let carrier = json!([self.state["players"][c]["team"], self.state["players"][c]["slot"]]);
            self.state["match"]["spike"]["carrier"] = carrier;
        }
        self.bought = false;
    }

    fn buy(&mut self) {
        for k in self.players(None, None) {
            let (money, weapon, agent, shield, slot) = {
                let p = &self.state["players"][k];
                (i(&p["credits"]), p["weapon"].as_str().unwrap_or("").to_string(), p["agent"].as_str().unwrap_or("").to_string(), i(&p["shield"]), i(&p["slot"]))
            };
            let good = RIFLES.contains(&weapon.as_str()) || weapon == "Operator";
            let gun: String = if money >= 3900 && !good {
                if (agent == "Jett" || agent == "Chamber") && money >= 5700 {
                    "Operator".into()
                } else {
                    RIFLES.choose(&mut self.rng).unwrap().to_string()
                }
            } else if money >= 3900 || good {
                weapon.clone()
            } else if money >= 2400 {
                ["Spectre", "Bulldog", "Guardian", "Marshal"].choose(&mut self.rng).unwrap().to_string()
            } else if money >= 800 {
                ["Sheriff", "Ghost", "Classic"].choose(&mut self.rng).unwrap().to_string()
            } else {
                weapon.clone()
            };
            let mut credits = money;
            let p = self.p(k);
            if gun != weapon {
                credits -= weapon_price(&gun).unwrap_or(0);
                p["weapon"] = json!(gun);
            }
            if credits >= 1000 && shield < 50 {
                credits -= 1000;
                p["shield"] = json!(50);
                p["regen_shield"] = json!(false);
            } else if credits >= 650 && shield < 25 && slot % 2 != 0 {
                credits -= 650;
                p["shield"] = json!(25);
                p["regen_shield"] = json!(true); // regen shield
            } else if credits >= 400 && shield < 25 {
                credits -= 400;
                p["shield"] = json!(25);
            }
            for key in ["C", "Q"] {
                let mut have = i(&p["abilities"][key][0]);
                let most = i(&p["abilities"][key][1]);
                while have < most && credits >= 250 {
                    credits -= 250;
                    have += 1;
                }
                p["abilities"][key] = json!([have, most]);
            }
            p["credits"] = json!(credits);
        }
        self.bought = true;
    }

    fn tick(&mut self, dt: f64) {
        let timer = (f(&self.state["match"]["timer"]) - dt).max(0.0);
        self.state["match"]["timer"] = num(timer);
        let phase = self.state["match"]["phase"].as_str().unwrap_or("").to_string();
        if phase == "buy" {
            if !self.bought && timer < BUY_TIME - 5.0 {
                self.buy();
            }
            if timer <= 0.0 {
                self.state["match"]["phase"] = json!("combat");
                self.state["match"]["timer"] = json!(ROUND_TIME as i64);
            }
        } else if phase == "combat" {
            self.fight(dt);
        } else if phase == "end" && timer <= 0.0 {
            let (l, r) = (i(&self.state["match"]["score"]["left"]), i(&self.state["match"]["score"]["right"]));
            if l.max(r) >= 13 && (l - r).abs() >= 2 {
                let map = self.state["match"]["map"].as_str().unwrap_or("").to_string();
                self.reset(&map);
            } else {
                self.new_round();
            }
        }
        self.spectate();
    }

    fn fight(&mut self, dt: f64) {
        let atk_s = self.state["match"]["attackers"].as_str().unwrap_or("").to_string();
        let atk = atk_s.as_str();
        let dfn = other(atk);
        // Abilities get used early in the round.
        for k in self.players(None, Some(true)) {
            for key in ["C", "Q", "E"] {
                let have = i(&self.state["players"][k]["abilities"][key][0]);
                let most = i(&self.state["players"][k]["abilities"][key][1]);
                if have != 0 && self.rng.random::<f64>() < 0.02 * dt {
                    self.state["players"][k]["abilities"][key] = json!([have - 1, most]);
                }
            }
            let p = &self.state["players"][k];
            if i(&p["ult_points"]) >= i(&p["ult_max"]) && self.rng.random::<f64>() < 0.01 * dt {
                self.state["players"][k]["ult_points"] = json!(0);
            }
        }
        // Chip damage and the odd duel.
        for k in self.players(None, Some(true)) {
            if self.rng.random::<f64>() < 0.05 * dt {
                let hit = self.rng.random_range(10..=40);
                let h = i(&self.state["players"][k]["health"]);
                self.state["players"][k]["health"] = json!(1.max(h - hit));
            }
        }
        if self.rng.random::<f64>() < 0.09 * dt {
            let killer_side = *[atk, dfn].choose(&mut self.rng).unwrap();
            let victims = self.players(Some(other(killer_side)), Some(true));
            let killers = self.players(Some(killer_side), Some(true));
            if !victims.is_empty() && !killers.is_empty() {
                let v = *victims.choose(&mut self.rng).unwrap();
                let k = *killers.choose(&mut self.rng).unwrap();
                self.kill(k, v);
            }
        }
        // The spike.
        let spike_state = self.state["match"]["spike"]["state"].as_str().unwrap_or("").to_string();
        let timer = f(&self.state["match"]["timer"]);
        if spike_state == "carried" && timer < ROUND_TIME - 25.0 && self.rng.random::<f64>() < 0.04 * dt {
            let carrier = self.players(Some(atk), Some(true)).into_iter().find(|&k| self.state["players"][k]["spike"] == true);
            if let Some(c) = carrier {
                let cr = i(&self.state["players"][c]["credits"]);
                self.state["players"][c]["spike"] = json!(false);
                self.state["players"][c]["credits"] = json!(cr + 300);
                let sp = &mut self.state["match"]["spike"];
                sp["state"] = json!("planted");
                sp["timer"] = json!(SPIKE_TIME as i64);
                sp["carrier"] = Value::Null;
                self.state["match"]["timer"] = json!(SPIKE_TIME as i64);
            }
        } else if spike_state == "planted" {
            self.state["match"]["spike"]["timer"] = self.state["match"]["timer"].clone();
            if !self.players(Some(dfn), Some(true)).is_empty() && self.rng.random::<f64>() < 0.015 * dt {
                self.state["match"]["spike"]["state"] = json!("defused");
                return self.end_round(dfn, "Deactivation");
            }
        }
        // How the round ends.
        let planted = self.state["match"]["spike"]["state"] == "planted";
        if self.players(Some(dfn), Some(true)).is_empty() {
            return self.end_round(atk, if planted { "Detonation" } else { "Elimination" });
        }
        if self.players(Some(atk), Some(true)).is_empty() && !planted {
            return self.end_round(dfn, "Elimination");
        }
        if f(&self.state["match"]["timer"]) <= 0.0 {
            if planted {
                self.state["match"]["spike"]["state"] = json!("detonated");
                return self.end_round(atk, "Detonation");
            }
            self.end_round(dfn, "Time")
        }
    }

    fn kill(&mut self, killer: usize, victim: usize) {
        let had_spike;
        let vteam;
        {
            let v = self.p(victim);
            v["alive"] = json!(false);
            v["health"] = json!(0);
            v["shield"] = json!(0);
            v["regen_shield"] = json!(false);
            v["deaths"] = json!(i(&v["deaths"]) + 1);
            v["ult_points"] = json!(i(&v["ult_max"]).min(i(&v["ult_points"]) + 1));
            had_spike = v["spike"] == true;
            vteam = v["team"].as_str().unwrap_or("").to_string();
        }
        if had_spike {
            self.state["players"][victim]["spike"] = json!(false);
            let alive = self.players(Some(&vteam), Some(true));
            if let Some(&c) = alive.choose(&mut self.rng) {
                // someone picks it up
                self.state["players"][c]["spike"] = json!(true);
                let carrier = json!([self.state["players"][c]["team"], self.state["players"][c]["slot"]]);
                self.state["match"]["spike"]["carrier"] = carrier;
            }
        }
        let kteam = self.state["players"][killer]["team"].as_str().unwrap_or("").to_string();
        {
            let k = self.p(killer);
            k["kills"] = json!(i(&k["kills"]) + 1);
        }
        // The observer follows whoever gets the kill.
        let obs = json!({"team": self.state["players"][killer]["team"], "slot": self.state["players"][killer]["slot"]});
        self.state["match"]["observed"] = obs;
        {
            let k = self.p(killer);
            k["credits"] = json!(9000.min(i(&k["credits"]) + 200));
            k["ult_points"] = json!(i(&k["ult_max"]).min(i(&k["ult_points"]) + 1));
        }
        let mates: Vec<usize> = self.players(Some(&kteam), Some(true)).into_iter().filter(|&m| m != killer).collect();
        if !mates.is_empty() && self.rng.random::<f64>() < 0.4 {
            let m = *mates.choose(&mut self.rng).unwrap();
            let a = i(&self.state["players"][m]["assists"]);
            self.state["players"][m]["assists"] = json!(a + 1);
        }
    }

    /// Someone's always spectated: a living player (a new one once the one
    /// watched dies, or at the start of each round).
    fn spectate(&mut self) {
        let o = self.state["match"].get("observed").cloned().unwrap_or(Value::Null);
        let cur = if o.is_object() {
            self.players(None, None).into_iter().find(|&k| {
                let p = &self.state["players"][k];
                p["team"] == o["team"] && p["slot"] == o["slot"]
            })
        } else {
            None
        };
        let pick = match cur {
            None => true,
            Some(k) => self.state["players"][k]["alive"] != true && self.state["match"]["phase"] == "combat" && self.rng.random::<f64>() < 0.3,
        };
        if pick {
            let alive = self.players(None, Some(true));
            if let Some(&k) = alive.choose(&mut self.rng) {
                let obs = json!({"team": self.state["players"][k]["team"], "slot": self.state["players"][k]["slot"]});
                self.state["match"]["observed"] = obs;
            }
        }
    }

    fn end_round(&mut self, winner: &str, how: &str) {
        let loser = other(winner);
        {
            let m = &mut self.state["match"];
            m["phase"] = json!("end");
            m["timer"] = json!(END_TIME as i64);
            m["round_winner"] = json!(winner);
            m["win_type"] = json!(how);
            m["score"][winner] = json!(i(&m["score"][winner]) + 1);
            if let Some(r) = m["rounds"].as_array_mut() {
                r.push(json!({"winner": winner, "win_type": how}));
            }
        }
        self.loss_streak[side_i(winner)] = 0;
        let ls = &mut self.loss_streak[side_i(loser)];
        *ls = (*ls + 1).min(2);
        let streak = *ls;
        for k in self.players(None, None) {
            let lucky = self.rng.random::<f64>() < 0.3;
            let p = self.p(k);
            let mut c = i(&p["credits"]);
            if p["team"] == winner {
                c += 3000;
            } else {
                c += 1900 + 500 * (streak - 1);
            }
            p["credits"] = json!(c.min(9000));
            if p["alive"] == false {
                p["weapon"] = json!("Classic");
            }
            let up = i(&p["ult_points"]);
            p["ult_points"] = json!(i(&p["ult_max"]).min(if lucky { up + 1 } else { up }));
        }
    }
}
