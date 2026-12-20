//! Port of apps/rlhud/rlhud/game.py: the match, as the Stats API (or the
//! demo) tells it: built up from UpdateState and the events, and handed to
//! the overlay as a snapshot.

use crate::py::{self, fnum, get, get_or, or, round0, round_n, team_of};
use parking_lot::Mutex;
use scc_core::pyjson::{dumps, truthy};
use serde_json::{json, Map, Value};

/// Statfeed events shown by a player's name (EventName -> icon). Others are ignored.
pub fn event_icon(name: &str) -> Option<&'static str> {
    Some(match name {
        "Goal" | "AerialGoal" | "BicycleGoal" | "LongGoal" | "TurtleGoal" | "BackwardsGoal" | "HatTrick" | "OvertimeGoal"
        | "PoolShot" => "goal",
        "Shot" => "shot",
        "Save" | "EpicSave" | "Savior" => "save",
        "Assist" | "Playmaker" => "assist",
        "Demolish" | "Demolition" => "demo",
        _ => return None,
    })
}

/// How long an event's icon stays by the name.
pub const EVENT_SECONDS: f64 = 6.0;
pub const GOAL_SECONDS: f64 = 8.0;

/// Speeds: the Stats API sends km/h, older feeds Unreal units/s (1 uu/s =
/// 0.036 km/h). Ball and car speeds in km/h never pass about 250, so a value
/// well above that is uu/s.
pub const UU_ABOVE: f64 = 300.0;

/// `kmh(value, uu)`: a speed from the game, in km/h.
pub fn kmh(value: &Value, uu: bool) -> f64 {
    let v = if truthy(value) { py::float(value) } else { Some(0.0) };
    let Some(v) = v.map(f64::abs) else { return 0.0 };
    if uu || v > UU_ABOVE {
        v * 0.036
    } else {
        v
    }
}

/// `_player_ref(p)`: {"name", "team", "shortcut"}.
pub fn player_ref(p: &Value) -> Value {
    json!({"name": or(get(p, "Name"), &json!("")), "team": get(p, "TeamNum"), "shortcut": get(p, "Shortcut")})
}

/// The match (`GameState`'s attributes).
#[derive(Clone, Debug)]
pub struct Game {
    pub players: Vec<Value>,
    /// Everyone seen this match, by team and id/name: a player who leaves
    /// keeps their last stats (marked "left") until the next match.
    roster: Map<String, Value>,
    /// most players seen at once on each team this match
    peak: [usize; 2],
    pub teams: [Value; 2],
    pub clock: i64,
    pub overtime: bool,
    pub target: Value,
    pub replay: bool,
    /// none, countdown, live, goal, replay, paused, ended, podium
    pub phase: String,
    pub winner: Value,
    pub arena: Value,
    /// recent statfeed events
    pub events: Vec<Value>,
    /// the last goal
    pub goal: Value,
    pub ball_speed: i64,
    /// this feed sends speeds in uu/s (seen one over UU_ABOVE)
    uu: bool,
    pub updated: f64,
    pub match_guid: String,
    event_id: i64,
    pub version: u64,
}

impl Default for Game {
    fn default() -> Self {
        let mut g = Game {
            players: vec![],
            roster: Map::new(),
            peak: [0, 0],
            teams: [Value::Null, Value::Null],
            clock: 300,
            overtime: false,
            target: Value::Null,
            replay: false,
            phase: "none".into(),
            winner: Value::Null,
            arena: json!(""),
            events: vec![],
            goal: Value::Null,
            ball_speed: 0,
            uu: false,
            updated: 0.0,
            match_guid: String::new(),
            event_id: 0,
            version: 0,
        };
        g.reset();
        g
    }
}

fn int_err(v: &Value) -> String {
    match v {
        Value::String(s) => format!("invalid literal for int() with base 10: '{}'", s),
        other => format!("int() argument must be a string, a bytes-like object or a real number, not '{}'", py::type_name(other)),
    }
}

impl Game {
    pub fn reset(&mut self) {
        self.players = vec![];
        self.roster = Map::new();
        self.peak = [0, 0];
        self.teams = [json!({"name": "", "score": 0, "color": ""}), json!({"name": "", "score": 0, "color": ""})];
        self.clock = 300;
        self.overtime = false;
        self.target = Value::Null;
        self.replay = false;
        self.phase = "none".into();
        self.winner = Value::Null;
        self.arena = json!("");
        self.events = vec![];
        self.goal = Value::Null;
        self.ball_speed = 0;
        self.uu = false;
        self.updated = 0.0;
        self.match_guid = String::new();
        self.event_id = 0;
    }

    /// One Stats API message (`apply`, under the lock).
    pub fn apply(&mut self, event: &str, data: &Value, now: f64) -> Result<(), String> {
        match event {
            "UpdateState" => self.update(data)?,
            "MatchCreated" | "MatchInitialized" => {
                if event == "MatchCreated" {
                    self.reset();
                }
                self.phase = "countdown".into();
            }
            "CountdownBegin" => {
                self.phase = "countdown".into();
                self.replay = false;
            }
            "RoundStarted" => {
                self.phase = "live".into();
                self.replay = false;
            }
            "ClockUpdatedSeconds" => {
                let v = get_or(data, "TimeSeconds", json!(self.clock));
                self.clock = py::int(&v).ok_or_else(|| int_err(&v))?;
                self.overtime = truthy(get(data, "bOvertime"));
            }
            "GoalScored" => {
                let scorer = player_ref(get(data, "Scorer"));
                let assister = if truthy(get(data, "Assister")) { player_ref(get(data, "Assister")) } else { Value::Null };
                let speed = round_n(self.goal_speed(data), 1);
                let team = scorer["team"].clone();
                self.goal = json!({"scorer": scorer, "assister": assister, "speed": fnum(speed), "team": team, "at": fnum(now)});
                self.phase = "goal".into();
            }
            "GoalReplayStart" => {
                self.phase = "replay".into();
                self.replay = true;
            }
            "GoalReplayEnd" | "GoalReplayWillEnd" => {
                self.replay = event == "GoalReplayWillEnd";
                if event == "GoalReplayEnd" {
                    self.phase = "countdown".into();
                }
            }
            "MatchPaused" => self.phase = "paused".into(),
            "MatchUnpaused" => self.phase = "live".into(),
            "MatchEnded" => {
                self.phase = "ended".into();
                self.winner = get(data, "WinnerTeamNum").clone();
            }
            "PodiumStart" => self.phase = "podium".into(),
            "MatchDestroyed" => {
                // (the lobby closed or everyone left: keep the last stats and score
                // on show; the next match's MatchCreated clears them)
                if self.phase != "ended" && self.phase != "podium" {
                    self.phase = "ended".into();
                }
                self.replay = false;
                self.target = Value::Null;
            }
            "StatfeedEvent" => {
                let name = get(data, "EventName");
                let icon = if truthy(name) { name.as_str().and_then(event_icon) } else { None };
                if let Some(icon) = icon {
                    self.event_id += 1;
                    let other = if truthy(get(data, "SecondaryTarget")) { player_ref(get(data, "SecondaryTarget")) } else { Value::Null };
                    self.events.push(json!({"id": self.event_id, "icon": icon, "name": name,
                                            "label": or(get(data, "Type"), name), "player": player_ref(get(data, "MainTarget")),
                                            "other": other, "at": fnum(now)}));
                }
            }
            "BallHit" => {
                let ball = get(data, "Ball");
                let s = self.speed(get(ball, "PostHitSpeed"));
                self.ball_speed = round0(s);
            }
            _ => return Ok(()),
        }
        self.updated = now;
        self.version += 1;
        Ok(())
    }

    fn speed(&mut self, value: &Value) -> f64 {
        let f = if truthy(value) { py::float(value) } else { Some(0.0) };
        if let Some(f) = f {
            if f.abs() > UU_ABOVE {
                self.uu = true;
            }
        }
        kmh(value, self.uu)
    }

    /// The goal's speed: GoalSpeed, else the last touch's speed (BallLastTouch.Speed).
    fn goal_speed(&mut self, data: &Value) -> f64 {
        let raw = py::float(get(data, "GoalSpeed")).unwrap_or(0.0);
        let raw = if raw == 0.0 || raw.is_nan() && false {
            let t = get(get(data, "BallLastTouch"), "Speed");
            if truthy(t) {
                t.clone()
            } else {
                json!(0)
            }
        } else {
            fnum(raw)
        };
        self.speed(&raw)
    }

    /// Clear the match by hand (the control panel's Clear stats).
    pub fn clear(&mut self, now: f64) {
        self.reset();
        self.updated = now;
        self.version += 1;
    }

    fn update(&mut self, data: &Value) -> Result<(), String> {
        let guid = py::s(or(get(data, "MatchGuid"), &json!("")));
        if !guid.is_empty() && !self.match_guid.is_empty() && guid != self.match_guid {
            // (a new match without a MatchCreated: start its stats afresh)
            self.reset();
        }
        if !guid.is_empty() {
            self.match_guid = guid;
        }
        let mut players = Vec::new();
        if let Some(list) = get(data, "Players").as_array() {
            for p in list {
                let speed = self.speed(get(p, "Speed"));
                players.push(json!({
                    "name": or(get(p, "Name"), &json!("")), "id": or(get(p, "PrimaryId"), &json!("")),
                    "shortcut": get(p, "Shortcut"),
                    "team": get_or(p, "TeamNum", json!(0)), "score": get_or(p, "Score", json!(0)),
                    "goals": get_or(p, "Goals", json!(0)),
                    "shots": get_or(p, "Shots", json!(0)), "assists": get_or(p, "Assists", json!(0)),
                    "saves": get_or(p, "Saves", json!(0)),
                    "touches": get_or(p, "Touches", json!(0)), "demos": get_or(p, "Demos", json!(0)),
                    "boost": or(get(p, "Boost"), &json!(0)), "speed": round0(speed),
                    "supersonic": truthy(get(p, "bSupersonic")), "demolished": truthy(get(p, "bDemolished")),
                    "has_car": get_or(p, "bHasCar", json!(true))}));
            }
        }
        let any_players = !players.is_empty();
        self.players = self.merge(players);
        let g = get(data, "Game");
        if let Some(teams) = get(g, "Teams").as_array() {
            for t in teams {
                if let Some(i) = team_of(get(t, "TeamNum")).filter(|_| matches!(get(t, "TeamNum"), Value::Number(_))) {
                    self.teams[i] = json!({"name": or(get(t, "Name"), &json!("")), "score": get_or(t, "Score", json!(0)),
                                           "color": or(get(t, "ColorPrimary"), &json!(""))});
                }
            }
        }
        if g.get("TimeSeconds").is_some() {
            let v = get(g, "TimeSeconds");
            self.clock = if truthy(v) { py::int(v).ok_or_else(|| int_err(v))? } else { 0 };
        }
        self.overtime = truthy(&get_or(g, "bOvertime", json!(self.overtime)));
        let replay = truthy(get(g, "bReplay"));
        if replay && !self.replay && self.phase != "replay" {
            self.phase = "replay".into();
        } else if !replay && self.phase == "replay" {
            self.phase = "countdown".into();
        }
        self.replay = replay;
        if truthy(get(g, "bHasWinner")) && self.phase != "podium" {
            self.phase = "ended".into();
        }
        if truthy(get(g, "Arena")) {
            self.arena = g["Arena"].clone();
        }
        let tgt = get(g, "Target");
        self.target = if truthy(get(g, "bHasTarget")) && truthy(get(tgt, "Name")) { player_ref(tgt) } else { Value::Null };
        let ball = get(g, "Ball");
        if !get(ball, "Speed").is_null() {
            let s = self.speed(&ball["Speed"]);
            self.ball_speed = round0(s);
        }
        if self.phase == "none" && any_players {
            self.phase = "live".into();
        }
        Ok(())
    }

    /// `_merge(present)`: those in the game now, plus those who left this
    /// match with their last stats, while their team has a free slot for them.
    fn merge(&mut self, present: Vec<Value>) -> Vec<Value> {
        let key = |p: &Value| -> String {
            let who = or(&p["id"], &p["name"]);
            dumps(&json!([p["team"], who]))
        };
        let mut here = std::collections::HashSet::new();
        for p in &present {
            let k = key(p);
            here.insert(k.clone());
            let mut q = p.clone();
            q["left"] = json!(false);
            self.roster.insert(k, q);
        }
        for team in 0..2 {
            let n = present.iter().filter(|p| py::eq_int(&p["team"], team as i64)).count();
            self.peak[team] = self.peak[team].max(n);
        }
        for (k, p) in self.roster.iter_mut() {
            if !here.contains(k) && !truthy(&p["left"]) {
                for (f, v) in [("left", json!(true)), ("boost", json!(0)), ("speed", json!(0)), ("supersonic", json!(false)),
                               ("demolished", json!(false)), ("has_car", json!(false))] {
                    p[f] = v;
                }
            }
        }
        let order = |p: &Value| -> (f64, String) {
            let s = if p["shortcut"].is_null() { 99.0 } else { py::num(&p["shortcut"]) };
            (s, py::s(&p["name"]).to_lowercase())
        };
        let mut out = Vec::new();
        for team in 0..2i64 {
            let mine: Vec<&Value> = self.roster.values().filter(|p| py::eq_int(&p["team"], team)).collect();
            let stay: Vec<&Value> = mine.iter().copied().filter(|p| !truthy(&p["left"])).collect();
            let mut gone: Vec<&Value> = mine.iter().copied().filter(|p| truthy(&p["left"])).collect();
            gone.sort_by(|a, b| py::num(&b["score"]).partial_cmp(&py::num(&a["score"])).unwrap_or(std::cmp::Ordering::Equal));
            let room = self.peak[team as usize].saturating_sub(stay.len());
            let mut both: Vec<&Value> = stay;
            both.extend(gone.into_iter().take(room));
            both.sort_by(|a, b| {
                let (x, y) = (order(a), order(b));
                x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| x.1.cmp(&y.1))
            });
            out.extend(both.into_iter().cloned());
        }
        out
    }

    /// `snapshot(now)`: what the overlay gets (old events dropped).
    pub fn snapshot(&mut self, now: f64) -> Value {
        self.events.retain(|e| now - py::num(&e["at"]) < EVENT_SECONDS);
        let goal = if !self.goal.is_null() && now - py::num(&self.goal["at"]) < GOAL_SECONDS { self.goal.clone() } else { Value::Null };
        let events: Vec<Value> = self
            .events
            .iter()
            .map(|e| {
                let mut e = e.clone();
                e["age"] = fnum(round_n(now - py::num(&e["at"]), 2));
                e
            })
            .collect();
        let age = if self.updated != 0.0 { fnum(round_n(now - self.updated, 1)) } else { Value::Null };
        json!({"phase": self.phase, "clock": self.clock, "overtime": self.overtime, "replay": self.replay,
               "teams": self.teams, "players": self.players, "target": self.target, "events": events, "goal": goal,
               // (the match's last goal, kept until the next match: the Gerrit 2026 design's bottom bar)
               "last_goal": self.goal, "winner": self.winner, "arena": self.arena,
               "ball_speed": self.ball_speed, "age": age, "version": self.version})
    }
}

/// `GameState`: the match behind its lock.
#[derive(Default)]
pub struct GameState {
    g: Mutex<Game>,
}

impl GameState {
    pub fn new() -> GameState {
        GameState::default()
    }
    pub fn apply(&self, event: &str, data: &Value, now: Option<f64>) -> Result<(), String> {
        let now = now.unwrap_or_else(scc_core::util::now);
        self.g.lock().apply(event, data, now)
    }
    pub fn reset(&self) {
        self.g.lock().reset();
    }
    pub fn clear(&self) {
        self.g.lock().clear(scc_core::util::now());
    }
    pub fn snapshot(&self, now: Option<f64>) -> Value {
        let now = now.unwrap_or_else(scc_core::util::now);
        self.g.lock().snapshot(now)
    }
    /// Runs `f` on the match under its lock (no copy).
    pub fn with<R>(&self, f: impl FnOnce(&Game) -> R) -> R {
        f(&self.g.lock())
    }
    pub fn version(&self) -> u64 {
        self.g.lock().version
    }
    pub fn phase(&self) -> String {
        self.g.lock().phase.clone()
    }
    pub fn match_guid(&self) -> String {
        self.g.lock().match_guid.clone()
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn update() -> Value {
        json!({
            "MatchGuid": "X", "Players": [
                {"Name": "ATOMIC", "Shortcut": 4, "TeamNum": 1, "Goals": 1, "Shots": 2, "Assists": 0, "Saves": 1, "Demos": 0, "Boost": 45},
                {"Name": "DRALII", "Shortcut": 1, "TeamNum": 0, "Goals": 0, "Shots": 1, "Assists": 1, "Saves": 0, "Demos": 2, "Boost": 100}],
            "Game": {"Teams": [{"Name": "BLUE", "TeamNum": 0, "Score": 4, "ColorPrimary": "1873FF"},
                               {"Name": "ORANGE", "TeamNum": 1, "Score": 1, "ColorPrimary": "C26418"}],
                     "TimeSeconds": 74, "bOvertime": false, "bReplay": false, "bHasTarget": true,
                     "Target": {"Name": "ATOMIC", "Shortcut": 4, "TeamNum": 1}, "Ball": {"Speed": 1000}, "Arena": "Stadium_P"}})
    }

    fn names(s: &Value) -> Vec<String> {
        s["players"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap().to_string()).collect()
    }

    // (tests/test_rl.py GameTests)
    #[test]
    fn state_and_events() {
        let g = GameState::new();
        g.apply("UpdateState", &update(), Some(100.0)).unwrap();
        let s = g.snapshot(Some(100.0));
        assert_eq!(names(&s), vec!["DRALII", "ATOMIC"]);
        assert_eq!((s["teams"][0]["score"].as_i64(), s["teams"][1]["score"].as_i64(), s["clock"].as_i64()), (Some(4), Some(1), Some(74)));
        assert_eq!(s["target"]["name"], "ATOMIC");
        assert_eq!(s["phase"], "live");
        g.apply("StatfeedEvent", &json!({"EventName": "Save", "Type": "Save", "MainTarget": {"Name": "ATOMIC", "TeamNum": 1}}), Some(101.0)).unwrap();
        g.apply("StatfeedEvent", &json!({"EventName": "Unknown", "MainTarget": {"Name": "ATOMIC", "TeamNum": 1}}), Some(101.0)).unwrap();
        let ev = g.snapshot(Some(102.0))["events"].clone();
        assert_eq!(ev.as_array().unwrap().iter().map(|e| e["icon"].as_str().unwrap()).collect::<Vec<_>>(), vec!["save"]);
        assert_eq!(g.snapshot(Some(110.0))["events"], json!([]));
        g.apply("GoalScored", &json!({"GoalSpeed": 2500, "Scorer": {"Name": "DRALII", "TeamNum": 0}}), Some(120.0)).unwrap();
        assert_eq!(g.snapshot(Some(121.0))["phase"], "goal");
        assert_eq!(g.snapshot(Some(121.0))["goal"]["speed"], json!(90.0));
        assert!(g.snapshot(Some(140.0))["goal"].is_null());
        assert_eq!(g.snapshot(Some(140.0))["last_goal"]["scorer"]["name"], "DRALII");
        g.apply("GoalReplayStart", &json!({}), Some(123.0)).unwrap();
        assert_eq!(g.snapshot(Some(123.0))["phase"], "replay");
        g.apply("GoalReplayEnd", &json!({}), Some(128.0)).unwrap();
        g.apply("RoundStarted", &json!({}), Some(131.0)).unwrap();
        assert_eq!(g.snapshot(Some(131.0))["phase"], "live");
    }

    fn upd(players: &[(&str, i64, i64)], guid: &str) -> Value {
        let ps: Vec<Value> = players
            .iter()
            .enumerate()
            .map(|(i, (n, t, g))| json!({"Name": n, "PrimaryId": n, "TeamNum": t, "Shortcut": i, "Goals": g, "Score": g * 100, "Boost": 50}))
            .collect();
        json!({"MatchGuid": guid, "Players": ps, "Game": {"Teams": [{"TeamNum": 0, "Score": 2}, {"TeamNum": 1, "Score": 1}], "TimeSeconds": 100}})
    }

    #[test]
    fn players_who_leave_keep_their_stats() {
        let g = GameState::new();
        g.apply("MatchCreated", &json!({}), Some(1.0)).unwrap();
        g.apply("UpdateState", &upd(&[("A", 0, 2), ("B", 0, 0), ("C", 1, 1), ("D", 1, 0)], "M1"), Some(2.0)).unwrap();
        g.apply("UpdateState", &upd(&[("A", 0, 2), ("C", 1, 1)], "M1"), Some(3.0)).unwrap();
        let s = g.snapshot(Some(3.0));
        let got: Vec<(String, i64, bool)> = s["players"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["name"].as_str().unwrap().into(), p["goals"].as_i64().unwrap(), p["left"].as_bool().unwrap()))
            .collect();
        assert_eq!(got, vec![("A".into(), 2, false), ("B".into(), 0, true), ("C".into(), 1, false), ("D".into(), 0, true)]);
        assert_eq!(s["players"][1]["boost"], 0);
        g.apply("UpdateState", &json!({"MatchGuid": "M1", "Players": []}), Some(4.0)).unwrap();
        g.apply("MatchDestroyed", &json!({}), Some(5.0)).unwrap();
        let s = g.snapshot(Some(5.0));
        assert_eq!(names(&s), vec!["A", "B", "C", "D"]);
        assert!(s["players"].as_array().unwrap().iter().all(|p| p["left"] == true));
        assert_eq!((s["teams"][0]["score"].as_i64(), s["teams"][1]["score"].as_i64(), s["phase"].as_str()), (Some(2), Some(1), Some("ended")));
        // a substitute takes the slot of the player who left
        let g = GameState::new();
        g.apply("UpdateState", &upd(&[("A", 0, 1), ("B", 0, 0)], "M1"), Some(1.0)).unwrap();
        g.apply("UpdateState", &upd(&[("A", 0, 1), ("E", 0, 0)], "M1"), Some(2.0)).unwrap();
        assert_eq!(names(&g.snapshot(Some(2.0))), vec!["A", "E"]);
        g.apply("UpdateState", &upd(&[("X", 0, 0)], "M2"), Some(3.0)).unwrap();
        assert_eq!(names(&g.snapshot(Some(3.0))), vec!["X"]);
        g.clear();
        assert_eq!(g.snapshot(Some(4.0))["players"], json!([]));
    }

    // (ShotSpeedTest, BoostZeroTest)
    #[test]
    fn speeds() {
        let g = GameState::new();
        g.apply("UpdateState", &json!({"Players": [{"Name": "A", "TeamNum": 0, "Speed": 82}], "Game": {"Ball": {"Speed": 120}}}), Some(1.0)).unwrap();
        g.apply("GoalScored", &json!({"GoalSpeed": 143.2, "Scorer": {"Name": "A", "TeamNum": 0}}), Some(2.0)).unwrap();
        let s = g.snapshot(Some(3.0));
        assert_eq!(s["goal"]["speed"], json!(143.2));
        assert_eq!(s["ball_speed"], 120);
        assert_eq!(s["players"][0]["speed"], 82);
        let g = GameState::new();
        g.apply("UpdateState", &json!({"Players": [{"Name": "A", "TeamNum": 0, "Speed": 2300}], "Game": {"Ball": {"Speed": 250}}}), Some(1.0)).unwrap();
        assert_eq!(g.snapshot(Some(1.0))["players"][0]["speed"], 83);
        g.apply("GoalScored", &json!({"GoalSpeed": 250, "Scorer": {"Name": "A", "TeamNum": 0}}), Some(2.0)).unwrap();
        assert_eq!(g.snapshot(Some(3.0))["goal"]["speed"], json!(9.0));
        let g = GameState::new();
        g.apply("GoalScored", &json!({"Scorer": {"Name": "A", "TeamNum": 0}, "BallLastTouch": {"Speed": 101.5}}), Some(2.0)).unwrap();
        assert_eq!(g.snapshot(Some(3.0))["goal"]["speed"], json!(101.5));
        let g = GameState::new();
        g.apply("UpdateState", &json!({"Players": [{"Name": "A", "TeamNum": 0}, {"Name": "B", "TeamNum": 1, "Boost": 0}]}), Some(1.0)).unwrap();
        let b: Vec<i64> = g.snapshot(Some(1.0))["players"].as_array().unwrap().iter().map(|p| p["boost"].as_i64().unwrap()).collect();
        assert_eq!(b, vec![0, 0]);
    }
}
