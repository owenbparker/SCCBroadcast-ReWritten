//! Port of apps/valhud/valhud/reader.py's reading loops and their helpers:
//! `BuyBanner`, `_name_key` / `_close_names` / `NameKeeper` (seat names kept
//! for a map), `ReadingHealth` (the "Reading check" line), `ScreenReader`
//! (the full read twice a second, the fast health-bar loop ten times a
//! second, the observer PC's spectate loop) and `SelectTracker` (agent
//! select), plus `_similar`.
//!
//! The HUD server builds a [`ScreenReader`] with its `send` (the Python
//! app's `send(update)`: merged into the game state; the reply is what the
//! Python `send` returned, `Value::Null` for None) and turns it on with
//! [`ScreenReader::set_enabled`] / [`ScreenReader::set_spectate`].

use crate::capture::{self, capture_valorant};
use crate::difflib;
use crate::game;
use crate::glyphbank::GlyphBank;
use crate::killfeed::{self, Kill, LiveKda};
use crate::ocr::{Ocr, WindowsOcr};
use crate::pil::Image;
use crate::reader::{
    self, attacking_side, buy_phase, clock_face, drop_shadow_fields, health_bar, in_match, read_frame, read_summary,
    read_timeout, scoreboard_open, seat_rows, spectated_agent, spectated_text, summary_open, Agents, Captured,
    ClockWatch, Frame, Geom, Seat, Side,
};
use crate::recorder::MatchRecorder;
use crate::selectreader;
use crate::steady::Steady;
use crate::tracker::Tracker;
use parking_lot::{Condvar, Mutex};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The HUD's `send(update)`: Ok(reply) (Null for None), Err when it failed
/// (an I/O error inside: "Couldn't send to the GFX PC").
pub type SendFn = Arc<dyn Fn(Value) -> anyhow::Result<Value> + Send + Sync>;

fn now() -> f64 {
    crate::now()
}

/// `threading.Event`.
#[derive(Default)]
pub struct Event {
    set: Mutex<bool>,
    cv: Condvar,
}

impl Event {
    pub fn set(&self) {
        *self.set.lock() = true;
        self.cv.notify_all();
    }
    pub fn clear(&self) {
        *self.set.lock() = false;
    }
    pub fn is_set(&self) -> bool {
        *self.set.lock()
    }
    /// Waits up to `secs` for the event; true if it's set.
    pub fn wait(&self, secs: f64) -> bool {
        let mut g = self.set.lock();
        if !*g {
            let _ = self.cv.wait_for(&mut g, Duration::from_secs_f64(secs.max(0.0)));
        }
        *g
    }
}

/// A reading loop's thread that can be switched on and off at any moment:
/// switched on again while the old run is still finishing, that run carries
/// on (or is followed by a new one), so it's never "on" with nothing reading.
#[derive(Default)]
pub struct Loop {
    pub stop: Event,
    running: Mutex<bool>,
}

impl Loop {
    /// `body` runs until [`Loop::stop`] is set; started again if it crashes.
    pub fn on(self: &Arc<Self>, name: &'static str, mut body: impl FnMut() + Send + 'static) {
        let mut running = self.running.lock();
        self.stop.clear();
        if std::mem::replace(&mut *running, true) {
            return;
        }
        let l = self.clone();
        let r = std::thread::Builder::new().name(name.into()).spawn(move || loop {
            scc_core::guard::keep(name, |m| crate::log().error(m), &mut body);
            let mut running = l.running.lock();
            if l.stop.is_set() {
                *running = false;
                return;
            }
        });
        if r.is_err() {
            *running = false;
        }
    }
}

fn obj(v: &mut Value) -> &mut Map<String, Value> {
    if !v.is_object() {
        *v = Value::Object(Map::new());
    }
    v.as_object_mut().unwrap()
}

fn seat_of(p: &Value) -> Option<Seat> {
    Some((Side::parse(p.get("team")?.as_str()?)?, p.get("slot")?.as_i64()?))
}

fn is_some(v: Option<&Value>) -> bool {
    v.is_some_and(|v| !v.is_null())
}

// --- BuyBanner --------------------------------------------------------------

/// `BuyBanner`: the buy phase from the BUY PHASE banner: on as soon as it's
/// seen, off once it's been gone two reads running.
#[derive(Clone, Debug, Default)]
pub struct BuyBanner {
    pub on: bool,
    pub missed: u32,
}

impl BuyBanner {
    pub fn new() -> BuyBanner {
        BuyBanner::default()
    }

    pub fn seen(&mut self, banner: bool) -> &'static str {
        if banner {
            self.on = true;
            self.missed = 0;
        } else if self.on {
            self.missed += 1;
            if self.missed >= 2 {
                self.on = false;
            }
        }
        if self.on {
            "buy"
        } else {
            "combat"
        }
    }
}

// --- names ------------------------------------------------------------------

/// `_name_key(text)`: lower case letters and digits only.
pub fn name_key(text: &str) -> String {
    text.chars().flat_map(|c| c.to_lowercase()).filter(|c| c.is_alphanumeric()).collect()
}

/// `_close_names(a, b)`: two readings of one name?
pub fn close_names(a: &str, b: &str) -> bool {
    let (a, b) = (name_key(a), name_key(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let (la, lb) = (a.chars().count(), b.chars().count());
    if a == b || (la.min(lb) >= 3 && (a.starts_with(&b) || b.starts_with(&a))) {
        return true;
    }
    la >= 4 && lb >= 4 && difflib::ratio(&a, &b) >= 0.8
}

#[derive(Clone, Debug, Default)]
struct SeatName {
    name: Option<String>,
    counts: Vec<(String, i64)>, // (insertion-ordered like the Python dict)
    locked: bool,
    pending: Option<String>,
    run: i64,
}

fn count_of(counts: &[(String, i64)], t: &str) -> i64 {
    counts.iter().find(|(k, _)| k == t).map(|(_, n)| *n).unwrap_or(0)
}

/// `NameKeeper`: seat names for a map, read off the Tab scoreboard.
#[derive(Clone, Debug, Default)]
pub struct NameKeeper {
    seats: HashMap<Seat, SeatName>,
}

impl NameKeeper {
    pub const LOCK: i64 = 4;
    pub const CHANGE: i64 = 6;

    pub fn new() -> NameKeeper {
        NameKeeper::default()
    }

    pub fn name(&self, seat: Seat) -> Option<String> {
        self.seats.get(&seat).and_then(|s| s.name.clone())
    }

    pub fn locked(&self, seat: Seat) -> bool {
        self.seats.get(&seat).is_some_and(|s| s.locked)
    }

    pub fn offer(&mut self, seat: Seat, text: &str) -> Option<String> {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let s = self.seats.entry(seat).or_default();
        let have = s.name.clone();
        if text.is_empty() {
            return have;
        }
        if let Some(have) = &have {
            if Self::tagged(&text, have) {
                return Some(have.clone()); // (a team tag left on: not counted)
            }
            if close_names(&text, have) || Self::tagged(have, &text) {
                s.pending = None;
                s.run = 0;
                if Self::tagged(have, &text) {
                    // (the tag was on the first readings: the name is without it)
                    let n = count_of(&s.counts, have);
                    s.counts = vec![(text.clone(), n)];
                }
                match s.counts.iter_mut().find(|(k, _)| *k == text) {
                    Some(c) => c.1 += 1,
                    None => s.counts.push((text.clone(), 1)),
                }
                s.name = Some(Self::best(&s.counts));
                s.locked = s.locked || s.counts.iter().map(|c| c.1).sum::<i64>() >= Self::LOCK;
                return s.name.clone();
            }
        }
        // A different name.
        s.run = if s.pending.as_ref().is_some_and(|p| name_key(p) == name_key(&text)) { s.run + 1 } else { 1 };
        s.pending = Some(text.clone());
        let need = if s.locked { Self::CHANGE } else { 2 };
        if (have.is_none() && s.run >= 2) || (have.is_some() && s.run >= need) {
            s.name = Some(text.clone());
            s.counts = vec![(text, s.run)];
            s.locked = false;
            s.pending = None;
            s.run = 0;
        }
        s.name.clone()
    }

    /// `_best(counts)`: the letters read most (the longer on a tie), written
    /// with the fewest spaces it's been read with twice.
    fn best(counts: &[(String, i64)]) -> String {
        let mut by_key: Vec<(String, i64)> = vec![];
        for (t, n) in counts {
            let k = name_key(t);
            match by_key.iter_mut().find(|(kk, _)| *kk == k) {
                Some(e) => e.1 += n,
                None => by_key.push((k, *n)),
            }
        }
        // (max keeps the first of equals)
        let mut key = &by_key[0];
        for e in &by_key[1..] {
            if (e.1, e.0.chars().count()) > (key.1, key.0.chars().count()) {
                key = e;
            }
        }
        let mut best: Option<(&String, (bool, i64, i64))> = None;
        for (t, n) in counts {
            if name_key(t) != key.0 {
                continue;
            }
            let score = (*n >= 2, -(t.matches(' ').count() as i64), *n);
            if best.as_ref().map_or(true, |b| score > b.1) {
                best = Some((t, score));
            }
        }
        best.map(|b| b.0.clone()).unwrap_or_default()
    }

    /// `_tagged(text, name)`: text is name with a short team tag in front.
    pub fn tagged(text: &str, name: &str) -> bool {
        let words: Vec<&str> = text.split_whitespace().collect();
        words.len() >= 2 && words[0].chars().count() <= 5 && name_key(&words[1..].join(" ")) == name_key(name)
    }
}

// --- ReadingHealth ----------------------------------------------------------

/// `ReadingHealth`: how the reading's going, in one line for Live data.
#[derive(Clone, Debug)]
pub struct ReadingHealth {
    pub frames: Vec<(f64, String)>,
    pub reads: Vec<(f64, f64)>,
    /// What the rules held back this map, by kind (in the order first held).
    pub held: Vec<(String, i64)>,
}

impl Default for ReadingHealth {
    fn default() -> ReadingHealth {
        ReadingHealth::new()
    }
}

impl ReadingHealth {
    pub const WINDOW: f64 = 60.0;
    pub const SLOW: f64 = 1.5;

    pub fn new() -> ReadingHealth {
        ReadingHealth { frames: vec![], reads: vec![], held: vec![("score".into(), 0), ("kda".into(), 0), ("name".into(), 0)] }
    }

    pub fn new_map(&mut self) {
        for h in &mut self.held {
            h.1 = 0;
        }
    }

    pub fn held_add(&mut self, kind: &str) {
        match self.held.iter_mut().find(|h| h.0 == kind) {
            Some(h) => h.1 += 1,
            None => self.held.push((kind.into(), 1)),
        }
    }

    pub fn held_of(&self, kind: &str) -> i64 {
        self.held.iter().find(|h| h.0 == kind).map(|h| h.1).unwrap_or(0)
    }

    pub fn frame(&mut self, what: &str, now: Option<f64>) {
        let now = now.unwrap_or_else(crate::now);
        self.frames.retain(|f| now - f.0 < Self::WINDOW);
        self.frames.push((now, what.into()));
    }

    pub fn read(&mut self, took: f64, now: Option<f64>) {
        let now = now.unwrap_or_else(crate::now);
        self.reads.retain(|r| now - r.0 < Self::WINDOW);
        self.reads.push((now, took));
    }

    pub fn info(&self, now: Option<f64>) -> Value {
        let now = now.unwrap_or_else(crate::now);
        let frames: Vec<&str> = self.frames.iter().filter(|f| now - f.0 < Self::WINDOW).map(|f| f.1.as_str()).collect();
        let reads: Vec<f64> = self.reads.iter().filter(|r| now - r.0 < Self::WINDOW).map(|r| r.1).collect();
        let count = |w: &str| frames.iter().filter(|f| **f == w).count();
        let mut warn: Vec<String> = vec![];
        if !frames.is_empty() {
            let n = frames.len() as f64;
            if count("none") as f64 > n / 2.0 {
                warn.push("VALORANT's window isn't being found: pick it under Game window".into());
            } else if count("black") as f64 > n / 4.0 {
                warn.push(format!(
                    "{} of the last {} captures were black (the game hidden or minimised)",
                    count("black"),
                    frames.len()
                ));
            }
        }
        let took = if reads.is_empty() { None } else { Some(reads.iter().sum::<f64>() / reads.len() as f64) };
        let took_t = took.filter(|t| *t != 0.0);
        if let Some(t) = took_t {
            if t > Self::SLOW {
                warn.push(format!(
                    "a full read takes {t:.1} s (the PC is busy): turn on 'Run game HUDs as separate programs' in Settings, or close what else is running"
                ));
            }
        }
        let held = self.held.iter().filter(|h| h.1 != 0).map(|h| format!("{} {}", h.1, h.0)).collect::<Vec<_>>().join(", ");
        let mut line = String::from("Reading check: ");
        line += &if warn.is_empty() { "good.".to_string() } else { warn.join("; ") + "." };
        if !held.is_empty() {
            line += &format!(" Misreads held back this map: {held}.");
        }
        if let (Some(t), true) = (took_t, warn.is_empty()) {
            line += &format!(" Full read {t:.1} s.");
        }
        let mut counts = Map::new();
        for f in &frames {
            if !counts.contains_key(*f) {
                counts.insert((*f).into(), json!(count(f)));
            }
        }
        let held_map: Map<String, Value> = self.held.iter().map(|h| (h.0.clone(), json!(h.1))).collect();
        json!({"line": line, "warn": !warn.is_empty(),
               "read_s": took_t.map(|t| crate::np::round_nd(t, 2)),
               "held": held_map, "frames": counts})
    }
}

// --- SelectTracker ----------------------------------------------------------

#[derive(Default)]
struct SelectState {
    active: bool,
    seen_at: f64,
    empty_since: f64,
    unread_since: f64,
    names: selectreader::Names,
    layout: Option<selectreader::Layout>,
    // (agent, locked) as read: the values themselves ("" is not None), as
    // the Python compares them
    steady: HashMap<(String, i64), (Value, Value)>,
    pending: HashMap<(String, i64), (Value, Value)>,
    blank_since: HashMap<(String, i64), f64>,
    known: Vec<String>,
}

/// `SelectTracker`: agent select off the screen: sends each reading as
/// {"agent_select": ...} once a card's new agent or lock has been seen twice
/// running, and says when agent select is over.
pub struct SelectTracker {
    send: SendFn,
    checked_at: Mutex<f64>,
    active: AtomicBool,
    state: Mutex<SelectState>,
}

impl SelectTracker {
    pub const HOLD: f64 = 120.0;
    pub const AWAY: f64 = 15.0;
    pub const HOVER_GONE: f64 = 1.5;

    pub fn new(send: SendFn) -> SelectTracker {
        SelectTracker { send, checked_at: Mutex::new(0.0), active: AtomicBool::new(false), state: Mutex::new(SelectState::default()) }
    }

    pub fn active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    pub fn checked_at(&self) -> f64 {
        *self.checked_at.lock()
    }

    /// The cards' names read so far (`_names`).
    pub fn card_names(&self) -> selectreader::Names {
        self.state.lock().names.clone()
    }

    /// Sets the cards' names (tests: the Python tests set `t._names`).
    pub fn set_card_names(&self, names: selectreader::Names) {
        self.state.lock().names = names;
    }

    /// Names the players are known by (from the app's replies).
    pub fn known(&self) -> Vec<String> {
        self.state.lock().known.clone()
    }

    pub fn set_known(&self, known: Vec<String>) {
        self.state.lock().known = known;
    }

    /// Seconds a card's shown a portrait the reader can't name.
    pub fn unread_for(&self) -> f64 {
        let s = self.state.lock();
        if s.active && s.unread_since != 0.0 {
            now() - s.unread_since
        } else {
            0.0
        }
    }

    /// Seconds agent select's been on screen with no agent read on any card.
    pub fn empty_for(&self) -> f64 {
        let s = self.state.lock();
        if s.active && s.empty_since != 0.0 {
            now() - s.empty_since
        } else {
            0.0
        }
    }

    fn send(&self, v: Value) -> Value {
        (self.send)(v).unwrap_or(Value::Null)
    }

    fn reset_cards(s: &mut SelectState) {
        s.names = selectreader::Names::default();
        s.steady.clear();
        s.pending.clear();
        s.blank_since.clear();
    }

    /// `check(image, ocr)`: is agent select on screen? (If so, it's read and sent.)
    /// `frame` is the captured frame (as Python's image, which carries the
    /// capture's info: a window capture isn't letterbox-checked).
    pub fn check(&self, frame: &Frame, ocr: Option<&dyn Ocr>) -> anyhow::Result<bool> {
        let mut s = self.state.lock();
        *self.checked_at.lock() = now();
        let mut layout = s.layout.take().unwrap_or_default();
        let known = s.known.clone();
        let reading = selectreader::read(frame, ocr, &mut s.names, Some(&mut layout), &known);
        s.layout = Some(layout);
        let reading = reading?;
        let Some(mut reading) = reading else {
            if !s.active {
                return Ok(false);
            }
            // Agent select stays up through the loading screen, until the
            // match's top bar shows (or it's been too long).
            let in_game = in_match(frame, None);
            if in_game || now() - s.seen_at > Self::HOLD {
                s.active = false;
                self.active.store(false, Ordering::SeqCst);
                s.empty_since = 0.0;
                Self::reset_cards(&mut s);
                self.send(json!({"source": "screen", "agent_select": {"active": false}}));
                crate::log().info("Agent select over: the match is on");
                return Ok(false);
            }
            self.send(json!({"source": "screen", "agent_select": {"active": true}})); // (still up)
            return Ok(true);
        };
        if s.seen_at != 0.0 && now() - s.seen_at > Self::AWAY {
            // Gone a while and back: its cards and names start again.
            Self::reset_cards(&mut s);
            s.empty_since = 0.0;
            s.unread_since = 0.0;
            if s.active {
                self.send(json!({"source": "screen", "agent_select": {"active": false}}));
            }
            s.active = false;
            self.active.store(false, Ordering::SeqCst);
        }
        s.seen_at = now();
        if !s.active {
            let map = reading.get("map").and_then(Value::as_str).filter(|m| !m.is_empty());
            crate::log().info(format!("Agent select on screen{}", map.map(|m| format!(" ({m})")).unwrap_or_default()));
        }
        s.active = true;
        self.active.store(true, Ordering::SeqCst);
        let r = obj(&mut reading);
        let any_agent = r["players"].as_array().unwrap().iter().any(|p| crate::truthy(&p["agent"]));
        if any_agent {
            s.empty_since = 0.0;
        } else if s.empty_since == 0.0 {
            s.empty_since = now();
        }
        let unread = r.shift_remove("unread").map(|v| crate::truthy(&v)).unwrap_or(false);
        if !unread {
            s.unread_since = 0.0;
        } else if s.unread_since == 0.0 {
            s.unread_since = now();
        }
        let counts = r.shift_remove("locked_count").unwrap_or(Value::Null);
        let t = now();
        let before: HashMap<(String, i64), bool> = s.steady.iter().map(|(k, v)| (k.clone(), crate::truthy(&v.1))).collect();
        let mut raw: HashMap<(String, i64), (Value, Value)> = HashMap::new();
        let tr = crate::truthy;
        for p in r["players"].as_array_mut().unwrap() {
            let key = (p["team"].as_str().unwrap_or("").to_string(), p["slot"].as_i64().unwrap_or(0));
            let mut value = (p["agent"].clone(), p["locked"].clone());
            let held = s.steady.get(&key).cloned();
            if let Some(h) = &held {
                if tr(&h.1) && !(tr(&value.1) && tr(&value.0)) {
                    value = h.clone(); // Locked in is final.
                }
            }
            if held.as_ref().is_some_and(|h| tr(&h.0) && !tr(&h.1)) && !tr(&value.0) {
                // A hovered agent read as gone: only gone once it's stayed gone.
                let since = *s.blank_since.entry(key.clone()).or_insert(t);
                if t - since < Self::HOVER_GONE {
                    value = held.clone().unwrap();
                }
            } else {
                s.blank_since.remove(&key);
            }
            if tr(&value.0) && tr(&value.1) {
                raw.insert(key.clone(), value.clone());
            }
            if !s.steady.contains_key(&key) || s.pending.get(&key) == Some(&value) {
                s.steady.insert(key.clone(), value.clone());
            }
            s.pending.insert(key.clone(), value);
            let st = s.steady[&key].clone();
            p["agent"] = st.0;
            p["locked"] = st.1;
        }
        Self::check_locks(&mut s, r["players"].as_array_mut().unwrap(), &counts, &before, &raw);
        let reply = self.send(json!({"source": "screen", "agent_select": reading}));
        if let Some(list) = reply.get("known_names").and_then(Value::as_array) {
            s.known = list.iter().take(80).filter(|n| crate::truthy(n)).map(scc_core::pyjson::py_str).collect();
        }
        Ok(true)
    }

    /// `_check_locks`: each side's locked cards against its "LOCKED IN" squares.
    fn check_locks(
        s: &mut SelectState,
        players: &mut [Value],
        counts: &Value,
        before: &HashMap<(String, i64), bool>,
        raw: &HashMap<(String, i64), (Value, Value)>,
    ) {
        let Some(counts) = counts.as_object() else { return };
        for (side, n) in counts {
            let n = n.as_i64().unwrap_or(0);
            let mine: Vec<usize> = (0..players.len()).filter(|&i| players[i]["team"].as_str() == Some(side)).collect();
            let has_agent = |p: &Value| crate::truthy(&p["agent"]);
            let locked: Vec<usize> = mine.iter().copied().filter(|&i| crate::truthy(&players[i]["locked"]) && has_agent(&players[i])).collect();
            let mut extra = locked.len() as i64 - n;
            for &i in &locked {
                if extra <= 0 {
                    break;
                }
                let key = (side.clone(), players[i]["slot"].as_i64().unwrap_or(0));
                if !before.get(&key).copied().unwrap_or(false) {
                    players[i]["locked"] = json!(false);
                    let agent = players[i]["agent"].clone();
                    s.steady.insert(key.clone(), (agent.clone(), json!(false)));
                    s.pending.insert(key, (agent, json!(false)));
                    extra -= 1;
                }
            }
            let mut room = n - mine.iter().filter(|&&i| crate::truthy(&players[i]["locked"]) && has_agent(&players[i])).count() as i64;
            for &i in &mine {
                let key = (side.clone(), players[i]["slot"].as_i64().unwrap_or(0));
                if room > 0 && raw.contains_key(&key) && !crate::truthy(&players[i]["locked"]) {
                    let v = raw[&key].clone();
                    players[i]["agent"] = v.0.clone();
                    players[i]["locked"] = v.1.clone();
                    s.steady.insert(key.clone(), v.clone());
                    s.pending.insert(key, v);
                    room -= 1;
                }
            }
            let picked: Vec<usize> = mine.iter().copied().filter(|&i| has_agent(&players[i])).collect();
            if n != 0
                && picked.len() as i64 == n
                && (picked.iter().filter(|&&i| crate::truthy(&players[i]["locked"])).count() as i64) < n
            {
                for &i in &picked {
                    players[i]["locked"] = json!(true);
                    let key = (side.clone(), players[i]["slot"].as_i64().unwrap_or(0));
                    s.steady.insert(key, (players[i]["agent"].clone(), json!(true)));
                }
            }
        }
    }
}

/// `_similar(a, b)`: names close enough (l/1, o/0, symbols aside).
pub fn similar(a: &str, b: &str) -> bool {
    let norm = |t: &str| -> String {
        t.to_lowercase().replace('1', "l").replace('0', "o").chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
    };
    difflib::ratio(&norm(a), &norm(b)) >= 0.75
}

// --- ScreenReader -----------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
/// A seat's ult as read: READY, or (points, max).
pub enum Ult {
    Ready,
    Points(i64, i64),
}

/// A kill bar's signature (what `_kill_bars` remembers it by).
pub type BarKey = (Vec<u8>, &'static str, &'static str, Side, Vec<(Seat, String)>);

/// What the observer PC's loop (`_run_spectate`) keeps between looks.
pub struct SpectateLoop {
    last: Option<Value>,
    sent_at: f64,
    last_reason: Option<String>,
    text: String,
    text_at: f64,
    wait: f64,
    card: Steady<(String, String)>,
    kept_text: String,
    kept_at: f64,
    geom: Option<Geom>,
}

impl Default for SpectateLoop {
    fn default() -> Self {
        Self::new()
    }
}

impl SpectateLoop {
    pub fn new() -> SpectateLoop {
        SpectateLoop {
            last: None,
            sent_at: 0.0,
            last_reason: None,
            text: String::new(),
            text_at: 0.0,
            wait: ScreenReader::SPECTATE_EVERY,
            card: Steady::new(2, 0.8),
            kept_text: String::new(),
            kept_at: 0.0,
            geom: None,
        }
    }
}

/// What the fast loop (`_run_alive`) keeps between looks.
#[derive(Default)]
pub struct AliveLoop {
    last: Option<Value>,
    sent_at: f64,
}

/// What the full read keeps between frames (the Python object's `_score`,
/// `_rounds`, ... attributes; open as they are in Python, for tests).
#[derive(Default)]
pub struct MainState {
    pub score: Option<(i64, i64)>,
    pub score_before: Option<(i64, i64)>,
    pub score_pending: Option<(i64, i64)>,
    pub score_seen: i64,
    pub score_read_at: Option<f64>,
    pub select_seen: bool,
    pub names: NameKeeper,
    pub summary_at: f64,
    pub summary_seen: Option<Vec<Value>>,
    pub summary_sent: Option<Vec<Value>>,
    pub ults: HashMap<Seat, Ult>,
    pub ults_pending: HashMap<Seat, Ult>,
    pub rounds: Vec<Value>,
    pub rounds_pending: Option<Vec<(Value, Value)>>,
    pub rounds_seen: i64,
    pub held_now: Vec<(String, String)>,
    pub kept_at: HashMap<String, f64>,
    pub kept: u32,
    pub bar_cache: HashMap<BarKey, (f64, Kill)>,
    pub shadow_differs: f64,
    pub bank_saved: f64,
    pub detail: String,
    pub health: ReadingHealth,
}

impl MainState {
    /// The steady score (`_score`): set by tests the way the Python tests
    /// set the attribute.
    pub fn set_score(&mut self, score: Option<(i64, i64)>) {
        self.score = score;
    }

    /// This frame's readings the rules held back so far: (kind, what).
    pub fn held_now(&self) -> &[(String, String)] {
        &self.held_now
    }
}

/// `ScreenReader`: reads the game in the background and hands each update to `send`.
pub struct ScreenReader {
    send: SendFn,
    pub status: Mutex<String>,
    enabled: AtomicBool,
    pub last: Mutex<Option<Value>>,
    read_at: Mutex<f64>,
    /// (side, slot) -> agent, kept for the match.
    pub agents: Mutex<Agents>,
    agent_votes: Mutex<HashMap<Seat, Vec<(String, i64)>>>,
    pub banner: Mutex<BuyBanner>,
    /// K/D/A through the round (scoreboard + deaths + kill feed).
    kda: Mutex<Arc<LiveKda>>,
    dead_reads: Mutex<HashMap<Seat, (bool, i64, f64)>>,
    reading: Arc<Loop>,
    alive: Arc<Loop>,
    spectate: AtomicBool,
    pub spectate_status: Mutex<String>,
    spectating: Arc<Loop>,
    pub ocr: Option<Arc<dyn Ocr>>,
    /// Agent select, when it's on screen.
    pub select: SelectTracker,
    /// The match recorder (set by the app): keeps frames for replay.
    pub recorder: Mutex<Option<Arc<MatchRecorder>>>,
    /// The new reader, in shadow mode (tracker.rs).
    pub tracker: Mutex<Tracker>,
    /// Digits by shape (glyphbank.rs), kept in glyphs.json.
    pub bank: GlyphBank,
    fast_at: Mutex<f64>,
    pub main: Mutex<MainState>,
    clock: Mutex<ClockWatch>,
    spectate_clock: Mutex<ClockWatch>,
    data_dir: PathBuf,
    pub available: bool,
    pub reason: String,
}

impl ScreenReader {
    pub const SPECTATE_EVERY: f64 = 0.25;
    pub const SPECTATE_FAST: f64 = 0.1;
    pub const SPECTATE_RESEND: f64 = 0.5;
    pub const TEXT_GONE: f64 = 1.0;
    pub const KEEP_EVERY: f64 = 30.0;
    pub const KEEP_MAX: u32 = 20;
    pub const ALIVE_EVERY: f64 = 0.1;
    pub const ALIVE_TOP: f64 = 170.0;
    pub const DEAD_READS: i64 = 2;
    pub const BACK_FOR: f64 = 0.7;
    pub const SUMMARY_EVERY: f64 = 2.0;

    /// `ScreenReader(send)`: `data_dir` is the HUD's data folder (glyphs.json,
    /// frames/auto). Text recognition is Windows' own; elsewhere the reader
    /// isn't available (as in the Python app).
    pub fn new(send: SendFn, data_dir: &Path) -> Arc<ScreenReader> {
        let (available, reason, ocr) = Self::check();
        Self::build(send, data_dir, available, reason, ocr)
    }

    /// A reader with the given text recognition, available whatever the
    /// platform (tests, replays, the parity harness).
    pub fn with_ocr(send: SendFn, data_dir: &Path, ocr: Option<Arc<dyn Ocr>>) -> Arc<ScreenReader> {
        Self::build(send, data_dir, true, String::new(), ocr)
    }

    fn build(send: SendFn, data_dir: &Path, available: bool, reason: String, ocr: Option<Arc<dyn Ocr>>) -> Arc<ScreenReader> {
        let main = MainState { bank_saved: now(), health: ReadingHealth::new(), ..Default::default() };
        Arc::new(ScreenReader {
            send: send.clone(),
            status: Mutex::new("off".into()),
            enabled: AtomicBool::new(false),
            last: Mutex::new(None),
            read_at: Mutex::new(0.0),
            agents: Mutex::new(Agents::new()),
            agent_votes: Mutex::new(HashMap::new()),
            banner: Mutex::new(BuyBanner::new()),
            kda: Mutex::new(Arc::new(LiveKda::new())),
            dead_reads: Mutex::new(HashMap::new()),
            reading: Default::default(),
            alive: Default::default(),
            spectate: AtomicBool::new(false),
            spectate_status: Mutex::new("off".into()),
            spectating: Default::default(),
            ocr,
            select: SelectTracker::new(send),
            recorder: Mutex::new(None),
            tracker: Mutex::new(Tracker::new()),
            bank: GlyphBank::new(Some(data_dir.join("glyphs.json"))),
            fast_at: Mutex::new(0.0),
            main: Mutex::new(main),
            clock: Mutex::new(ClockWatch::new()),
            spectate_clock: Mutex::new(ClockWatch::new()),
            data_dir: data_dir.to_path_buf(),
            available,
            reason,
        })
    }

    /// `_check()`: (available, reason, text recognition).
    fn check() -> (bool, String, Option<Arc<dyn Ocr>>) {
        if !cfg!(windows) {
            return (false, "Reading the screen only works on Windows".into(), None);
        }
        capture::make_dpi_aware(); // real pixels, whatever the display scaling
        match WindowsOcr::new() {
            Ok(o) => (true, String::new(), Some(Arc::new(o) as Arc<dyn Ocr>)),
            Err(e) => (false, format!("Screen reading unavailable: RuntimeError(\"{e}\")"), None),
        }
    }

    fn ocr(&self) -> Option<&dyn Ocr> {
        self.ocr.as_deref()
    }

    pub fn kda(&self) -> Arc<LiveKda> {
        self.kda.lock().clone()
    }

    /// When the last full read was (`read_at`), 0 before the first.
    pub fn read_at(&self) -> f64 {
        *self.read_at.lock()
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    pub fn spectating(&self) -> bool {
        self.spectate.load(Ordering::SeqCst)
    }

    /// `info()`: for the HUD's status.
    pub fn info(&self) -> Value {
        let enabled = self.enabled();
        let read_at = *self.read_at.lock();
        let main = self.main.lock();
        json!({
            "available": self.available, "enabled": enabled,
            "status": if self.available { self.status.lock().clone() } else { self.reason.clone() },
            "detail": if enabled { main.detail.clone() } else { String::new() },
            "window": capture::capture_window(),
            "spectate": self.spectating(),
            "spectate_status": if self.available { self.spectate_status.lock().clone() } else { self.reason.clone() },
            "age": if read_at != 0.0 { json!(crate::np::round_nd(now() - read_at, 1)) } else { Value::Null },
            "health": if enabled { main.health.info(None) } else { Value::Null },
        })
    }

    /// `set_enabled(on)`: the full read and the fast loop on or off.
    pub fn set_enabled(self: &Arc<Self>, on: bool) {
        let en = on && self.available;
        let was = self.enabled.swap(en, Ordering::SeqCst);
        if en {
            let me = self.clone();
            self.reading.on("val-reader", move || me.run());
            let me = self.clone();
            self.alive.on("val-reader-alive", move || me.run_alive());
            if !was {
                crate::log().info("Reading VALORANT off the screen");
            }
        } else {
            self.reading.stop.set();
            self.alive.stop.set();
            *self.status.lock() = "off".into();
        }
    }

    /// Sets the enabled flag alone, no loops started (tests and the parity
    /// harness, which drive [`ScreenReader::look_at`] and
    /// [`ScreenReader::alive_look`] themselves).
    pub fn mark_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::SeqCst);
    }

    /// Sets the spectate flag alone, no loop started (see
    /// [`ScreenReader::mark_enabled`]; the harness drives
    /// [`ScreenReader::spectate_look`]).
    pub fn mark_spectate(&self, on: bool) {
        self.spectate.store(on, Ordering::SeqCst);
    }

    /// `stop()`: every loop stops.
    pub fn stop(&self) {
        self.reading.stop.set();
        self.alive.stop.set();
        self.spectating.stop.set();
    }

    /// `set_spectate(on)`: observer client: track who's being spectated.
    pub fn set_spectate(self: &Arc<Self>, on: bool) -> Result<(), String> {
        if on && !self.available {
            return Err(self.reason.clone());
        }
        let was = self.spectate.swap(on, Ordering::SeqCst);
        if on {
            let me = self.clone();
            self.spectating.on("val-spectate", move || me.run_spectate());
            if !was {
                crate::log().info("Scanning for the spectated player");
            }
        } else {
            self.spectating.stop.set();
            *self.spectate_status.lock() = "off".into();
            let _ = (self.send)(json!({"source": "observer", "spectating": {"text": ""}}));
        }
        Ok(())
    }

    fn grab_area(bx: (i64, i64, i64, i64)) -> Option<Captured> {
        crate::times().time("spectate.capture_area", || capture_valorant(None, Some(bx)).ok())
    }

    /// `_run_spectate`: the observer PC's look at who's spectated, 4-10 times a second.
    fn run_spectate(&self) {
        let mut st = SpectateLoop::new();
        while !self.spectating.stop.is_set() {
            if let Some(wait) = self.spectate_look(&mut st) {
                self.spectating.stop.wait(wait);
            }
        }
    }

    /// One look of the observer PC's loop (the body of `_run_spectate`'s
    /// loop): Some(seconds to wait before the next), or None for straight
    /// away (the window changed size: a whole frame next).
    pub fn spectate_look(&self, st: &mut SpectateLoop) -> Option<f64> {
        let SpectateLoop { last, sent_at, last_reason, text, text_at, wait, card, kept_text, kept_at, geom } = st;
        {
            let mut reason: Option<String> = None;
            let t_look = Instant::now();
            let res: anyhow::Result<bool> = (|| {
                let since = now() - self.select.checked_at();
                let due = since >= 1.0 || (self.select.active() && since >= 0.5);
                let mut frame: Option<Frame> = None;
                if due || geom.is_none() {
                    let got = crate::times().time("spectate.capture_whole", || capture_valorant(None, None));
                    match got {
                        Ok(c) => {
                            let f = Frame::from_captured(c);
                            *geom = Some(f.geom);
                            if due {
                                let sel = crate::times().time("select.check", || self.select.check(&f, self.ocr()))?;
                                frame = Some(f);
                                if sel {
                                    frame = None;
                                }
                            } else if self.select.active() {
                                frame = None;
                            } else {
                                frame = Some(f);
                            }
                        }
                        Err(r) => reason = Some(r),
                    }
                } else if !self.select.active() {
                    frame = Some(Frame::regions(geom.unwrap(), Box::new(Self::grab_area)));
                }
                let Some(frame) = frame else { return Ok(true) };
                let changed = |f: &Frame| f.geometry_changed();
                let seen = spectated_agent(&frame);
                if changed(&frame) {
                    return Ok(false);
                }
                let got = card.see(seen.map(|(a, s)| (a, s.to_string())), None);
                let (agent, side) = match got {
                    Some((a, s)) => (Some(a), Some(s)),
                    None => (None, None),
                };
                if agent.is_some() {
                    *wait = Self::SPECTATE_FAST;
                    let last_pair = last.as_ref().map(|l| (l["agent"].as_str().map(str::to_string), l["side"].as_str().map(str::to_string)));
                    if last_pair.is_some() && last_pair != Some((agent.clone(), side.clone())) {
                        *text = String::new();
                        *text_at = 0.0;
                    } else if now() - *text_at > 2.0 {
                        *text = match self.ocr() {
                            Some(o) => spectated_text(&frame, o)?,
                            None => String::new(),
                        };
                        *text_at = now();
                    }
                } else {
                    *wait = Self::SPECTATE_EVERY;
                    *text = match self.ocr() {
                        Some(o) => spectated_text(&frame, o)?,
                        None => String::new(),
                    };
                    if !text.is_empty() {
                        *kept_text = text.clone();
                        *kept_at = now();
                    } else if !kept_text.is_empty() && now() - *kept_at < Self::TEXT_GONE {
                        *text = kept_text.clone();
                    }
                }
                if changed(&frame) {
                    return Ok(false);
                }
                let mut reading = json!({"text": *text, "agent": agent, "side": side});
                if let Some(attackers) = attacking_side(&frame) {
                    let to = read_timeout(&frame, self.ocr());
                    let buy = buy_phase(&frame);
                    let face = clock_face(&frame);
                    if changed(&frame) {
                        return Ok(false);
                    }
                    let r = obj(&mut reading);
                    let has_to = to.is_some();
                    r.insert(
                        "timeout".into(),
                        match to {
                            Some(mut t) => {
                                obj(&mut t).insert("attackers".into(), json!(attackers.as_str()));
                                t
                            }
                            None => Value::Null,
                        },
                    );
                    r.insert("tech_pause".into(), json!(self.spectate_clock.lock().see(face, None, has_to, buy)));
                }
                if changed(&frame) {
                    return Ok(false);
                }
                if Some(&reading) != last.as_ref() || now() - *sent_at > Self::SPECTATE_RESEND {
                    let mut spect = Map::new();
                    for (k, v) in reading.as_object().unwrap() {
                        if k != "timeout" && k != "tech_pause" {
                            spect.insert(k.clone(), v.clone());
                        }
                    }
                    let mut update = json!({"source": "observer", "spectating": spect});
                    for k in ["timeout", "tech_pause"] {
                        if let Some(v) = reading.get(k) {
                            obj(&mut update).insert(k.into(), v.clone());
                        }
                    }
                    let reply = (self.send)(update)?;
                    *last = Some(reading.clone());
                    *sent_at = now();
                    let who = reply.get("observed").filter(|v| crate::truthy(v)).map(scc_core::pyjson::py_str);
                    *self.spectate_status.lock() = match who {
                        Some(w) => format!("Spectating {w}"),
                        None if text.is_empty() && agent.is_none() => "Not spectating anyone (free cam)".into(),
                        None => format!(
                            "Read \"{}\": no player by that name or agent on the HUD",
                            if text.is_empty() { agent.clone().unwrap_or_default() } else { text.clone() }
                        ),
                    };
                }
                Ok(true)
            })();
            match res {
                Ok(false) => {
                    *geom = None; // (the window changed size, or went: a whole frame next, straight away)
                    return None;
                }
                Ok(true) => {}
                Err(e) => {
                    reason = Some(if e.downcast_ref::<std::io::Error>().is_some() {
                        format!("Couldn't send to the GFX PC: {e}")
                    } else {
                        format!("Scan failed: {e}")
                    })
                }
            }
            crate::times().add("spectate_loop", t_look.elapsed().as_secs_f64() * 1000.0);
            if let Some(r) = &reason {
                *self.spectate_status.lock() = r.clone();
            }
            if reason != *last_reason {
                if let Some(r) = &reason {
                    crate::log().warn(r.clone());
                }
                *last_reason = reason;
            }
            Some(*wait)
        }
    }

    /// `save_frame(folder)`: capture the screen as the reader sees it and
    /// save it with what was read from it. Returns the picture's path.
    pub fn save_frame(&self, folder: &Path) -> Result<PathBuf, String> {
        let c = capture_valorant(None, None)?;
        let image = c.image.clone();
        let agents = self.agents.lock().clone();
        let frame = Frame::from_captured(c);
        let update = read_frame(&frame, self.ocr(), &agents, Some(&self.bank)).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        let base = folder.join(chrono::Local::now().format("frame-%Y%m%d-%H%M%S").to_string());
        let png = base.with_extension("png");
        image.save_png(&png).map_err(|e| e.to_string())?;
        std::fs::write(base.with_extension("json"), scc_core::pyjson::dumps_indent(&update, 1)).map_err(|e| e.to_string())?;
        Ok(png)
    }

    /// `_keep_frame(image, why)`: a frame the reader couldn't make sense of,
    /// saved to frames/auto (one every 30 s and 20 a run at most).
    pub fn keep_frame(&self, image: &Image, why: &str) {
        let t = now();
        {
            let mut m = self.main.lock();
            if t - m.kept_at.get(why).copied().unwrap_or(0.0) < Self::KEEP_EVERY || m.kept >= Self::KEEP_MAX {
                return;
            }
            m.kept_at.insert(why.into(), t);
            m.kept += 1;
        }
        let folder = self.data_dir.join("frames").join("auto");
        if std::fs::create_dir_all(&folder).is_err() {
            return;
        }
        let name = format!("{}-{why}.png", chrono::Local::now().format("%Y%m%d-%H%M%S"));
        if image.save_png(&folder.join(&name)).is_ok() {
            crate::log().warn(format!("Problem frame saved ({why}): {name}"));
        }
    }

    /// `scan_names()`: every name off the open Tab scoreboard, read
    /// carefully, by seat: ({side: {slot: name}}, names not placed).
    pub fn scan_names(&self) -> Result<(BTreeMap<Side, BTreeMap<i64, String>>, Vec<String>), String> {
        let Some(ocr) = self.ocr() else {
            return Err(if self.reason.is_empty() { "Windows text recognition isn't available".into() } else { self.reason.clone() });
        };
        let c = capture_valorant(None, None)?;
        let frame = Frame::from_captured(c);
        if !scoreboard_open(&frame) {
            let where_ = capture::capture_window();
            return Err(format!(
                "Open the Tab scoreboard in VALORANT (it's up in the buy phase), then scan{}",
                if where_.is_empty() {
                    String::new()
                } else {
                    format!(". Reading {where_}: if that's not the game, pick it under Live Game > Game window")
                }
            ));
        }
        let agents = self.agents.lock().clone();
        let mut update = read_frame(&frame, None, &agents, None).map_err(|e| e.to_string())?;
        self.learn_agents(&mut update);
        let agents = self.agents.lock().clone();
        let mut top_agents = Agents::new();
        for p in update["players"].as_array().unwrap() {
            let seat = seat_of(p).unwrap();
            let a = agents.get(&seat).cloned().or_else(|| p.get("agent").and_then(Value::as_str).map(str::to_string));
            if let Some(a) = a {
                top_agents.insert(seat, a);
            }
        }
        let mut names: BTreeMap<Side, BTreeMap<i64, String>> = BTreeMap::new();
        names.insert(Side::Left, BTreeMap::new());
        names.insert(Side::Right, BTreeMap::new());
        let mut missed = vec![];
        let rows = frame.board().map(|b| b.rows).unwrap_or(5);
        for side in [Side::Left, Side::Right] {
            let (assign, _) = seat_rows(&frame, side, &top_agents, &agents);
            for r in 0..rows {
                let name = reader::read_name(&frame, side, r, ocr).map_err(|e| e.to_string())?;
                if let (Some(slot), false) = (assign.get(&r), name.is_empty()) {
                    names.get_mut(&side).unwrap().insert(*slot, name);
                } else if !name.is_empty() {
                    missed.push(name);
                }
            }
        }
        Ok((names, missed))
    }

    /// `_run_alive`: deaths and health, fast: only the top bar's health bars,
    /// about ten times a second.
    fn run_alive(&self) {
        let mut st = AliveLoop::default();
        while !self.alive.stop.is_set() {
            let t_look = Instant::now();
            let got = crate::times().time("alive.capture", || capture_valorant(Some(Self::ALIVE_TOP), None));
            if let Err(e) = self.alive_look(&mut st, got) {
                crate::log().log_once("alive-loop", format!("Health bar check failed: {e}"), "info", 60.0);
            }
            crate::times().add("alive_loop", t_look.elapsed().as_secs_f64() * 1000.0);
            self.alive.stop.wait(Self::ALIVE_EVERY);
        }
    }

    /// One look of the fast loop (the body of `_run_alive`'s loop) at a
    /// capture of the window's top `ALIVE_TOP` rows.
    pub fn alive_look(&self, st: &mut AliveLoop, got: Result<Captured, String>) -> anyhow::Result<()> {
        let frame = got.ok().map(Frame::from_captured);
        let mut players: Vec<Value> = vec![];
        if let Some(f) = &frame {
            for side in [Side::Left, Side::Right] {
                for slot in 1..=5 {
                    let (alive, health) = health_bar(f, side, slot);
                    players.push(json!({"team": side.as_str(), "slot": slot, "alive": alive, "health": health}));
                }
            }
        }
        let Some(frame) = frame else { return Ok(()) };
        let bars: Vec<bool> = players.iter().map(|p| p["alive"].as_bool().unwrap_or(false)).collect();
        if in_match(&frame, Some(&bars)) {
            let mut update = json!({"source": "screen", "players": []});
            if attacking_side(&frame).is_some() {
                let phase = self.banner.lock().seen(buy_phase(&frame));
                obj(&mut update).insert("match".into(), json!({"phase": phase}));
                self.count_deaths(&players, None);
            }
            self.add_kda(&mut players, &[]);
            let mut key: Vec<Value> =
                players.iter().map(|p| json!([p["alive"], p["health"], p.get("kills"), p.get("deaths")])).collect();
            key.push(update.get("match").cloned().unwrap_or(Value::Null));
            let key = Value::Array(key);
            obj(&mut update).insert("players".into(), Value::Array(players));
            // (the key order as Python's: source, players, match)
            if let Some(m) = obj(&mut update).shift_remove("match") {
                obj(&mut update).insert("match".into(), m);
            }
            if Some(&key) != st.last.as_ref() || now() - st.sent_at > 1.0 {
                (self.send)(update)?;
                st.last = Some(key);
                st.sent_at = now();
            }
            *self.fast_at.lock() = now();
        }
        Ok(())
    }

    /// `_count_deaths(players, now)`: a health bar gone for two reads running
    /// is a death; back for 0.7 s is alive again.
    pub fn count_deaths(&self, players: &[Value], now_: Option<f64>) {
        let t = now_.unwrap_or_else(crate::now);
        let kda = self.kda();
        let mut dead = self.dead_reads.lock();
        for p in players {
            let Some(seat) = seat_of(p) else { continue };
            let alive = crate::truthy(&p["alive"]);
            let (mut state, mut n, mut since) = dead.get(&seat).copied().unwrap_or((alive, 0, t));
            if alive == state {
                n += 1;
            } else {
                state = alive;
                n = 1;
                since = t;
            }
            if state && n >= Self::DEAD_READS && t - since >= Self::BACK_FOR && n > 0 {
                kda.alive(seat, true, Some(since));
                n = -1_000_000_000; // (counted: not again until it changes)
            } else if !state && n == Self::DEAD_READS {
                kda.alive(seat, false, Some(since));
            }
            dead.insert(seat, (state, n, since));
        }
    }

    /// `_add_kda(players, skip)`: each player's K/D/A so far this round.
    pub fn add_kda(&self, players: &mut [Value], skip: &[Seat]) {
        let kda = self.kda();
        for p in players {
            let Some(seat) = seat_of(p) else { continue };
            if skip.contains(&seat) {
                continue;
            }
            if let Some((k, d, a)) = kda.values(seat) {
                let m = obj(p);
                m.insert("kills".into(), json!(k));
                m.insert("deaths".into(), json!(d));
                m.insert("assists".into(), json!(a));
            }
        }
    }

    /// `_read_kill_feed(image, update, at)`: kills (and the killer's gun) off
    /// the kill feed, mid-round.
    pub fn read_kill_feed(&self, image: &Image, update: &mut Value, at: Option<f64>) {
        let m = &update["match"];
        let Some(attackers) = m.get("attackers").and_then(Value::as_str).and_then(Side::parse) else { return };
        if m.get("scoreboard_open").is_some_and(crate::truthy) || self.banner.lock().on {
            return;
        }
        let bars = self.kill_bars(&Frame::new(image.clone()), attackers);
        let kda = self.kda();
        let players = update["players"].as_array_mut().unwrap();
        for bar in bars {
            if let (Some(killer), Some(victim), false) = (bar.killer, bar.victim, bar.team_kill) {
                if kda.kill(Some(killer), victim, at) {
                    crate::log().info(format!(
                        "Kill: ('{}', {}) -> ('{}', {}) ({})",
                        killer.0.as_str(),
                        killer.1,
                        victim.0.as_str(),
                        victim.1,
                        bar.weapon.clone().unwrap_or_else(|| "?".into())
                    ));
                }
            }
            if let (Some(killer), Some(w)) = (bar.killer, &bar.weapon) {
                if game::is_weapon(w) {
                    if let Some(p) = players.iter_mut().find(|p| seat_of(p) == Some(killer)) {
                        obj(p).insert("weapon".into(), json!(w));
                    }
                }
            }
        }
    }

    /// `_kill_bars(frame, attackers)`: killfeed::read, remembering bars
    /// already read (a bar stays up a few seconds and moves down).
    fn kill_bars(&self, frame: &Frame, attackers: Side) -> Vec<Kill> {
        let t = now();
        let seats = self.agents.lock().clone();
        let sorted: Vec<(Seat, String)> = seats.iter().map(|(k, v)| (*k, v.clone())).collect();
        let mut m = self.main.lock();
        m.bar_cache.retain(|_, v| t - v.0 < 15.0);
        let mut out = vec![];
        for bar in killfeed::find_bars(frame) {
            let sig: BarKey = (killfeed::bar_signature(frame, &bar), bar.killer, bar.victim, attackers, sorted.clone());
            if !m.bar_cache.contains_key(&sig) {
                let k = killfeed::read_bar(frame, &bar, &seats, attackers);
                m.bar_cache.insert(sig.clone(), (t, k));
            }
            out.push(m.bar_cache[&sig].1.clone());
        }
        out
    }

    /// `_report_held(image)`: this frame's readings the rules held back:
    /// logged, kept with the recording, and the frame saved (a few).
    fn report_held(&self, image: &Image) {
        let held = std::mem::take(&mut self.main.lock().held_now);
        if held.is_empty() {
            return;
        }
        let what = held.iter().map(|h| h.1.as_str()).collect::<Vec<_>>().join("; ");
        crate::log().log_once(
            &format!("held-{}", held[0].0),
            format!("Held back a misread (the game's rules don't allow it): {what}"),
            "info",
            20.0,
        );
        if let Some(rec) = self.recorder.lock().clone() {
            rec.event("held", &json!({"held": held.iter().map(|h| json!({"kind": h.0, "what": h.1})).collect::<Vec<_>>()}));
        }
        let mut kinds: Vec<&str> = held.iter().map(|h| h.0.as_str()).collect();
        kinds.sort();
        kinds.dedup();
        self.keep_frame(image, &format!("held-{}", kinds.join("-")));
    }

    fn held(m: &mut MainState, kind: &str, what: String) {
        m.health.held_add(kind);
        m.held_now.push((kind.into(), what));
    }

    /// `_rounds_started()`: rounds started so far this map (the one on
    /// included), from the steady score; None before a score's been read.
    pub fn rounds_started(&self) -> Option<i64> {
        Self::rounds_started_of(&self.main.lock())
    }

    fn rounds_started_of(m: &MainState) -> Option<i64> {
        m.score.map(|s| s.0 + s.1 + 1)
    }

    /// The score kept (the steady one).
    pub fn steady_score_value(&self) -> Option<(i64, i64)> {
        self.main.lock().score
    }

    /// `_steady_score(update)`: a new score only counts once read the same
    /// twice in a row (a round on), five times (anything else).
    pub fn steady_score(&self, update: &mut Value) {
        let mut m = self.main.lock();
        Self::steady_score_in(&mut m, update);
    }

    fn steady_score_in(st: &mut MainState, update: &mut Value) {
        let m = obj(&mut update["match"]);
        let Some(score) = m.get("score").filter(|s| crate::truthy(s)) else { return };
        let key = (score["left"].as_i64().unwrap_or(0), score["right"].as_i64().unwrap_or(0));
        let have = st.score;
        let t = now();
        if t - st.score_read_at.unwrap_or(t) > 60.0 {
            st.select_seen = true;
        }
        let between_maps = st.select_seen;
        st.score_read_at = Some(t);
        if Some(key) == have {
            st.score_pending = None;
            st.score_seen = 0;
            st.select_seen = false;
            return;
        }
        let step = match have {
            None => true,
            Some(h) => {
                Some(key) == st.score_before
                    || (key.0 + key.1 <= 2 && between_maps && (h.0.max(h.1) >= 12 || h.0 + h.1 <= 3))
                    || {
                        let mut d = [key.0 - h.0, key.1 - h.1];
                        d.sort();
                        d == [0, 1]
                    }
            }
        };
        st.score_seen = if Some(key) == st.score_pending { st.score_seen + 1 } else { 1 };
        st.score_pending = Some(key);
        if st.score_seen >= if step { 2 } else { 5 } {
            st.score_before = have;
            st.score = Some(key);
            st.score_pending = None;
            st.score_seen = 0;
            st.select_seen = false;
            return;
        }
        if st.score_seen == 1 && !step {
            if let Some(h) = have {
                Self::held(st, "score", format!("score {}-{} after {}-{}", key.0, key.1, h.0, h.1));
            }
        }
        let m = obj(&mut update["match"]);
        m.shift_remove("score");
        m.shift_remove("round");
    }

    /// `_steady_names(update)`: each seat's name, kept for the map (NameKeeper).
    pub fn steady_names(&self, update: &mut Value) {
        let mut m = self.main.lock();
        Self::steady_names_in(&mut m, update);
    }

    fn steady_names_in(st: &mut MainState, update: &mut Value) {
        let mut held = vec![];
        for p in update["players"].as_array_mut().unwrap() {
            let Some(seat) = seat_of(p) else { continue };
            let text = obj(p).shift_remove("name").filter(crate::truthy).map(|t| scc_core::pyjson::py_str(&t));
            let shown = match &text {
                Some(t) => st.names.offer(seat, t),
                None => st.names.name(seat),
            };
            if let Some(s) = &shown {
                obj(p).insert("name".into(), json!(s));
            }
            if let (Some(t), Some(s)) = (&text, &shown) {
                if st.names.locked(seat) && name_key(t) != name_key(s) && !close_names(t, s) && !NameKeeper::tagged(t, s) {
                    held.push(format!("{} {}: \"{t}\" for {s}", seat.0.as_str(), seat.1));
                }
            }
        }
        for h in held {
            Self::held(st, "name", h);
        }
    }

    /// `_read_summary(image)`: the end-of-match SUMMARY screen, read at two
    /// ink levels, sent once read the same twice running.
    pub fn read_summary_screen(&self, image: &Image) {
        let Some(ocr) = self.ocr() else { return };
        {
            let mut m = self.main.lock();
            if now() - m.summary_at < Self::SUMMARY_EVERY {
                return;
            }
            m.summary_at = now();
        }
        let frame = Frame::new(image.clone());
        if !summary_open(&frame) {
            return;
        }
        let (Ok(a), Ok(b)) = (read_summary(&frame, ocr, 150), read_summary(&frame, ocr, 115)) else { return };
        let mut rows = vec![];
        for (x, y) in a.iter().zip(&b) {
            let mut row = Map::new();
            let name = if crate::truthy(&x["name"]) { x["name"].clone() } else { y["name"].clone() };
            row.insert("name".into(), name);
            row.insert("team".into(), x["team"].clone());
            for k in ["kills", "deaths", "assists", "first_bloods"] {
                row.insert(k.into(), if x[k] == y[k] { x[k].clone() } else { Value::Null });
            }
            rows.push(Value::Object(row));
        }
        let mut m = self.main.lock();
        m.detail = "End-of-match summary on screen: reading the final K/D/A.".into();
        if m.summary_seen.as_ref() != Some(&rows) {
            m.summary_seen = Some(rows);
            return;
        }
        if m.summary_sent.as_ref() != Some(&rows) {
            m.summary_sent = Some(rows.clone());
            drop(m);
            let n = |v: &Value| scc_core::pyjson::py_str(v);
            crate::log().info(format!(
                "End-of-match summary read: {}",
                rows.iter()
                    .map(|r| format!("{} {}/{}/{}", scc_core::pyjson::py_str(&r["name"]), n(&r["kills"]), n(&r["deaths"]), n(&r["assists"])))
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
            let _ = (self.send)(json!({"source": "screen", "summary": rows}));
        }
    }

    /// `_steady_ults(update)`: a seat's ult points only change once read the
    /// same twice running (READY counts as full).
    pub fn steady_ults(&self, update: &mut Value) {
        let mut m = self.main.lock();
        Self::steady_ults_in(&mut m, update);
    }

    fn steady_ults_in(st: &mut MainState, update: &mut Value) {
        for p in update["players"].as_array_mut().unwrap() {
            let Some(seat) = seat_of(p) else { continue };
            let got = if p.get("ult_ready").is_some_and(crate::truthy) && p.get("ult_points").is_none() {
                Ult::Ready
            } else if is_some(p.get("ult_points")) && is_some(p.get("ult_max")) {
                Ult::Points(p["ult_points"].as_i64().unwrap_or(0), p["ult_max"].as_i64().unwrap_or(0))
            } else {
                continue;
            };
            if !st.ults.contains_key(&seat) || st.ults.get(&seat) == Some(&got) || st.ults_pending.get(&seat) == Some(&got) {
                st.ults.insert(seat, got);
                st.ults_pending.remove(&seat);
                continue;
            }
            st.ults_pending.insert(seat, got);
            let o = obj(p);
            o.shift_remove("ult_points");
            o.shift_remove("ult_max");
            o.shift_remove("ult_ready");
        }
    }

    /// `_steady_rounds(update)`: the round history only gets longer through a map.
    pub fn steady_rounds(&self, update: &mut Value) {
        let mut m = self.main.lock();
        Self::steady_rounds_in(&mut m, update);
    }

    fn steady_rounds_in(st: &mut MainState, update: &mut Value) {
        let Some(rounds) = update["match"].get("rounds").filter(|r| !r.is_null()).and_then(Value::as_array).cloned() else { return };
        let played = Self::rounds_started_of(st).map(|p| p - 1);
        let mut kept = st.rounds.clone();
        if let Some(p) = played {
            if kept.len() as i64 > p {
                kept.truncate(p.max(0) as usize); // (a new map, or a misread round)
            }
        }
        let pair = |r: &Value| (r.get("winner").cloned().unwrap_or(Value::Null), r.get("win_type").cloned().unwrap_or(Value::Null));
        let mut key: Vec<(Value, Value)> = rounds.iter().map(pair).collect();
        let mine: Vec<(Value, Value)> = kept.iter().map(pair).collect();
        let mut rounds = rounds;
        if let Some(p) = played {
            if key.len() as i64 > p {
                let p = p.max(0) as usize;
                key.truncate(p);
                rounds.truncate(p);
            }
        }
        let grows = key.len() >= mine.len() && key[..mine.len()] == mine[..];
        let m = obj(&mut update["match"]);
        if !grows {
            st.rounds_seen = if st.rounds_pending.as_ref() == Some(&key) { st.rounds_seen + 1 } else { 1 };
            st.rounds_pending = Some(key.clone());
            if st.rounds_seen < 3 {
                if !kept.is_empty() {
                    m.insert("rounds".into(), Value::Array(kept.clone()));
                } else {
                    m.shift_remove("rounds");
                }
                if st.rounds_seen == 1 {
                    let what = format!("round history of {} after {}", key.len(), mine.len());
                    st.rounds = kept;
                    Self::held(st, "rounds", what);
                } else {
                    st.rounds = kept;
                }
                return;
            }
        }
        st.rounds = rounds.clone();
        st.rounds_pending = None;
        st.rounds_seen = 0;
        m.insert("rounds".into(), Value::Array(rounds));
    }

    /// `_learn_agents(update)`: an agent counts once seen three times in the
    /// same seat on the top bar. Takes "seen_agents" out of the update.
    pub fn learn_agents(&self, update: &mut Value) {
        let seen = obj(update).shift_remove("seen_agents").unwrap_or(Value::Null);
        let mut agents = self.agents.lock();
        let mut votes = self.agent_votes.lock();
        for s in seen.as_array().into_iter().flatten() {
            let (Some(side), Some(slot), Some(agent)) = (s[0].as_str().and_then(Side::parse), s[1].as_i64(), s[2].as_str()) else { continue };
            let key = (side, slot);
            if agents.get(&key).map(String::as_str) == Some(agent) {
                votes.remove(&key);
                continue;
            }
            let v = votes.entry(key).or_default();
            let n = match v.iter_mut().find(|e| e.0 == agent) {
                Some(e) => {
                    e.1 += 1;
                    e.1
                }
                None => {
                    v.push((agent.into(), 1));
                    1
                }
            };
            if n >= 3 {
                agents.insert(key, agent.into());
                votes.insert(key, vec![]);
            }
        }
    }

    /// `_record(image, selecting)`: the frame to the match recorder.
    fn record(&self, image: Option<&Image>, selecting: bool) {
        let Some(rec) = self.recorder.lock().clone() else { return };
        let Some(image) = image else { return };
        if selecting {
            rec.seen("select", "");
        } else if in_match(&Frame::new(image.clone()), None) {
            rec.seen("match", "");
        }
        rec.frame(image);
    }

    /// `_shadow(update)`: the raw reading to the new reader (tracker), and
    /// both kept with the match recording. Nothing here changes the HUD.
    fn shadow(&self, update: &Value) {
        let mut tr = self.tracker.lock();
        tr.observe(update, None);
        if let Some(rec) = self.recorder.lock().clone() {
            rec.event("obs", update);
            rec.event("shadow", &tr.view());
        }
    }

    /// `_shadow_check(update)`: logs when the new reader's score and today's
    /// disagree for a while.
    fn shadow_check(&self, update: &Value) {
        let Some(s) = update.get("match").and_then(|m| m.get("score")).filter(|s| crate::truthy(s)) else { return };
        let Some(mine) = self.tracker.lock().score.score else { return };
        let ours = (s["left"].as_i64().unwrap_or(0), s["right"].as_i64().unwrap_or(0));
        let mut m = self.main.lock();
        if ours != mine {
            if m.shadow_differs == 0.0 {
                m.shadow_differs = now();
            } else if now() - m.shadow_differs > 5.0 {
                crate::log().log_once(
                    "shadow-score",
                    format!("New reader (shadow) has the score {}-{}, the HUD has {}-{}", mine.0, mine.1, ours.0, ours.1),
                    "info",
                    30.0,
                );
            }
        } else {
            m.shadow_differs = 0.0;
        }
    }

    /// `_describe(frame, update)`: one plain line on what the reader sees now.
    pub fn describe(&self, frame: &Frame, update: &Value) -> String {
        let null = Value::Null;
        let m = update.get("match").unwrap_or(&null);
        let mut bits = vec![format!(
            "Top bar found{}",
            if frame.top != 0 { format!(" (the game's picture is inside black bars, {} px)", frame.top) } else { String::new() }
        )];
        let s = m.get("score").filter(|v| crate::truthy(v));
        let shape = m.get("score_shape").filter(|v| crate::truthy(v));
        let n = |v: &Value| scc_core::pyjson::py_str(v);
        if let Some(s) = s {
            bits.push(format!(
                "score {}-{}{}",
                n(&s["left"]),
                n(&s["right"]),
                match shape {
                    None => String::new(),
                    Some(sh) if sh == s => " (digit shapes agree)".into(),
                    Some(sh) => format!(" (digit shapes say {}-{})", n(&sh["left"]), n(&sh["right"])),
                }
            ));
        } else if let Some(sh) = shape {
            bits.push(format!("score {}-{} by digit shapes only", n(&sh["left"]), n(&sh["right"])));
        } else {
            bits.push("score not read".into());
        }
        if m.get("scoreboard_open").is_some_and(crate::truthy) {
            let players = update.get("players").and_then(Value::as_array).cloned().unwrap_or_default();
            let rows = players.iter().filter(|p| is_some(p.get("kills")) || p.get("kda_shape").is_some_and(crate::truthy)).count();
            bits.push(format!("Tab scoreboard open ({rows} of {} rows' K/D/A read)", players.len()));
        } else {
            bits.push("Tab scoreboard closed".into());
        }
        if let Some(to) = m.get("timeout").filter(|v| crate::truthy(v)) {
            let caller = to.get("caller").filter(|v| crate::truthy(v)).map(n).unwrap_or_else(|| "side not read".into());
            let secs = to.get("seconds").filter(|v| !v.is_null()).map(|v| format!(", {} s left", n(v))).unwrap_or_default();
            bits.push(format!("TIMEOUT {} banner ({caller}{secs})", n(&to["state"]).to_uppercase()));
        }
        let known: Vec<String> =
            [("score", "score"), ("kda", "K/D/A")].iter().map(|(kind, name)| format!("{name} {}/10", self.bank.known(kind).len())).collect();
        bits.push(format!("digits learned: {}", known.join(", ")));
        bits.join("; ") + "."
    }

    /// The new game: last game's K/D/A, agents, names, rounds and ults done with.
    fn new_select(&self) {
        let mut m = self.main.lock();
        m.select_seen = true; // (the score may go back to 0-0 now)
        m.health.new_map();
        drop(m);
        self.tracker.lock().agent_select();
        {
            let mut kda = self.kda.lock();
            if kda.has_base() {
                *kda = Arc::new(LiveKda::new());
            }
        }
        *self.agents.lock() = Agents::new();
        self.agent_votes.lock().clear();
        let mut m = self.main.lock();
        m.names = NameKeeper::new();
        m.rounds.clear();
        m.ults.clear();
        m.ults_pending.clear();
    }

    /// `_run`: the full read, twice a second.
    fn run(&self) {
        let mut last_reason: Option<String> = None;
        while !self.reading.stop.is_set() {
            let t_look = Instant::now();
            let reason = match self.look() {
                Ok(reason) => reason,
                Err(e) => Some(format!("Screen read failed: {e}")),
            };
            crate::times().add("main_loop", t_look.elapsed().as_secs_f64() * 1000.0);
            *self.status.lock() = reason.clone().unwrap_or_else(|| "reading".into());
            if reason != last_reason {
                match &reason {
                    Some(r) => crate::log().warn(r.clone()),
                    None => crate::log().info("Reading the spectator screen"),
                }
                last_reason = reason;
            }
            self.reading.stop.wait(0.5);
        }
    }

    /// One look of the full read (the body of `_run`'s loop): Ok(Some(why))
    /// when nothing could be captured (the reader's status then).
    pub fn look(&self) -> anyhow::Result<Option<String>> {
        let shot_at = now();
        let got = crate::times().time("capture", || capture_valorant(None, None));
        let (image, reason, captured) = match got {
            Ok(c) => (Some(c.image.clone()), None, Some(c)),
            Err(r) => (None, Some(r), None),
        };
        self.look_at(image, reason.clone(), captured, shot_at)?;
        Ok(reason)
    }

    /// The full read of a captured frame (or of a failed capture's reason).
    pub fn look_at(&self, image: Option<Image>, reason: Option<String>, captured: Option<Captured>, shot_at: f64) -> anyhow::Result<()> {
        // (one Frame of the capture for every look at it this time: its
        // layout's found once)
        let whole: Option<Frame> = image.as_ref().map(|img| match &captured {
            Some(c) => Frame::from_captured(c.clone()),
            None => Frame::new(img.clone()),
        });
        let selecting = if image.is_some() && self.spectating() && now() - self.select.checked_at() < 0.4 {
            // (the spectate loop read agent select off a frame just now)
            self.select.active()
        } else {
            match &whole {
                Some(f) => crate::times().time("select.check", || self.select.check(f, self.ocr()))?,
                None => false,
            }
        };
        self.record(image.as_ref(), selecting);
        {
            let mut m = self.main.lock();
            if image.is_none() {
                let black = reason.as_deref().unwrap_or("").to_lowercase().contains("black");
                m.health.frame(if black { "black" } else { "none" }, None);
            } else if selecting {
                m.health.frame("select", None);
            }
        }
        if selecting {
            self.new_select();
            let img = image.as_ref().unwrap();
            if self.select.empty_for() > 20.0 {
                self.keep_frame(img, "agent-select-unread");
            } else if self.select.unread_for() > 8.0 {
                self.keep_frame(img, "agent-select-cards-unread");
            }
        } else if let Some(img) = &image {
            if attacking_side(whole.as_ref().unwrap()).is_none() {
                // Neither agent select nor the match's top bar.
                self.keep_frame(img, "unknown");
            }
        }
        let Some(img) = image.clone() else {
            self.main.lock().detail = String::new();
            return Ok(());
        };
        if self.select.active() {
            self.main.lock().detail = "Agent select on screen.".into();
            return Ok(());
        }
        let frame = whole.unwrap();
        if !in_match(&frame, None) {
            {
                let mut m = self.main.lock();
                m.health.frame("other", None);
                m.detail = "No match on screen (a menu, loading, or the match is over): waiting for the top bar.".into();
            }
            self.read_summary_screen(&img);
            return Ok(());
        }
        {
            let mut m = self.main.lock();
            m.health.frame("match", None);
            m.held_now.clear();
        }
        let agents = self.agents.lock().clone();
        let mut update = crate::times().time("read_frame", || read_frame(&frame, self.ocr(), &agents, Some(&self.bank)))?;
        if update["match"].get("timeout").is_some() {
            // (the top bar's on screen: its clock too)
            let timeout = crate::truthy(&update["match"]["timeout"]);
            let paused = self.clock.lock().see(clock_face(&frame), Some(shot_at), timeout, buy_phase(&frame));
            obj(&mut update["match"]).insert("tech_pause".into(), json!(paused));
        }
        {
            let save = {
                let mut m = self.main.lock();
                if now() - m.bank_saved > 60.0 {
                    m.bank_saved = now();
                    true
                } else {
                    false
                }
            };
            if save {
                self.bank.save();
            }
        }
        let detail = self.describe(&frame, &update);
        self.main.lock().detail = detail;
        self.shadow(&update);
        drop_shadow_fields(&mut update);
        let fresh: HashMap<Seat, String> = update["seen_agents"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| Some(((Side::parse(s[0].as_str()?)?, s[1].as_i64()?), s[2].as_str()?.to_string())))
            .collect();
        self.learn_agents(&mut update);
        self.steady_score(&mut update);
        self.shadow_check(&update);
        self.steady_names(&mut update);
        self.steady_ults(&mut update);
        self.steady_rounds(&mut update);
        if update["match"].get("scoreboard_open").is_some_and(crate::truthy) {
            let kda = self.kda();
            let rounds = self.rounds_started();
            let mut held = vec![];
            for p in update["players"].as_array().unwrap() {
                let vals: Vec<Option<i64>> = ["kills", "deaths", "assists"].iter().map(|k| p.get(*k).and_then(Value::as_i64)).collect();
                if let [Some(k), Some(d), Some(a)] = vals[..] {
                    let seat = seat_of(p).unwrap();
                    if !kda.board(seat, k, d, a, Some(shot_at), rounds) {
                        if let Some((s, _, why)) = kda.last_rejected() {
                            held.push(format!("{} {}: {why}", s.0.as_str(), s.1));
                        }
                    }
                }
            }
            let mut m = self.main.lock();
            for h in held {
                Self::held(&mut m, "kda", h);
            }
        } else {
            crate::times().time("kill_feed", || self.read_kill_feed(&img, &mut update, Some(shot_at)));
        }
        // Every seat's K/D/A from the tally, the board's too.
        for p in update["players"].as_array_mut().unwrap() {
            let o = obj(p);
            for k in ["kills", "deaths", "assists"] {
                o.shift_remove(k);
            }
        }
        self.add_kda(update["players"].as_array_mut().unwrap(), &[]);
        if now() - *self.fast_at.lock() < 2.0 {
            // The fast loop has newer alive/health and phase than this frame.
            obj(&mut update["match"]).shift_remove("phase");
            for p in update["players"].as_array_mut().unwrap() {
                let o = obj(p);
                o.shift_remove("alive");
                o.shift_remove("health");
            }
        }
        {
            let agents = self.agents.lock();
            for p in update["players"].as_array_mut().unwrap() {
                let seat = seat_of(p).unwrap();
                if let Some(a) = agents.get(&seat) {
                    if fresh.get(&seat).unwrap_or(a) == a {
                        obj(p).insert("agent".into(), json!(a));
                    }
                }
            }
        }
        *self.last.lock() = Some(update.clone());
        let read_at = now();
        *self.read_at.lock() = read_at;
        self.main.lock().health.read(read_at - shot_at, None);
        self.report_held(&img);
        (self.send)(update)?;
        Ok(())
    }
}

#[cfg(test)]
mod loop_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn until(what: &str, f: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !f() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Off and straight on again, while the last look is still going: it
    /// used to stay "on" with nothing reading.
    #[test]
    fn off_and_on_again_keeps_reading() {
        let l = Arc::new(Loop::default());
        let looks = Arc::new(AtomicUsize::new(0));
        let on = || {
            let (l2, n) = (l.clone(), looks.clone());
            l.on("t-loop", move || {
                while !l2.stop.is_set() {
                    std::thread::sleep(Duration::from_millis(30)); // (a look takes a while)
                    n.fetch_add(1, Ordering::SeqCst);
                }
            });
        };
        on();
        until("it starts", || looks.load(Ordering::SeqCst) > 0);
        for pause in [0, 5, 29, 31, 60] {
            l.stop.set();
            std::thread::sleep(Duration::from_millis(pause));
            on();
            let n = looks.load(Ordering::SeqCst);
            until("it carries on", || looks.load(Ordering::SeqCst) > n + 2);
        }
        l.stop.set();
        until("it stops", || !*l.running.lock());
    }

    #[test]
    fn a_crash_doesnt_end_the_reading() {
        let l = Arc::new(Loop::default());
        let runs = Arc::new(AtomicUsize::new(0));
        let n = runs.clone();
        l.on("t-crash", move || {
            if n.fetch_add(1, Ordering::SeqCst) == 0 {
                panic!("bad picture");
            }
        });
        until("it starts again", || runs.load(Ordering::SeqCst) > 1);
        l.stop.set();
    }
}
