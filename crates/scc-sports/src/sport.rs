//! What every sport has in common: its state in two halves (the game, and its
//! clocks), one door for everything that's done to it ([`Game::act`]), Undo,
//! and what the pages, Companion and the GFX Engine are shown.
//!
//! No I/O and no clock of its own: every call is given the time (`now`,
//! seconds that only go up), so a game is tested without waiting.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// Undo goes back this many actions.
const UNDO: usize = 50;

pub trait Data: Clone + PartialEq + Serialize + DeserializeOwned + Default + Send + 'static {}
impl<T: Clone + PartialEq + Serialize + DeserializeOwned + Default + Send + 'static> Data for T {}

pub trait Sport: Send + Sync + 'static {
    type Rules: Data;
    /// The score, the period, the fouls...: what Undo puts back.
    type Core: Data;
    /// What time changes. Undo only puts these back when the action set them.
    type Clocks: Data;

    /// Numbers a game can be played with, whatever was typed.
    fn clean(r: Self::Rules) -> Self::Rules;
    fn new_game(r: &Self::Rules) -> State<Self::Core, Self::Clocks>;
    /// Everything but new_game and undo, which are the same in every sport.
    fn act(st: &mut State<Self::Core, Self::Clocks>, a: &Act, r: &Self::Rules, opts: &Value) -> Result<Done, String>;
    /// Time went by.
    fn advance(_c: &mut Self::Clocks, _ms: i64) {}
    fn running(_c: &Self::Clocks) -> bool {
        false
    }
    fn stop(_c: &mut Self::Clocks) {}
    /// The teams changed sides: each keeps its own numbers.
    fn swap(st: &mut Self::Core);
    /// What's shown: `left` and `right`, `period_text`, `period_long`, and
    /// `timers`, which the pages run themselves in between ([`Timer::show`]).
    fn view(st: &State<Self::Core, Self::Clocks>, r: &Self::Rules) -> Value;
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State<C, K> {
    pub core: C,
    pub clocks: K,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undo {
    Core,
    /// The clocks too (a new period, a new game).
    All,
    /// Not on the list: Undo takes back the last score or foul, and must never
    /// touch a running clock.
    No,
}

/// What was done, for the log and the Undo button.
pub struct Done {
    pub label: String,
    pub undo: Undo,
}

pub fn done(label: impl Into<String>) -> Result<Done, String> {
    Ok(Done { label: label.into(), undo: Undo::Core })
}
pub fn done_clocks(label: impl Into<String>) -> Result<Done, String> {
    Ok(Done { label: label.into(), undo: Undo::All })
}
pub fn done_quiet(label: impl Into<String>) -> Result<Done, String> {
    Ok(Done { label: label.into(), undo: Undo::No })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub const BOTH: [Side; 2] = [Side::Left, Side::Right];
    pub fn of(s: &str) -> Option<Side> {
        match s {
            "left" => Some(Side::Left),
            "right" => Some(Side::Right),
            _ => None,
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Right => "right",
        }
    }
    pub fn other(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

/// "left" <-> "right" (and "" stays "").
pub fn swap_side(s: &mut String) {
    *s = Side::of(s).map_or(String::new(), |x| x.other().key().into());
}

/// Two of something, by side.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pair<T> {
    pub left: T,
    pub right: T,
}

impl<T> Pair<T> {
    pub fn both(t: T) -> Pair<T>
    where
        T: Clone,
    {
        Pair { left: t.clone(), right: t }
    }
    pub fn get(&self, s: Side) -> &T {
        match s {
            Side::Left => &self.left,
            Side::Right => &self.right,
        }
    }
    pub fn of(&mut self, s: Side) -> &mut T {
        match s {
            Side::Left => &mut self.left,
            Side::Right => &mut self.right,
        }
    }
    pub fn swap(&mut self) {
        std::mem::swap(&mut self.left, &mut self.right);
    }
}

/// An action's body: {"do": "score", "side": "left", "delta": 2}.
pub struct Act<'a>(pub &'a Value);

impl Act<'_> {
    pub fn what(&self) -> &str {
        self.text("do")
    }
    pub fn text(&self, k: &str) -> &str {
        self.0[k].as_str().unwrap_or("")
    }
    pub fn int(&self, k: &str) -> Result<Option<i64>, String> {
        match &self.0[k] {
            Value::Null => Ok(None),
            v => v.as_i64().map(Some).ok_or_else(|| format!("{} must be a whole number", k)),
        }
    }
    pub fn side(&self) -> Result<Side, String> {
        Side::of(self.text("side")).ok_or_else(|| "side must be left or right".into())
    }
    /// `value` sets it, `delta` changes it.
    pub fn want(&self, old: i64) -> Result<i64, String> {
        match (self.int("value")?, self.int("delta")?) {
            (Some(v), _) => Ok(v),
            (None, Some(d)) => Ok(old.saturating_add(d)),
            _ => Err("delta or value is needed".into()),
        }
    }
    /// A team's number changed: "left score 12".
    pub fn count(&self, n: &mut i32, max: i32, name: &str) -> Result<String, String> {
        *n = self.want(i64::from(*n))?.clamp(0, i64::from(max)) as i32;
        Ok(format!("{} {} {}", self.text("side"), name, n))
    }
    /// on / off, or the other way round when it doesn't say.
    pub fn on(&self, now: bool) -> bool {
        self.0["on"].as_bool().unwrap_or(!now)
    }
    /// A timeout called (delta -1: uses one up, and `on` says whose it is) or
    /// given back. True: one was called.
    pub fn timeout(&self, left: &mut i32, on: &mut String) -> Result<(String, bool), String> {
        let (old, side) = (*left, self.side()?);
        let by_one = self.int("value")?.is_none();
        if by_one && self.want(i64::from(old))? < 0 {
            return Err("That team has no timeouts left".into());
        }
        let label = self.count(left, 9, "timeouts left")?;
        let called = by_one && *left < old;
        if called {
            *on = side.key().into();
        }
        Ok((label, called))
    }
}

pub fn unknown(a: &Act) -> Result<Done, String> {
    Err(format!("Unknown action: {}", a.what()))
}

/// Something to shout about for a few seconds ("TOUCHDOWN"): the scorebug
/// plays it when `n` goes up.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Flash {
    pub n: u32,
    pub side: String,
    pub text: String,
}

impl Flash {
    pub fn play(&mut self, side: Side, text: &str) {
        *self = Flash { n: self.n + 1, side: side.key().into(), text: text.into() };
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Timer {
    pub ms: i64,
    pub running: bool,
}

impl Timer {
    pub fn at(ms: i64) -> Timer {
        Timer { ms, running: false }
    }
    /// Counts down, and stops at 0. Gives how long it ran for.
    pub fn down(&mut self, ms: i64) -> i64 {
        if !self.running {
            return 0;
        }
        let ran = ms.min(self.ms);
        self.ms -= ran;
        self.running = self.ms > 0;
        ran
    }
    pub fn up(&mut self, ms: i64, max: i64) {
        if self.running {
            self.ms = (self.ms + ms).min(max);
            self.running = self.ms < max;
        }
    }
    /// mode start / stop / toggle; set: ms; adjust: ms. `down`: it can't start at 0.
    pub fn act(&mut self, a: &Act, min: i64, max: i64, down: bool) -> Result<Done, String> {
        let (set, adjust) = (a.int("set")?, a.int("adjust")?);
        if set.is_some() || adjust.is_some() {
            self.ms = set.unwrap_or_else(|| self.ms.saturating_add(adjust.unwrap_or(0))).clamp(min, max);
            if down && self.ms == 0 {
                self.running = false;
            }
            return done_quiet(format!("clock {}", clock_text(self.ms, down)));
        }
        let run = match a.text("mode") {
            "start" => true,
            "stop" => false,
            "toggle" | "" => !self.running,
            _ => return Err("mode is start, stop or toggle".into()),
        };
        if run && down && self.ms == 0 {
            return Err("This period is over: go to the next one".into());
        }
        self.running = run;
        done_quiet(format!("clock {} at {}", if run { "started" } else { "stopped" }, clock_text(self.ms, down)))
    }
    /// For the pages: what it is now, which way it goes, and for how long.
    pub fn show(&self, dir: i64, most: i64) -> Value {
        timer(self.ms, if self.running { dir } else { 0 }, most)
    }
}

pub fn timer(ms: i64, dir: i64, most: i64) -> Value {
    json!({"ms": ms, "dir": dir, "most": most})
}

/// 4:12; counting down, 45.3 in the last minute.
pub fn clock_text(ms: i64, tenths: bool) -> String {
    let ms = ms.max(0);
    if ms >= 60_000 || !tenths {
        format!("{}:{:02}", ms / 60_000, ms / 1000 % 60)
    } else {
        format!("{}.{}", ms / 1000, ms / 100 % 10)
    }
}

/// Seconds left as they're counted aloud: 0.1 s left is still 1.
pub fn secs_up(ms: i64) -> i64 {
    (ms + 999) / 1000
}

pub fn nth(n: i64) -> String {
    let end = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{}{}", n, end)
}

/// Quarters, halves or periods, then overtime: ("Q1", "1st quarter").
pub fn period_name(p: u32, periods: u32) -> (String, String) {
    let n = nth(i64::from(p));
    match p.saturating_sub(periods) {
        0 if periods == 2 => (format!("H{}", p), format!("{} half", n)),
        0 if periods == 4 => (format!("Q{}", p), format!("{} quarter", n)),
        0 => (n.to_uppercase(), format!("{} period", n)),
        1 => ("OT".into(), "Overtime".into()),
        o => (format!("OT{}", o), format!("Overtime {}", o)),
    }
}

/// Once a period has run out: "HALF", "END Q1" or "FINAL".
pub fn break_name(p: u32, periods: u32, tied: bool) -> String {
    if p >= periods && !tied {
        "FINAL".into()
    } else if periods % 2 == 0 && p == periods / 2 {
        "HALF".into()
    } else {
        format!("END {}", period_name(p, periods).0)
    }
}

/// A shootout: true, in. Who has won it once the rest can't change it.
pub fn shootout_winner(kicks: &Pair<Vec<bool>>, rounds: usize) -> Option<Side> {
    let n = |v: &[bool]| v.iter().filter(|x| **x).count();
    let (l, r) = (&kicks.left, &kicks.right);
    let (gl, gr) = (n(l), n(r));
    // (after the set rounds: only once both had their turn)
    let (left_l, left_r) = if l.len() <= rounds && r.len() <= rounds {
        (rounds - l.len(), rounds - r.len())
    } else if l.len() == r.len() {
        (0, 0)
    } else {
        return None;
    };
    if gl > gr + left_r {
        Some(Side::Left)
    } else if gr > gl + left_l {
        Some(Side::Right)
    } else {
        None
    }
}

struct Step<C, K> {
    label: String,
    before: State<C, K>,
    clocks: bool,
}

pub struct Game<S: Sport> {
    st: State<S::Core, S::Clocks>,
    /// When `st` was as it is.
    at: Option<f64>,
    undo: Vec<Step<S::Core, S::Clocks>>,
}

impl<S: Sport> Game<S> {
    /// A new or a saved game, its clocks stopped.
    pub fn new(mut st: State<S::Core, S::Clocks>) -> Game<S> {
        S::stop(&mut st.clocks);
        Game { st, at: None, undo: vec![] }
    }

    fn now(&self, now: f64) -> State<S::Core, S::Clocks> {
        let mut st = self.st.clone();
        let ms = self.at.map_or(0, |t| ((now - t).max(0.0) * 1000.0).round() as i64);
        S::advance(&mut st.clocks, ms);
        st
    }

    /// Does one thing. Gives what was done, for the log.
    pub fn act(&mut self, body: &Value, rules: &S::Rules, opts: &Value, now: f64) -> Result<String, String> {
        let mut st = self.now(now);
        let a = Act(body);
        let done = match a.what() {
            "undo" => {
                let u = self.undo.pop().ok_or("Nothing to undo")?;
                let clocks = if u.clocks { u.before.clocks } else { st.clocks };
                self.st = State { core: u.before.core, clocks };
                if u.clocks {
                    S::stop(&mut self.st.clocks);
                }
                self.at = Some(now);
                return Ok(format!("undone: {}", u.label));
            }
            "new_game" => {
                st = S::new_game(rules);
                Done { label: "new game".into(), undo: Undo::All }
            }
            // (an action that can't be done changes nothing)
            _ => S::act(&mut st, &a, rules, opts)?,
        };
        let before = std::mem::replace(&mut self.st, st);
        let before = Game::<S> { st: before, at: self.at, undo: vec![] }.now(now);
        self.at = Some(now);
        let clocks = done.undo == Undo::All;
        if done.undo != Undo::No && (before.core != self.st.core || clocks) {
            self.undo.push(Step { label: done.label.clone(), before, clocks });
            if self.undo.len() > UNDO {
                self.undo.remove(0);
            }
        }
        Ok(done.label)
    }
}

/// Any sport's game, for the web server.
pub trait AnyGame: Send {
    fn act(&mut self, body: &Value, rules: &Value, opts: &Value, now: f64) -> Result<String, String>;
    fn view(&self, rules: &Value, now: f64) -> Value;
    /// What's saved: a restart comes back to it, its clocks stopped.
    fn snapshot(&self, now: f64) -> Value;
    fn running(&self, now: f64) -> bool;
    fn swap_sides(&mut self);
}

pub fn rules_of<S: Sport>(v: &Value) -> S::Rules {
    S::clean(serde_json::from_value(v.clone()).unwrap_or_default())
}

impl<S: Sport> AnyGame for Game<S> {
    fn act(&mut self, body: &Value, rules: &Value, opts: &Value, now: f64) -> Result<String, String> {
        Game::act(self, body, &rules_of::<S>(rules), opts, now)
    }
    fn view(&self, rules: &Value, now: f64) -> Value {
        let mut v = S::view(&self.now(now), &rules_of::<S>(rules));
        v["running"] = json!(self.running(now));
        v["undo"] = json!(self.undo.last().map_or("", |u| &u.label));
        v
    }
    fn snapshot(&self, now: f64) -> Value {
        serde_json::to_value(self.now(now)).expect("a game is JSON")
    }
    fn running(&self, now: f64) -> bool {
        S::running(&self.now(now).clocks)
    }
    fn swap_sides(&mut self) {
        S::swap(&mut self.st.core);
        // (undo after a swap still gives each team back its own)
        for u in &mut self.undo {
            S::swap(&mut u.before.core);
        }
    }
}

/// A Companion button: one action, and when it's lit.
pub struct Button {
    pub id: String,
    pub label: String,
    /// The button's text, with {variable} for this sport's own.
    pub text: String,
    pub path: &'static str,
    pub body: Value,
    /// Lit while this (a path in /api/state) is this.
    pub lit: Option<(String, Value)>,
    /// Sent when it's switched off: this one is an on / off switch.
    pub off: Option<Value>,
}

impl Button {
    pub fn lit(mut self, path: &str, is: Value) -> Button {
        self.lit = Some((path.into(), is));
        self
    }
    pub fn switch(mut self, path: &str, off: Value) -> Button {
        self.off = Some(off);
        self.lit(path, json!(true))
    }
}

pub fn button(id: impl Into<String>, label: impl Into<String>, text: impl Into<String>, body: Value) -> Button {
    Button { id: id.into(), label: label.into(), text: text.into(), path: "/api/action", body, lit: None, off: None }
}

/// The same button for each team ({s} is the side).
pub fn each_side(id: &str, label: &str, text: &str, body: Value) -> Vec<Button> {
    Side::BOTH
        .into_iter()
        .map(|s| {
            let put = |t: &str| t.replace("{s}", s.key());
            let mut body = body.clone();
            body["side"] = json!(s.key());
            button(put(id), put(label), put(text), body)
        })
        .collect()
}

pub fn show_button(key: &str, label: &str, text: &str) -> Button {
    let mut b = button(format!("show_{}", key), label, text, json!({"show": {key: true}}))
        .switch(&format!("config.show.{}", key), json!({"show": {key: false}}));
    b.path = "/api/config";
    b
}

pub fn clock_buttons() -> Vec<Button> {
    let mut out = vec![button("clock", "Clock: start / stop", "{period}\n{clock}", json!({"do": "clock", "mode": "start"}))
        .switch("game.running", json!({"do": "clock", "mode": "stop"}))];
    for (id, label, text, ms) in [
        ("clock_up_1", "Clock: 1 second more", "CLOCK\n+1 s", 1000),
        ("clock_down_1", "Clock: 1 second less", "CLOCK\n-1 s", -1000),
        ("clock_up_10", "Clock: 10 seconds more", "CLOCK\n+10 s", 10_000),
        ("clock_down_10", "Clock: 10 seconds less", "CLOCK\n-10 s", -10_000),
        ("clock_up_60", "Clock: 1 minute more", "CLOCK\n+1 min", 60_000),
        ("clock_down_60", "Clock: 1 minute less", "CLOCK\n-1 min", -60_000),
    ] {
        out.push(button(id, label, text, json!({"do": "clock", "adjust": ms})));
    }
    out
}

pub fn timeout_buttons() -> Vec<Button> {
    let mut out: Vec<Button> = each_side("timeout_{s}", "Timeout: {s} team calls one (uses one up)", "{short_{s}} T.O.\n{timeouts_{s}} left", json!({"do": "timeout", "delta": -1}))
        .into_iter()
        .map(|b| {
            let side = b.body["side"].clone();
            b.lit("game.timeout", side)
        })
        .collect();
    out.extend(each_side("timeout_{s}_back", "Timeout: give the {s} team one back", "{short_{s}} T.O. +\n{timeouts_{s}} left", json!({"do": "timeout", "delta": 1})));
    out.push(button("timeout_end", "Timeout: over (its line off the scorebug)", "TIMEOUT\nover", json!({"do": "timeout_end"})));
    out
}

pub fn period_buttons() -> Vec<Button> {
    vec![
        button("period_next", "Period: next (its clock set and stopped)", "NEXT\nPERIOD ▶", json!({"do": "period", "delta": 1})),
        button("period_back", "Period: back one", "◀ BACK\nPERIOD", json!({"do": "period", "delta": -1})),
    ]
}

/// The ones at the end of every sport's list.
pub fn last_buttons() -> Vec<Button> {
    vec![
        show_button("bug", "Scorebug: on air", "SCOREBUG"),
        button("undo", "Undo the last action", "UNDO", json!({"do": "undo"})),
        button("new_game", "New game (0-0; Undo brings the old one back)", "NEW\nGAME", json!({"do": "new_game"})),
    ]
}

/// A Companion variable: (name, what it is, where it is in /api/state).
pub type Var = (&'static str, &'static str, &'static str);

pub const TEAM_VARS: [Var; 4] = [
    ("short_left", "Left team's short name", "names.left"),
    ("short_right", "Right team's short name", "names.right"),
    ("score_left", "Left team's score", "game.left.score"),
    ("score_right", "Right team's score", "game.right.score"),
];
pub const UNDO_VAR: Var = ("undo", "What Undo would undo", "game.undo");

/// A view as the GFX Engine's table has it: flat, "1" / "" for yes / no, whole
/// seconds (it's sent once a second; the scorebug does its own tenths).
pub fn fields(view: &Value) -> Map<String, Value> {
    fn put(out: &mut Map<String, Value>, key: &str, v: &Value) {
        match v {
            Value::Bool(b) => {
                out.insert(key.into(), json!(if *b { "1" } else { "" }));
            }
            Value::Object(m) => {
                for (k, v) in m {
                    if !matches!(k.as_str(), "timers" | "timer" | "undo" | "flash") {
                        put(out, &if key.is_empty() { k.clone() } else { format!("{}_{}", key, k) }, v);
                    }
                }
            }
            Value::Array(a) => {
                for (i, v) in a.iter().enumerate().filter(|(_, v)| !v.is_object()) {
                    put(out, &format!("{}_{}", key, i + 1), v);
                }
            }
            Value::String(s) if key == "clock" && s.contains('.') => {
                out.insert(key.into(), json!(format!("0:{:0>2}", s.split('.').next().unwrap_or("0"))));
            }
            Value::Null => {}
            _ => {
                out.insert(key.into(), v.clone());
            }
        }
    }
    let mut out = Map::new();
    put(&mut out, "", view);
    out
}

/// What the pages can't work out by running the timers themselves: when this
/// changes, they're sent the game again.
pub fn steady(view: &Value) -> Value {
    match view {
        Value::Object(m) => Value::Object(
            m.iter()
                .filter(|(k, _)| !matches!(k.as_str(), "timers" | "timer" | "clock" | "stoppage" | "shot" | "play" | "remaining"))
                .map(|(k, v)| (k.clone(), steady(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(steady).collect()),
        v => v.clone(),
    }
}

/// For the sports' tests: a game with its rules.
#[cfg(test)]
pub struct Table<S: Sport> {
    pub g: Game<S>,
    pub r: S::Rules,
    pub opts: Value,
}

#[cfg(test)]
impl<S: Sport> Table<S> {
    pub fn new(r: S::Rules, opts: Value) -> Table<S> {
        Table { g: Game::new(S::new_game(&r)), r, opts }
    }
    pub fn act(&mut self, now: f64, v: Value) -> Result<String, String> {
        self.g.act(&v, &self.r, &self.opts, now)
    }
    pub fn ok(&mut self, now: f64, v: Value) {
        self.act(now, v).unwrap();
    }
    pub fn view(&self, now: f64) -> Value {
        AnyGame::view(&self.g, &serde_json::to_value(&self.r).unwrap(), now)
    }
    /// Many at once, all at `now`.
    pub fn all(&mut self, now: f64, v: &[Value]) {
        for x in v {
            self.ok(now, x.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shootout_is_won_as_soon_as_it_cant_be_lost() {
        let w = |l: &[bool], r: &[bool]| shootout_winner(&Pair { left: l.to_vec(), right: r.to_vec() }, 3);
        assert_eq!(w(&[true, true], &[false]), None);
        assert_eq!(w(&[true, true], &[false, false]), Some(Side::Left));
        assert_eq!(w(&[true, false, false], &[true, true]), Some(Side::Right));
        assert_eq!(w(&[true; 3], &[true; 3]), None);
        assert_eq!(w(&[true, true, true, false], &[true; 3]), None);
        assert_eq!(w(&[true, true, true, false], &[true; 4]), Some(Side::Right));
        assert_eq!(w(&[], &[]), None);
    }

    #[test]
    fn names_and_fields() {
        assert_eq!((nth(1), nth(12), nth(22), nth(113)), ("1st".into(), "12th".into(), "22nd".into(), "113th".into()));
        let v = json!({"clock": "9.4", "timers": {"clock": {"ms": 1}}, "left": {"score": 3, "arrow": true, "line": [1, 0]}, "pens": [{"a": 1}]});
        assert_eq!(Value::Object(fields(&v)), json!({"clock": "0:09", "left_score": 3, "left_arrow": "1", "left_line_1": 1, "left_line_2": 0}));
        assert_eq!(steady(&v), json!({"left": {"score": 3, "arrow": true, "line": [1, 0]}, "pens": [{"a": 1}]}));
    }
}
