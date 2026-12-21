//! A basketball game: the clocks, score, team fouls, timeouts and the
//! possession arrow. No I/O and no clock of its own: every call is given the
//! time (`now`, seconds that only go up), so it's tested without waiting.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Undo goes back this many actions.
const UNDO: usize = 50;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub periods: u32,
    pub period_secs: u32,
    pub ot_secs: u32,
    pub shot_secs: u32,
    /// After an offensive rebound.
    pub shot_short_secs: u32,
    /// Team fouls in a period at which the other team's BONUS lights.
    pub bonus_at: u32,
    /// 0: no double bonus.
    pub double_bonus_at: u32,
    pub timeouts_first: i32,
    /// For the second half; -1: what's left of the first half's carries over.
    pub timeouts_second: i32,
    pub timeouts_ot: i32,
    /// Overtime's timeouts are added to what's left (else they replace it).
    pub ot_timeouts_add: bool,
}

/// FIBA.
impl Default for Rules {
    fn default() -> Rules {
        Rules {
            periods: 4,
            period_secs: 600,
            ot_secs: 300,
            shot_secs: 24,
            shot_short_secs: 14,
            bonus_at: 4,
            double_bonus_at: 0,
            timeouts_first: 2,
            timeouts_second: 3,
            timeouts_ot: 1,
            ot_timeouts_add: false,
        }
    }
}

impl Rules {
    /// Numbers a game can be played with, whatever was typed.
    pub fn clean(mut self) -> Rules {
        self.periods = self.periods.clamp(1, 8);
        self.period_secs = self.period_secs.clamp(10, 5999);
        self.ot_secs = self.ot_secs.clamp(10, 5999);
        self.shot_secs = self.shot_secs.clamp(1, 99);
        self.shot_short_secs = self.shot_short_secs.clamp(1, self.shot_secs);
        self.bonus_at = self.bonus_at.clamp(1, 99);
        self.double_bonus_at = self.double_bonus_at.min(99);
        self.timeouts_first = self.timeouts_first.clamp(0, 9);
        self.timeouts_second = self.timeouts_second.clamp(-1, 9);
        self.timeouts_ot = self.timeouts_ot.clamp(0, 9);
        self
    }

    fn period_ms(&self, period: u32) -> i64 {
        1000 * i64::from(if period > self.periods { self.ot_secs } else { self.period_secs })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Team {
    pub score: i32,
    pub fouls: i32,
    pub timeouts: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub fn parse(v: &Value) -> Result<Side, String> {
        match v.as_str() {
            Some("left") => Ok(Side::Left),
            Some("right") => Ok(Side::Right),
            _ => Err("side must be left or right".into()),
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Right => "right",
        }
    }
    fn other(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

/// What's saved. The clocks are what was left when they were last set down
/// (`Game::since` is when they started running from there).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub period: u32,
    pub clock_ms: i64,
    pub shot_ms: i64,
    /// The shot clock is off: less game time was left than a new one needs.
    pub shot_blank: bool,
    pub left: Team,
    pub right: Team,
    /// The possession arrow: "left", "right" or "".
    pub arrow: String,
    /// The team whose timeout is on ("" once the clock starts).
    pub timeout: String,
}

impl Default for State {
    fn default() -> State {
        State::new(&Rules::default())
    }
}

impl State {
    pub fn new(r: &Rules) -> State {
        let team = Team { score: 0, fouls: 0, timeouts: r.timeouts_first };
        State {
            period: 1,
            clock_ms: r.period_ms(1),
            shot_ms: 1000 * i64::from(r.shot_secs),
            shot_blank: false,
            left: team.clone(),
            right: team,
            arrow: String::new(),
            timeout: String::new(),
        }
    }
    pub fn team(&self, s: Side) -> &Team {
        match s {
            Side::Left => &self.left,
            Side::Right => &self.right,
        }
    }
    fn team_mut(&mut self, s: Side) -> &mut Team {
        match s {
            Side::Left => &mut self.left,
            Side::Right => &mut self.right,
        }
    }
}

struct Undo {
    label: String,
    before: State,
    /// The action set the clocks, so undoing it puts them back too. (Undoing
    /// a score mustn't turn a running clock back.)
    clocks: bool,
}

pub struct Game {
    st: State,
    /// When the clocks started from st.clock_ms / st.shot_ms; None: stopped.
    since: Option<f64>,
    undo: Vec<Undo>,
}

impl Game {
    /// A new or a saved game, its clock stopped.
    pub fn new(st: State) -> Game {
        Game { st, since: None, undo: vec![] }
    }

    fn gone(&self, now: f64) -> i64 {
        self.since.map_or(0, |t| ((now - t).max(0.0) * 1000.0).round() as i64)
    }
    pub fn clock_ms(&self, now: f64) -> i64 {
        (self.st.clock_ms - self.gone(now)).max(0)
    }
    pub fn shot_ms(&self, now: f64) -> i64 {
        // (the shot clock can't outlast the game clock's run)
        (self.st.shot_ms - self.gone(now).min(self.st.clock_ms)).max(0)
    }
    pub fn running(&self, now: f64) -> bool {
        self.since.is_some() && self.clock_ms(now) > 0
    }

    /// The state as it is now (what's saved: a restart comes back to it, stopped).
    pub fn snapshot(&self, now: f64) -> State {
        State { clock_ms: self.clock_ms(now), shot_ms: self.shot_ms(now), ..self.st.clone() }
    }

    /// The clocks set down where they are; running ones run on from here.
    fn settle(&mut self, now: f64) {
        let run = self.running(now);
        self.st = self.snapshot(now);
        self.since = run.then_some(now);
    }

    /// The game clock ran out: true once, when it stops.
    pub fn expired(&mut self, now: f64) -> bool {
        if self.since.is_some() && self.clock_ms(now) == 0 {
            self.settle(now);
            return true;
        }
        false
    }

    /// The sides changed over (Global's "Swap sides"): each team keeps its own numbers.
    pub fn swap_sides(&mut self) {
        fn swap(st: &mut State) {
            std::mem::swap(&mut st.left, &mut st.right);
            for s in [&mut st.arrow, &mut st.timeout] {
                *s = match s.as_str() {
                    "left" => "right".into(),
                    "right" => "left".into(),
                    _ => String::new(),
                };
            }
        }
        swap(&mut self.st);
        // (undo after a swap still gives each team back its own)
        for u in &mut self.undo {
            swap(&mut u.before);
        }
    }

    /// Does one thing: {"do": "score", "side": "left", "delta": 2}. Gives what
    /// was done, for the log.
    ///
    /// ```text
    /// score / foul     side, delta (or value: set it)
    /// timeout          side, delta -1 (calls one: uses one up) / +1 (gives one back), or value
    /// timeout_end      the TIMEOUT line off the scorebug
    /// clock            mode start / stop / toggle; set: ms; adjust: ms
    /// shot             mode full / short / off; set: ms; adjust: ms
    /// arrow            side ("" for none), or nothing: the other way
    /// period           delta or value (its clock set full, stopped)
    /// new_game, undo
    /// ```
    pub fn act(&mut self, body: &Value, rules: &Rules, timeout_stops: bool, now: f64) -> Result<String, String> {
        let what = body["do"].as_str().unwrap_or("");
        let int = |k: &str| -> Result<Option<i64>, String> {
            match &body[k] {
                Value::Null => Ok(None),
                v => v.as_i64().map(Some).ok_or_else(|| format!("{} must be a whole number", k)),
            }
        };
        if what == "undo" {
            return self.undo(now);
        }
        self.settle(now);
        let before = self.st.clone();
        let mut clocks = false;
        let label = match what {
            "score" | "foul" | "timeout" => {
                let side = Side::parse(&body["side"])?;
                let (value, delta) = (int("value")?, int("delta")?);
                let t = self.st.team_mut(side);
                let (n, max, name) = match what {
                    "score" => (&mut t.score, 999, "score"),
                    "foul" => (&mut t.fouls, 99, "team fouls"),
                    _ => (&mut t.timeouts, 9, "timeouts left"),
                };
                let old = *n;
                let want = match (value, delta) {
                    (Some(v), _) => v,
                    (None, Some(d)) => i64::from(old).saturating_add(d),
                    _ => return Err("delta or value is needed".into()),
                };
                if what == "timeout" && value.is_none() && want < 0 {
                    return Err("That team has no timeouts left".into());
                }
                *n = want.clamp(0, max) as i32;
                let new = *n;
                if what == "timeout" && value.is_none() && new < old {
                    self.st.timeout = side.key().into();
                    if timeout_stops {
                        self.since = None;
                    }
                }
                format!("{} {} {}", side.key(), name, new)
            }
            "timeout_end" => {
                self.st.timeout.clear();
                "timeout over".into()
            }
            "clock" => return self.clock(body, int("set")?, int("adjust")?, rules, now),
            "shot" => return self.shot(body, int("set")?, int("adjust")?, rules),
            "arrow" => {
                self.st.arrow = match &body["side"] {
                    Value::Null => match self.st.arrow.as_str() {
                        "left" => "right".into(),
                        "right" => "left".into(),
                        _ => "left".into(),
                    },
                    Value::String(s) if s.is_empty() => String::new(),
                    v => Side::parse(v)?.key().into(),
                };
                format!("possession arrow {}", if self.st.arrow.is_empty() { "off" } else { &self.st.arrow })
            }
            "period" => {
                let want = match (int("value")?, int("delta")?) {
                    (Some(v), _) => v,
                    (None, Some(d)) => i64::from(self.st.period).saturating_add(d),
                    _ => return Err("delta or value is needed".into()),
                };
                clocks = true;
                self.set_period(want.clamp(1, 20) as u32, rules);
                period_long(self.st.period, rules)
            }
            "new_game" => {
                clocks = true;
                self.st = State::new(rules);
                self.since = None;
                "new game".into()
            }
            _ => return Err(format!("Unknown action: {}", what)),
        };
        if self.st != before {
            self.push(label.clone(), before, clocks);
        }
        Ok(label)
    }

    fn push(&mut self, label: String, before: State, clocks: bool) {
        self.undo.push(Undo { label, before, clocks });
        if self.undo.len() > UNDO {
            self.undo.remove(0);
        }
    }

    fn undo(&mut self, now: f64) -> Result<String, String> {
        let u = self.undo.pop().ok_or("Nothing to undo")?;
        self.settle(now);
        let (clock, shot, blank) = (self.st.clock_ms, self.st.shot_ms, self.st.shot_blank);
        self.st = u.before;
        if u.clocks {
            self.since = None;
        } else {
            (self.st.clock_ms, self.st.shot_ms, self.st.shot_blank) = (clock, shot, blank);
            if self.since.is_some() {
                self.st.timeout.clear();
            }
        }
        Ok(format!("undone: {}", u.label))
    }

    /// What Undo would undo.
    pub fn undo_label(&self) -> &str {
        self.undo.last().map_or("", |u| &u.label)
    }

    fn set_period(&mut self, period: u32, r: &Rules) {
        let old = self.st.period;
        self.st.period = period;
        self.since = None;
        self.st.clock_ms = r.period_ms(period);
        self.st.shot_ms = 1000 * i64::from(r.shot_secs);
        self.st.shot_blank = false;
        self.st.timeout.clear();
        if period <= old {
            return; // (going back is a correction: the counts stay)
        }
        let second_half = r.periods / 2 + 1;
        for t in [&mut self.st.left, &mut self.st.right] {
            // (overtime carries on the last period's fouls)
            if period <= r.periods {
                t.fouls = 0;
            }
            if r.periods > 1 && old < second_half && period >= second_half && r.timeouts_second >= 0 {
                t.timeouts = r.timeouts_second;
            }
            if period > r.periods {
                t.timeouts = (r.timeouts_ot + if r.ot_timeouts_add { t.timeouts } else { 0 }).min(9);
            }
        }
    }

    /// (the clocks are settled) None of this goes on the undo list: Undo takes
    /// back the last score or foul, and must never touch a running clock.
    fn clock(&mut self, body: &Value, set: Option<i64>, adjust: Option<i64>, r: &Rules, now: f64) -> Result<String, String> {
        if set.is_some() || adjust.is_some() {
            let max = r.period_ms(self.st.period);
            let want = set.unwrap_or_else(|| self.st.clock_ms.saturating_add(adjust.unwrap_or(0))).clamp(0, max);
            self.st.clock_ms = want;
            if want == 0 {
                self.since = None;
            }
            return Ok(format!("clock {}", clock_text(want)));
        }
        let run = match body["mode"].as_str() {
            Some("start") => true,
            Some("stop") => false,
            Some("toggle") | None => self.since.is_none(),
            _ => return Err("mode is start, stop or toggle".into()),
        };
        if !run {
            self.since = None;
            return Ok(format!("clock stopped at {}", clock_text(self.st.clock_ms)));
        }
        if self.st.clock_ms == 0 {
            return Err("This period is over: go to the next one".into());
        }
        if self.since.is_none() {
            self.since = Some(now);
        }
        self.st.timeout.clear();
        Ok(format!("clock started at {}", clock_text(self.st.clock_ms)))
    }

    fn shot(&mut self, body: &Value, set: Option<i64>, adjust: Option<i64>, r: &Rules) -> Result<String, String> {
        let full = 1000 * i64::from(r.shot_secs);
        if set.is_some() || adjust.is_some() {
            self.st.shot_ms = set.unwrap_or_else(|| self.st.shot_ms.saturating_add(adjust.unwrap_or(0))).clamp(0, full);
            self.st.shot_blank = false;
            return Ok(format!("shot clock {}", self.st.shot_ms / 1000));
        }
        let to = match body["mode"].as_str() {
            Some("full") | None => full,
            Some("short") => 1000 * i64::from(r.shot_short_secs),
            Some("off") => {
                self.st.shot_blank = true;
                return Ok("shot clock off".into());
            }
            _ => return Err("mode is full, short or off".into()),
        };
        self.st.shot_ms = to;
        self.st.shot_blank = self.st.clock_ms < to;
        Ok(if self.st.shot_blank { "shot clock off (less time left in the period)".into() } else { format!("shot clock {}", to / 1000) })
    }

    /// The bonus a team shoots, from the other team's fouls: "", "BONUS" or "BONUS+".
    pub fn bonus(&self, side: Side, r: &Rules) -> &'static str {
        let f = self.st.team(side.other()).fouls;
        if r.double_bonus_at > 0 && f >= r.double_bonus_at as i32 {
            "BONUS+"
        } else if f >= r.bonus_at as i32 {
            "BONUS"
        } else {
            ""
        }
    }

    /// "Q1", or what the break is once the period has run out.
    pub fn period_text(&self, r: &Rules, now: f64) -> String {
        let (p, s) = (self.st.period, &self.st);
        if self.clock_ms(now) > 0 {
            return period_short(p, r);
        }
        if p >= r.periods && s.left.score != s.right.score {
            "FINAL".into()
        } else if r.periods % 2 == 0 && p == r.periods / 2 {
            "HALF".into()
        } else {
            format!("END {}", period_short(p, r))
        }
    }

    /// Everything the pages, Companion and the GFX Engine show.
    pub fn view(&self, r: &Rules, now: f64) -> Value {
        let team = |s: Side| {
            let t = self.st.team(s);
            json!({"score": t.score, "fouls": t.fouls, "timeouts": t.timeouts, "bonus": self.bonus(s, r)})
        };
        let (clock, shot) = (self.clock_ms(now), self.shot_ms(now));
        let shot_text = if self.st.shot_blank { String::new() } else { ((shot + 999) / 1000).to_string() };
        json!({"period": self.st.period, "period_text": self.period_text(r, now), "period_long": period_long(self.st.period, r),
               "clock_ms": clock, "clock": clock_text(clock), "running": self.running(now),
               "shot_ms": shot, "shot": shot_text, "shot_blank": self.st.shot_blank,
               "left": team(Side::Left), "right": team(Side::Right), "arrow": self.st.arrow, "timeout": self.st.timeout,
               "undo": self.undo_label()})
    }
}

/// 4:12, and 45.3 in the last minute.
pub fn clock_text(ms: i64) -> String {
    let ms = ms.max(0);
    if ms >= 60_000 {
        format!("{}:{:02}", ms / 60_000, ms / 1000 % 60)
    } else {
        format!("{}.{}", ms / 1000, ms / 100 % 10)
    }
}

pub fn period_short(p: u32, r: &Rules) -> String {
    match p.saturating_sub(r.periods) {
        0 if r.periods == 2 => format!("H{}", p),
        0 if r.periods == 4 => format!("Q{}", p),
        0 => format!("P{}", p),
        1 => "OT".into(),
        n => format!("OT{}", n),
    }
}

pub fn period_long(p: u32, r: &Rules) -> String {
    let nth = match p {
        1 => "1st".to_string(),
        2 => "2nd".into(),
        3 => "3rd".into(),
        n => format!("{}th", n),
    };
    match p.saturating_sub(r.periods) {
        0 if r.periods == 2 => format!("{} half", nth),
        0 if r.periods == 4 => format!("{} quarter", nth),
        0 => format!("{} period", nth),
        1 => "Overtime".into(),
        n => format!("Overtime {}", n),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct T(Game, Rules);
    impl T {
        fn new() -> T {
            let r = Rules::default();
            T(Game::new(State::new(&r)), r)
        }
        fn act(&mut self, now: f64, v: Value) -> Result<String, String> {
            self.0.act(&v, &self.1.clone(), true, now)
        }
        fn ok(&mut self, now: f64, v: Value) {
            self.act(now, v).unwrap();
        }
    }

    #[test]
    fn the_clock_runs_stops_and_runs_out() {
        let mut t = T::new();
        assert_eq!(clock_text(t.0.clock_ms(5.0)), "10:00");
        t.ok(10.0, json!({"do": "clock", "mode": "toggle"}));
        t.ok(12.0, json!({"do": "clock", "mode": "start"})); // (again: changes nothing)
        assert_eq!(t.0.clock_ms(20.5), 589_500);
        assert_eq!(clock_text(t.0.clock_ms(20.5)), "9:49");
        t.ok(20.5, json!({"do": "clock", "mode": "toggle"}));
        assert_eq!(t.0.clock_ms(99.0), 589_500);
        t.ok(100.0, json!({"do": "clock", "set": 1500}));
        t.ok(100.0, json!({"do": "clock", "mode": "start"}));
        assert!(!t.0.expired(101.4));
        assert_eq!(clock_text(t.0.clock_ms(101.2)), "0.3");
        assert!(t.0.expired(101.6));
        assert!(!t.0.expired(101.7));
        assert!(!t.0.running(101.7));
        assert_eq!(t.0.period_text(&t.1, 102.0), "END Q1");
        assert!(t.act(102.0, json!({"do": "clock", "mode": "start"})).is_err());
    }

    #[test]
    fn a_score_and_its_undo_leave_a_running_clock_alone() {
        let mut t = T::new();
        t.ok(0.0, json!({"do": "clock", "mode": "start"}));
        t.ok(5.0, json!({"do": "score", "side": "left", "delta": 3}));
        t.ok(6.0, json!({"do": "score", "side": "right", "delta": 2}));
        assert_eq!(t.0.undo_label(), "right score 2");
        t.ok(10.0, json!({"do": "undo"}));
        let s = t.0.snapshot(12.0);
        assert_eq!((s.left.score, s.right.score, s.clock_ms), (3, 0, 588_000));
        assert!(t.0.running(12.0));
        t.ok(12.0, json!({"do": "score", "side": "left", "delta": -5}));
        assert_eq!(t.0.snapshot(12.0).left.score, 0);
        t.ok(13.0, json!({"do": "undo"}));
        assert_eq!(t.0.snapshot(13.0).left.score, 3);
    }

    #[test]
    fn a_new_game_by_mistake_can_be_undone() {
        let mut t = T::new();
        t.ok(0.0, json!({"do": "score", "side": "left", "value": 41}));
        t.ok(0.0, json!({"do": "clock", "mode": "start"}));
        t.ok(30.0, json!({"do": "new_game"}));
        assert_eq!(t.0.snapshot(31.0).left.score, 0);
        t.ok(32.0, json!({"do": "undo"}));
        let s = t.0.snapshot(40.0);
        assert_eq!((s.left.score, s.clock_ms), (41, 570_000));
        assert!(!t.0.running(40.0));
    }

    #[test]
    fn fouls_and_timeouts_over_the_periods() {
        let mut t = T::new();
        for _ in 0..4 {
            t.ok(0.0, json!({"do": "foul", "side": "left", "delta": 1}));
        }
        assert_eq!((t.0.bonus(Side::Left, &t.1), t.0.bonus(Side::Right, &t.1)), ("", "BONUS"));
        t.ok(0.0, json!({"do": "clock", "mode": "start"}));
        t.ok(4.0, json!({"do": "timeout", "side": "right", "delta": -1}));
        assert!(!t.0.running(5.0));
        assert_eq!(t.0.st.timeout, "right");
        t.ok(6.0, json!({"do": "clock", "mode": "start"}));
        assert_eq!(t.0.st.timeout, "");
        t.ok(7.0, json!({"do": "timeout", "side": "right", "delta": -1}));
        assert!(t.act(8.0, json!({"do": "timeout", "side": "right", "delta": -1})).is_err());
        t.ok(9.0, json!({"do": "period", "delta": 1}));
        assert_eq!((t.0.st.left.fouls, t.0.st.right.timeouts), (0, 0));
        t.ok(9.0, json!({"do": "period", "delta": 1}));
        assert_eq!((t.0.st.left.timeouts, t.0.st.right.timeouts), (3, 3));
        t.ok(9.0, json!({"do": "period", "delta": 1}));
        t.ok(9.0, json!({"do": "foul", "side": "left", "value": 5}));
        t.ok(9.0, json!({"do": "period", "delta": 1}));
        assert_eq!((t.0.st.left.fouls, t.0.st.left.timeouts, t.0.st.clock_ms), (5, 1, 300_000));
        assert_eq!(t.0.period_text(&t.1, 9.0), "OT");
    }

    #[test]
    fn halves_and_the_end_of_the_game() {
        let r = Rules { periods: 2, period_secs: 1200, ..Rules::default() };
        let mut g = Game::new(State::new(&r));
        g.act(&json!({"do": "clock", "set": 0}), &r, true, 0.0).unwrap();
        assert_eq!(g.period_text(&r, 0.0), "HALF");
        g.act(&json!({"do": "period", "delta": 1}), &r, true, 0.0).unwrap();
        assert_eq!(g.period_text(&r, 0.0), "H2");
        g.act(&json!({"do": "clock", "set": 0}), &r, true, 0.0).unwrap();
        assert_eq!(g.period_text(&r, 0.0), "END H2");
        g.act(&json!({"do": "score", "side": "left", "delta": 1}), &r, true, 0.0).unwrap();
        assert_eq!(g.period_text(&r, 0.0), "FINAL");
    }

    #[test]
    fn the_shot_clock() {
        let mut t = T::new();
        t.ok(0.0, json!({"do": "clock", "mode": "start"}));
        assert_eq!(t.0.view(&t.1, 9.5)["shot"], "15");
        t.ok(10.0, json!({"do": "shot", "mode": "short"}));
        assert_eq!(t.0.shot_ms(12.0), 12_000);
        t.ok(12.0, json!({"do": "clock", "mode": "stop"}));
        assert_eq!(t.0.shot_ms(20.0), 12_000);
        t.ok(20.0, json!({"do": "clock", "set": 20_000}));
        t.ok(20.0, json!({"do": "shot", "mode": "full"}));
        assert_eq!(t.0.view(&t.1, 20.0)["shot"], "");
        t.ok(20.0, json!({"do": "shot", "mode": "short"}));
        assert_eq!(t.0.view(&t.1, 20.0)["shot"], "14");
    }

    #[test]
    fn swapped_sides_keep_each_teams_numbers_through_undo() {
        let mut t = T::new();
        t.ok(0.0, json!({"do": "score", "side": "left", "value": 10}));
        t.ok(0.0, json!({"do": "score", "side": "left", "delta": 2}));
        t.ok(0.0, json!({"do": "arrow", "side": "left"}));
        t.0.swap_sides();
        assert_eq!((t.0.st.right.score, t.0.st.arrow.as_str()), (12, "right"));
        t.ok(0.0, json!({"do": "undo"}));
        t.ok(0.0, json!({"do": "undo"}));
        assert_eq!((t.0.st.left.score, t.0.st.right.score), (0, 10));
    }

    #[test]
    fn bad_actions_change_nothing() {
        let mut t = T::new();
        for v in [json!({}), json!({"do": "score", "side": "up", "delta": 1}), json!({"do": "score", "side": "left"}),
                  json!({"do": "score", "side": "left", "delta": "x"}), json!({"do": "clock", "mode": "fly"}), json!({"do": "undo"})] {
            assert!(t.act(0.0, v).is_err());
        }
        assert_eq!(t.0.st, State::new(&t.1));
        t.ok(0.0, json!({"do": "score", "side": "left", "delta": i64::MAX}));
        assert_eq!(t.0.st.left.score, 999);
    }
}
