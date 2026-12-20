//! Port of apps/rlhud/rlhud/demo.py: a made-up 3v3, sent as the Stats API
//! would send it (UpdateState many times a second, and events: shots, saves,
//! demos, goals with their replays), so the HUD can be tried without the
//! game. (Its dice are Rust's, not Python's `random`: the same kind of
//! match, not the same one.)

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const BLUE: [&str; 3] = ["DRALII", "KIILEERRZ", "RW9"];
pub const ORANGE: [&str; 3] = ["ATOMIC", "BEASTMODE", "DANIEL"];

pub type SendFn = Box<dyn Fn(&str, &Value) + Send>;

struct Match {
    send: SendFn,
    rate: f64,
    speed: f64,
    rng: StdRng,
    players: Vec<Map<String, Value>>,
    score: [i64; 2],
    clock: f64,
    target: usize,
    state: &'static str,
    state_until: f64,
    replay: bool,
    demolished_until: BTreeMap<usize, f64>,
}

/// `DemoMatch`: started with [`DemoMatch::start`], stopped with [`DemoMatch::stop`].
pub struct DemoMatch {
    stop: Arc<AtomicBool>,
    wake: Arc<scc_core::signal::Signal>,
}

impl DemoMatch {
    pub fn start(send: SendFn, rate: f64, seed: Option<u64>, speed: f64) -> DemoMatch {
        let stop = Arc::new(AtomicBool::new(false));
        let wake = Arc::new(scc_core::signal::Signal::new());
        let rng = match seed {
            Some(s) => StdRng::seed_from_u64(s),
            None => StdRng::from_os_rng(),
        };
        let names: Vec<&str> = BLUE.iter().chain(ORANGE.iter()).copied().collect();
        let players = names
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let v = json!({"Name": n, "PrimaryId": format!("Epic|{}|0", i), "Shortcut": i + 1, "TeamNum": if i < 3 { 0 } else { 1 },
                               "Score": 0, "Goals": 0, "Shots": 0, "Assists": 0, "Saves": 0, "Touches": 0, "CarTouches": 0,
                               "Demos": 0, "Boost": 33, "Speed": 0, "bBoosting": false, "bOnGround": true, "bOnWall": false,
                               "bPowersliding": false, "bDemolished": false, "bSupersonic": false, "bHasCar": true});
                v.as_object().unwrap().clone()
            })
            .collect();
        let m = Match {
            send,
            rate,
            speed,
            rng,
            players,
            score: [0, 0],
            clock: 300.0,
            target: 0,
            state: "countdown",
            state_until: 3.0,
            replay: false,
            demolished_until: BTreeMap::new(),
        };
        let (s, w) = (stop.clone(), wake.clone());
        let _ = std::thread::Builder::new().name("demo".into()).spawn(move || m.run(&s, &w));
        DemoMatch { stop, wake }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.wake.notify();
    }

    pub fn running(&self) -> bool {
        !self.stop.load(Ordering::SeqCst)
    }
}

impl Drop for DemoMatch {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Match {
    fn r#ref(&self, i: usize) -> Value {
        let p = &self.players[i];
        json!({"Name": p["Name"], "Shortcut": p["Shortcut"], "TeamNum": p["TeamNum"]})
    }

    fn event(&self, name: &str, data: Value) {
        let mut m = Map::new();
        m.insert("MatchGuid".into(), json!("DEMO"));
        if let Value::Object(d) = data {
            m.extend(d);
        }
        (self.send)(name, &Value::Object(m));
    }

    fn update_state(&mut self) {
        let players: Vec<Value> = self
            .players
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mut p = p.clone();
                p.insert("bDemolished".into(), json!(self.demolished_until.contains_key(&i)));
                Value::Object(p)
            })
            .collect();
        let ball: f64 = self.rng.random_range(300.0..2500.0);
        let data = json!({"MatchGuid": "DEMO", "Players": players, "Game": {
            "Teams": [{"Name": "BLUE", "TeamNum": 0, "Score": self.score[0], "ColorPrimary": "1873FF", "ColorSecondary": "0A3C8C"},
                      {"Name": "ORANGE", "TeamNum": 1, "Score": self.score[1], "ColorPrimary": "C26418", "ColorSecondary": "7A3A0A"}],
            "TimeSeconds": crate::py::round0(self.clock), "bOvertime": false, "Ball": {"Speed": ball, "TeamNum": 0},
            "bReplay": self.replay, "bHasWinner": false, "Winner": "", "Arena": "Stadium_P",
            "bHasTarget": true, "Target": self.r#ref(self.target)}});
        (self.send)("UpdateState", &data);
    }

    fn run(mut self, stop: &AtomicBool, wake: &scc_core::signal::Signal) {
        self.event("MatchCreated", json!({}));
        self.event("MatchInitialized", json!({}));
        self.event("CountdownBegin", json!({}));
        let mut t_prev = scc_core::util::monotonic();
        let mut since_switch = 0.0;
        while !stop.load(Ordering::SeqCst) {
            let now = scc_core::util::monotonic();
            let dt = (now - t_prev) * self.speed;
            t_prev = now;
            self.step(dt);
            since_switch += dt;
            let limit: f64 = self.rng.random_range(5.0..9.0);
            if since_switch > limit && !self.replay {
                since_switch = 0.0;
                self.target = self.rng.random_range(0..6);
            }
            self.update_state();
            // (self._stop.wait(1 / self.rate))
            let until = scc_core::util::monotonic() + 1.0 / self.rate;
            while !stop.load(Ordering::SeqCst) {
                let left = until - scc_core::util::monotonic();
                if left <= 0.0 {
                    break;
                }
                wake.wait(std::time::Duration::from_secs_f64(left));
            }
        }
    }

    fn step(&mut self, dt: f64) {
        self.state_until -= dt;
        for i in 0..6 {
            if let Some(left) = self.demolished_until.get_mut(&i) {
                *left -= dt;
                if *left <= 0.0 {
                    self.demolished_until.remove(&i);
                    self.players[i].insert("Boost".into(), json!(33));
                }
                continue;
            }
            let boost = self.players[i]["Boost"].as_f64().unwrap_or(0.0);
            let delta: f64 = self.rng.random_range(-40.0..34.0);
            self.players[i].insert("Boost".into(), json!((boost + delta * dt).clamp(0.0, 100.0) as i64));
            if self.rng.random::<f64>() < 0.15 * dt {
                self.players[i].insert("Boost".into(), json!(100));
            }
            let speed: f64 = self.rng.random_range(800.0..2300.0);
            self.players[i].insert("Speed".into(), json!(speed));
            self.players[i].insert("bSupersonic".into(), json!(speed > 2200.0));
        }
        match self.state {
            "countdown" => {
                if self.state_until <= 0.0 {
                    self.state = "live";
                    self.replay = false;
                    self.event("RoundStarted", json!({}));
                }
                return;
            }
            "replay" => {
                if self.state_until <= 0.0 {
                    self.event("GoalReplayEnd", json!({}));
                    self.state = "countdown";
                    self.state_until = 3.0;
                    self.replay = false;
                    self.event("CountdownBegin", json!({}));
                }
                return;
            }
            "goal" => {
                if self.state_until <= 0.0 {
                    self.state = "replay";
                    self.state_until = 6.0;
                    self.replay = true;
                    self.event("GoalReplayStart", json!({}));
                }
                return;
            }
            _ => {}
        }
        // Live: the clock runs, and things happen.
        let before = self.clock as i64;
        self.clock = (self.clock - dt).max(0.0);
        if self.clock as i64 != before {
            self.event("ClockUpdatedSeconds", json!({"TimeSeconds": self.clock as i64, "bOvertime": false}));
        }
        if self.clock <= 0.0 {
            let winner = if self.score[0] >= self.score[1] { 0 } else { 1 };
            self.event("MatchEnded", json!({"WinnerTeamNum": winner}));
            self.clock = 300.0;
            self.score = [0, 0];
            for p in self.players.iter_mut() {
                for k in ["Score", "Goals", "Shots", "Assists", "Saves", "Demos"] {
                    p.insert(k.into(), json!(0));
                }
            }
            self.state = "countdown";
            self.state_until = 4.0;
            self.event("CountdownBegin", json!({}));
            return;
        }
        if self.rng.random::<f64>() < 0.25 * dt {
            let i = self.rng.random_range(0..6);
            self.shot(i);
        }
        if self.rng.random::<f64>() < 0.06 * dt {
            let a = self.rng.random_range(0..6);
            let team = self.players[a]["TeamNum"].clone();
            let victims: Vec<usize> = (0..6).filter(|i| self.players[*i]["TeamNum"] != team && !self.demolished_until.contains_key(i)).collect();
            if !victims.is_empty() {
                let v = victims[self.rng.random_range(0..victims.len())];
                add(&mut self.players[a], "Demos", 1);
                add(&mut self.players[a], "Score", 25);
                self.demolished_until.insert(v, 3.0);
                self.event("StatfeedEvent", json!({"EventName": "Demolish", "Type": "Demolition",
                                                   "MainTarget": self.r#ref(a), "SecondaryTarget": self.r#ref(v)}));
            }
        }
    }

    fn shot(&mut self, i: usize) {
        add(&mut self.players[i], "Shots", 1);
        add(&mut self.players[i], "Score", 20);
        self.event("StatfeedEvent", json!({"EventName": "Shot", "Type": "Shot on Goal", "MainTarget": self.r#ref(i)}));
        let team = self.players[i]["TeamNum"].as_i64().unwrap_or(0) as usize;
        let defenders: Vec<usize> = (0..6).filter(|k| self.players[*k]["TeamNum"].as_i64() != Some(team as i64)).collect();
        if self.rng.random::<f64>() < 0.55 {
            let k = defenders[self.rng.random_range(0..defenders.len())];
            add(&mut self.players[k], "Saves", 1);
            add(&mut self.players[k], "Score", 50);
            self.event("StatfeedEvent", json!({"EventName": "Save", "Type": "Save", "MainTarget": self.r#ref(k)}));
            return;
        }
        // Goal.
        add(&mut self.players[i], "Goals", 1);
        add(&mut self.players[i], "Score", 100);
        self.score[team] += 1;
        let mates: Vec<usize> = (0..6).filter(|k| self.players[*k]["TeamNum"].as_i64() == Some(team as i64) && *k != i).collect();
        let assister = if self.rng.random::<f64>() < 0.6 { Some(mates[self.rng.random_range(0..mates.len())]) } else { None };
        let speed: f64 = self.rng.random_range(1800.0..3200.0);
        let mut data = json!({"GoalSpeed": speed, "GoalTime": 300.0 - self.clock, "ImpactLocation": {"X": 0, "Y": 5120, "Z": 300},
                              "Scorer": self.r#ref(i), "BallLastTouch": {"Player": self.r#ref(i), "Speed": 2400}});
        if let Some(a) = assister {
            add(&mut self.players[a], "Assists", 1);
            add(&mut self.players[a], "Score", 50);
            data["Assister"] = self.r#ref(a);
        }
        self.event("StatfeedEvent", json!({"EventName": "Goal", "Type": "Goal", "MainTarget": self.r#ref(i)}));
        if let Some(a) = assister {
            self.event("StatfeedEvent", json!({"EventName": "Assist", "Type": "Assist", "MainTarget": self.r#ref(a)}));
        }
        self.event("GoalScored", data);
        self.target = i;
        self.state = "goal";
        self.state_until = 2.5;
    }
}

fn add(p: &mut Map<String, Value>, k: &str, n: i64) {
    let v = p.get(k).and_then(Value::as_i64).unwrap_or(0) + n;
    p.insert(k.into(), json!(v));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::GameState;

    // (tests/test_rl.py GameTests.test_demo_match_plays)
    #[test]
    fn demo_match_plays() {
        let g = Arc::new(GameState::new());
        let g2 = g.clone();
        let demo = DemoMatch::start(Box::new(move |e, d| {
            let _ = g2.apply(e, d, None);
        }), 30.0, Some(3), 40.0);
        let t0 = std::time::Instant::now();
        while t0.elapsed().as_secs() < 8 && g.snapshot(None)["events"].as_array().unwrap().is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        demo.stop();
        let s = g.snapshot(None);
        assert_eq!(s["players"].as_array().unwrap().len(), 6);
        assert!(!s["events"].as_array().unwrap().is_empty());
    }
}
