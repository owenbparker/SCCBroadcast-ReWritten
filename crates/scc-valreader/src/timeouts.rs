//! Port of apps/valhud/valhud/timeouts.py: `TimeoutWatch` turns the reader's
//! timeout banner readings (reader::read_timeout) into a timeout with a start
//! and an end, on the calling team.

use serde_json::{json, Value};

#[derive(Clone, Debug, Default)]
pub struct TimeoutWatch {
    pub team: String,
    pub state: String,
    pub seconds: Value,
    pub started_at: f64,
    pub seen_at: f64,
    run: u32,
    caller: Option<String>,
    spent: bool,
}

impl TimeoutWatch {
    pub const START_READS: u32 = 2;
    pub const END_AFTER: f64 = 4.0;
    pub const MAX_LENGTH: f64 = 100.0;

    pub fn new() -> TimeoutWatch {
        TimeoutWatch { seconds: Value::Null, ..Default::default() }
    }

    pub fn reset(&mut self) {
        let spent = self.spent;
        *self = TimeoutWatch::new();
        self.spent = spent;
    }

    /// {"state", "team", "seconds"} of the timeout running, or {}.
    pub fn live(&self) -> Value {
        if self.team.is_empty() {
            return json!({});
        }
        json!({"state": self.state, "team": self.team, "seconds": self.seconds})
    }

    /// One full read: reading is read_timeout's (None = no banner), attackers
    /// the attacking side. Returns ("start", team), ("end", team) or None.
    pub fn step(&mut self, reading: Option<&Value>, attackers: Option<&str>, now: Option<f64>) -> Option<(&'static str, String)> {
        let now = now.unwrap_or_else(scc_core::util::now);
        let reading = reading.filter(|r| scc_core::pyjson::truthy(r));
        if reading.is_some() && self.spent {
            return None;
        }
        if let Some(r) = reading {
            self.seen_at = now;
            let caller = r.get("caller").and_then(Value::as_str);
            let mut team = None;
            if let (Some(c @ ("attackers" | "defenders")), Some(a @ ("left" | "right"))) = (caller, attackers) {
                team = Some(if c == "attackers" { a.to_string() } else if a == "left" { "right".into() } else { "left".into() });
            }
            let state = r.get("state").and_then(Value::as_str).filter(|s| !s.is_empty());
            if !self.team.is_empty() {
                self.state = state.map(str::to_string).unwrap_or_else(|| self.state.clone());
                self.seconds = r.get("seconds").cloned().unwrap_or(Value::Null);
                if now - self.started_at > Self::MAX_LENGTH {
                    let end = self.end();
                    self.spent = true;
                    return Some(end);
                }
                return None;
            }
            self.run += 1;
            if team.is_some() {
                self.caller = team;
            }
            if self.run >= Self::START_READS {
                if let Some(c) = self.caller.clone() {
                    self.team = c;
                    self.state = state.unwrap_or("active").to_string();
                    self.seconds = r.get("seconds").cloned().unwrap_or(Value::Null);
                    self.started_at = now;
                    self.run = 0;
                    return Some(("start", self.team.clone()));
                }
            }
            return None;
        }
        self.run = 0;
        self.caller = None;
        self.spent = false;
        self.check(Some(now))
    }

    /// The end of a running timeout by the clock: ("end", team) or None.
    pub fn check(&mut self, now: Option<f64>) -> Option<(&'static str, String)> {
        let now = now.unwrap_or_else(scc_core::util::now);
        if !self.team.is_empty() && (now - self.seen_at > Self::END_AFTER || now - self.started_at > Self::MAX_LENGTH) {
            return Some(self.end());
        }
        None
    }

    fn end(&mut self) -> (&'static str, String) {
        let team = self.team.clone();
        self.reset();
        ("end", team)
    }
}
