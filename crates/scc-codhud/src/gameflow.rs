//! Port of apps/codhud/codhud/gameflow.py: Game Flow, the score over time
//! in Hardpoint and Hijack, for the GFX Engine's "Game flow" graphic (the
//! score line, points per hill / per half).
//!
//! * Both teams' scores are read off the score box at the top (twice a
//!   second). A score only goes up; a misread is dropped.
//! * The map's clock starts when the "STARTING IN" countdown banner goes
//!   away (watched ten times a second once it's seen), or, joining a game
//!   already going, when the scores start climbing.
//! * Hardpoint: a hill every 60 seconds of that clock (P1..P5 or P6 by map);
//!   the game is over at 250.
//! * Hijack: two 4:00 halves, first to 150, then to 300. A score is a 15 or
//!   30 and then up to 30 points at one a second while the game timer stands
//!   still: the clock is held for that long.
//! * The mode is told from the scores (Auto): jumps of 15 or 30 are Hijack,
//!   a point at a time is Hardpoint.
//!
//! Everything about a game is in plain numbers ([`Tracker`]), tested off
//! simulated games (`simulate_hardpoint`, `simulate_hijack`, with Python's
//! own random numbers: [`PyRandom`]).

use crate::detect::crop;
use crate::names::{ink3, OcrRef};
use crate::py::PyErr;
use parking_lot::Mutex;
use scc_core::log::Log;
use scc_core::util::now;
use scc_valreader::np::round_nd;
use scc_valreader::ocr::{Ocr, Word};
use scc_valreader::pil::{Filter, Image, Mode};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where things are on a 1920x1080 picture (the CDL caster HUD): [x, y, w, h].
pub fn region(name: &str) -> [i64; 4] {
    match name {
        "left" => [806, 84, 92, 45],
        "right" => [1027, 84, 92, 45],
        _ => [879, 252, 159, 36],
    }
}

pub const HILL_SECONDS: f64 = 60.0;
pub const HP_TARGET: i64 = 250;
pub const HALF_SECONDS: f64 = 240.0;
pub const READ_MAX: i64 = 350;
/// a rise this big at once is the first part (15 or 30) of a Hijack score
pub const DRIVE_JUMP_MIN: i64 = 14;
/// then up to 30 more points, one a second, the game timer stopped
pub const DRIVE_MAX_BONUS: i64 = 30;
/// seconds with no new point: the score is done, the timer runs again
pub const DRIVE_IDLE: f64 = 2.5;
/// the leader stuck on target-1 and its number gone: it reached the target
pub const GONE_FRAMES: u32 = 2;
/// Hills per Hardpoint map (P1..Pn).
pub const MAPS: [(&str, i64); 6] = [("Lotus", 6), ("Lithium", 6), ("Munition", 6), ("Reactor U92", 5), ("Rooftops", 6), ("Sentry", 5)];
pub const DEFAULT_HILLS: i64 = 5;
pub const MODES: [&str; 4] = ["auto", "hardpoint", "hijack", "off"];

fn hj_target(half: i64) -> i64 {
    if half == 1 {
        150
    } else {
        300
    }
}

fn hills_of(map: &str) -> i64 {
    MAPS.iter().find(|(m, _)| *m == map).map(|x| x.1).unwrap_or(DEFAULT_HILLS)
}

// --- the numbers -------------------------------------------------------------------

/// `ScoreFilter`: noisy reads -> a score that only goes up: a rise at the
/// normal pace is taken at once, a bigger one (a Hijack score) only when
/// read the same twice, anything lower or wild is dropped.
#[derive(Clone, Debug)]
pub struct ScoreFilter {
    pub confirm: u32,
    pub last: [i64; 2],
    pub pending: [Option<i64>; 2],
    pub count: [u32; 2],
    pub changed_at: [f64; 2],
}

impl Default for ScoreFilter {
    fn default() -> Self {
        ScoreFilter::new(2)
    }
}

impl ScoreFilter {
    pub fn new(confirm: u32) -> ScoreFilter {
        let mut f = ScoreFilter { confirm, last: [0, 0], pending: [None, None], count: [0, 0], changed_at: [0.0, 0.0] };
        f.reset(0.0, (0, 0));
        f
    }

    pub fn reset(&mut self, t: f64, start: (i64, i64)) {
        self.last = [start.0, start.1];
        self.pending = [None, None];
        self.count = [0, 0];
        self.changed_at = [t, t];
    }

    pub fn update(&mut self, t: f64, reads: (Option<i64>, Option<i64>)) -> (i64, i64) {
        for (i, r) in [reads.0, reads.1].into_iter().enumerate() {
            let Some(r) = r.filter(|&r| r != self.last[i]) else {
                self.pending[i] = None;
                self.count[i] = 0;
                continue;
            };
            let dt = (t - self.changed_at[i]).max(0.0);
            let delta = r - self.last[i];
            if 0 < delta && (delta as f64) <= 2.0 * dt + 3.0 {
                self.last[i] = r;
                self.changed_at[i] = t;
                self.pending[i] = None;
                self.count[i] = 0;
            } else if 0 < delta && (delta as f64) <= 30.0 + 3.0 * dt {
                if self.pending[i] == Some(r) {
                    self.count[i] += 1;
                } else {
                    self.pending[i] = Some(r);
                    self.count[i] = 1;
                }
                if self.count[i] >= self.confirm {
                    self.last[i] = r;
                    self.changed_at[i] = t;
                    self.pending[i] = None;
                    self.count[i] = 0;
                }
            } else {
                self.pending[i] = None;
                self.count[i] = 0;
            }
        }
        (self.last[0], self.last[1])
    }
}

/// A game's reads: times (the map's clock), both scores, which half.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Data {
    pub times: Vec<f64>,
    pub left: Vec<i64>,
    pub right: Vec<i64>,
    pub half: Vec<i64>,
}

impl Data {
    fn clear(&mut self) {
        *self = Data::default();
    }
    fn truncate(&mut self, n: usize) {
        self.times.truncate(n);
        self.left.truncate(n);
        self.right.truncate(n);
        self.half.truncate(n);
    }
}

#[derive(Clone, Debug)]
struct Drive {
    team: usize,
    t0: f64,
    wall0: f64,
    last_inc: f64,
    start: i64,
}

/// `Tracker`: one map's game flow from (time, left read, right read, banner
/// on screen) steps. state: waiting -> countdown -> running (-> halftime ->
/// countdown -> running in Hijack) -> final.
#[derive(Clone, Debug)]
pub struct Tracker {
    pub want: String,
    pub hills: i64,
    pub map_name: String,
    pub map_no: i64,
    pub f: ScoreFilter,
    pub mode: Option<&'static str>,
    pub state: &'static str,
    pub half: i64,
    pub pending_half: i64,
    pub t0: f64,
    pub paused: f64,
    drive: Option<Drive>,
    pub data: Data,
    prev_cur: (i64, i64),
    prev_pair: Option<(i64, i64)>,
    climbing: u32,
    reset_run: u32,
    banner_seen: u32,
    banner_gone: u32,
    last_present: Option<f64>,
    first_absent: Option<f64>,
    gone_n: u32,
    gone_t0: f64,
    gone_idx: usize,
    allow_climb: bool,
    pub started_at: Option<f64>,
    /// the last game's summary once it's over (kept until the next one starts)
    pub finished: Option<Map<String, Value>>,
}

fn mode_of(m: &str) -> Option<&'static str> {
    match m {
        "hardpoint" => Some("hardpoint"),
        "hijack" => Some("hijack"),
        _ => None,
    }
}

impl Tracker {
    pub fn new(mode: &str, hills: Option<i64>, map_name: &str, map_no: i64) -> Tracker {
        let want = if MODES.contains(&mode) { mode } else { "auto" };
        let mut t = Tracker {
            want: want.into(),
            hills: hills.filter(|&h| h != 0).unwrap_or(DEFAULT_HILLS),
            map_name: map_name.into(),
            map_no,
            f: ScoreFilter::default(),
            mode: None,
            state: "waiting",
            half: 1,
            pending_half: 1,
            t0: 0.0,
            paused: 0.0,
            drive: None,
            data: Data::default(),
            prev_cur: (0, 0),
            prev_pair: None,
            climbing: 0,
            reset_run: 0,
            banner_seen: 0,
            banner_gone: 0,
            last_present: None,
            first_absent: None,
            gone_n: 0,
            gone_t0: 0.0,
            gone_idx: 0,
            allow_climb: true,
            started_at: None,
            finished: None,
        };
        t.new_game();
        t.finished = None;
        t
    }

    /// `new_game()`: the game in progress starts over.
    pub fn new_game(&mut self) {
        self.mode = mode_of(&self.want);
        self.state = "waiting";
        self.half = 1;
        self.pending_half = 1;
        self.t0 = 0.0;
        self.paused = 0.0;
        self.drive = None;
        self.data.clear();
        self.f.reset(0.0, (0, 0));
        self.prev_cur = (0, 0);
        self.prev_pair = None;
        self.climbing = 0;
        self.reset_run = 0;
        self.banner_seen = 0;
        self.banner_gone = 0;
        self.last_present = None;
        self.first_absent = None;
        self.gone_n = 0;
        self.gone_t0 = 0.0;
        self.gone_idx = 0;
        self.allow_climb = true;
        self.started_at = None;
    }

    /// `clock(now)`: the map's clock (seconds) at wall time now.
    pub fn clock(&self, at: f64) -> f64 {
        if let Some(d) = &self.drive {
            return d.t0;
        }
        (at - self.t0 - self.paused).max(0.0)
    }

    /// `_begin(when, which, seed)`.
    pub fn begin(&mut self, when: f64, which: i64, seed: Option<(i64, i64)>) {
        self.state = "running";
        self.half = which;
        self.paused = 0.0;
        self.drive = None;
        self.reset_run = 0;
        if which == 1 {
            self.t0 = when;
            self.f.reset(0.0, seed.unwrap_or((0, 0)));
            self.data = Data { times: vec![0.0], left: vec![self.f.last[0]], right: vec![self.f.last[1]], half: vec![1] };
            self.started_at = Some(now());
            self.finished = None;
        } else {
            self.t0 = when - HALF_SECONDS; // the second half's clock carries on from 240
            self.f.pending = [None, None];
            self.f.count = [0, 0];
            self.f.changed_at = [HALF_SECONDS; 2];
            let cur = (self.f.last[0], self.f.last[1]);
            self.add(HALF_SECONDS, cur);
        }
        self.prev_cur = (self.f.last[0], self.f.last[1]);
    }

    fn add(&mut self, t: f64, cur: (i64, i64)) {
        self.data.times.push(round_nd(t, 3));
        self.data.left.push(cur.0);
        self.data.right.push(cur.1);
        self.data.half.push(self.half);
    }

    fn target(&self) -> i64 {
        match self.mode {
            Some("hijack") => hj_target(self.half),
            _ => HP_TARGET,
        }
    }

    /// `_decide_mode()`: Auto: Hijack when a score went up by 15 or more at
    /// once, Hardpoint when one has gone up a point at a time for a while.
    fn decide_mode(&mut self, log: Option<&Log>) {
        if self.mode.is_some() || self.want != "auto" {
            return;
        }
        let (l, r) = (&self.data.left, &self.data.right);
        for s in [l, r] {
            if s.windows(2).any(|w| w[1] - w[0] >= DRIVE_JUMP_MIN) {
                self.mode = Some("hijack");
                if let Some(log) = log {
                    log.info("Game flow: scores of 15/30: Hijack");
                }
                return;
            }
        }
        // (a point a second: 8 in the last 30 s; Search & Destroy's rounds are minutes apart)
        let t = &self.data.times;
        let last = *t.last().unwrap();
        let recent: Vec<usize> = (1..t.len()).filter(|&i| t[i] >= last - 30.0).collect();
        let steps = [l, r].iter().map(|s| recent.iter().filter(|&&i| 0 < s[i] - s[i - 1] && s[i] - s[i - 1] <= 3).count()).sum::<usize>();
        if steps >= 8 {
            self.mode = Some("hardpoint");
            if let Some(log) = log {
                log.info("Game flow: scores a point at a time: Hardpoint");
            }
        }
    }

    /// `step(now, left, right, banner)` without a log.
    pub fn step(&mut self, at: f64, left: Option<i64>, right: Option<i64>, banner: Option<bool>) -> bool {
        self.step_log(at, left, right, banner, None)
    }

    /// `step(now, left, right, banner)`: one look at the game: the scores
    /// read (None when unreadable) and whether the STARTING IN banner is on
    /// screen (None: not looked). True when the summary changed.
    pub fn step_log(&mut self, at: f64, left: Option<i64>, right: Option<i64>, banner: Option<bool>, log: Option<&Log>) -> bool {
        if self.want == "off" {
            return false;
        }
        let info = |m: String| {
            if let Some(l) = log {
                l.info(m);
            }
        };
        if ["waiting", "halftime", "final"].contains(&self.state) {
            if banner == Some(true) {
                self.banner_seen += 1;
                if self.banner_seen >= 2 {
                    if self.state == "final" || (self.state == "waiting" && self.pending_half == 1) {
                        self.pending_half = 1;
                    }
                    self.state = "countdown";
                    self.banner_gone = 0;
                    self.first_absent = None;
                    self.last_present = Some(at);
                    return true;
                }
            } else if banner == Some(false) {
                self.banner_seen = 0;
            }
            // Joined a game already going: the scores climbing (3 rises, none down).
            if let (Some(l), Some(r)) = (left, right) {
                let pair = (l, r);
                if let Some(prev) = self.prev_pair {
                    if pair.0 < prev.0 || pair.1 < prev.1 {
                        self.climbing = 0;
                    } else if pair != prev && pair.0.max(pair.1) < READ_MAX {
                        self.climbing += 1;
                    }
                }
                self.prev_pair = Some(pair);
            }
            if self.allow_climb && self.climbing >= 3 && self.state != "final" {
                self.prev_pair = None;
                self.climbing = 0;
                if self.state == "halftime" {
                    self.begin(at, 2, None);
                } else {
                    let pair = (left.unwrap_or(0), right.unwrap_or(0));
                    self.begin(at, 1, Some(pair));
                    info(format!("Game flow: scores climbing, recording from {}-{}", crate::py_opt(left), crate::py_opt(right)));
                }
                return true;
            }
            if self.state == "final" {
                if let (Some(l), Some(r)) = (left, right) {
                    if l.max(r) <= 10 && self.prev_pair_low() {
                        // a new game's scores (low again) without the banner seen
                        self.state = "waiting";
                        self.allow_climb = true;
                    }
                }
            }
            return false;
        }

        if self.state == "countdown" {
            if banner == Some(true) {
                self.last_present = Some(at);
                self.banner_gone = 0;
                self.first_absent = None;
            } else if banner == Some(false) {
                if self.banner_gone == 0 {
                    self.first_absent = Some(at);
                }
                self.banner_gone += 1;
                if self.banner_gone >= 2 {
                    let fa = self.first_absent.unwrap_or(at);
                    let start = match self.last_present {
                        Some(lp) if lp != 0.0 => (lp + fa) / 2.0,
                        _ => fa,
                    };
                    if self.pending_half == 2 {
                        self.begin(start, 2, None);
                        info("Game flow: second half started".into());
                    } else {
                        self.new_game();
                        self.begin(start, 1, None);
                        info("Game flow: countdown over, the clock started".into());
                    }
                    self.allow_climb = true;
                    return true;
                }
            }
            return false;
        }

        // running
        let mut t = self.clock(at);
        if self.mode == Some("hijack") {
            let end_t = self.half as f64 * HALF_SECONDS;
            if t >= end_t + 1.0 {
                self.end_half(true, log);
                return true;
            }
        }
        let low = matches!((left, right), (Some(l), Some(r)) if l <= 10 && r <= 10) && self.f.last[0].max(self.f.last[1]) >= 40;
        self.reset_run = if low { self.reset_run + 1 } else { 0 };
        if self.reset_run >= 6 {
            // the scores went back to 0: a new game began
            info("Game flow: the scores were reset - a new game".into());
            self.finish(t, log);
            self.new_game();
            return true;
        }
        let mut cur = self.f.update(t, (left, right));
        if self.mode == Some("hijack") {
            t = t.min(self.half as f64 * HALF_SECONDS);
        }
        let mut changed = cur != self.prev_cur;
        self.add(t, cur);
        if self.mode.is_none() {
            self.decide_mode(log);
        }
        if self.mode == Some("hijack") {
            match self.drive.clone() {
                None => {
                    for i in 0..2 {
                        let (c, p) = if i == 0 { (cur.0, self.prev_cur.0) } else { (cur.1, self.prev_cur.1) };
                        if c - p >= DRIVE_JUMP_MIN {
                            self.drive = Some(Drive { team: i, t0: t, wall0: at, last_inc: at, start: p });
                            break;
                        }
                    }
                }
                Some(mut d) => {
                    let (c, p) = if d.team == 0 { (cur.0, self.prev_cur.0) } else { (cur.1, self.prev_cur.1) };
                    if c > p {
                        d.last_inc = at;
                    }
                    if at - d.last_inc >= DRIVE_IDLE || c - d.start >= 30 + DRIVE_MAX_BONUS {
                        self.paused += (d.last_inc - d.wall0).max(0.0);
                        self.drive = None;
                    } else {
                        self.drive = Some(d);
                    }
                }
            }
        }
        self.prev_cur = cur;
        let goal = self.target();
        let lead = if self.f.last[0] >= self.f.last[1] { 0 } else { 1 };
        let pair_lead = if lead == 0 { left } else { right };
        if self.f.last[lead] == goal - 1 && pair_lead.is_none() {
            if self.gone_n == 0 {
                self.gone_t0 = t;
                self.gone_idx = self.data.times.len() - 1;
            }
            self.gone_n += 1;
        } else {
            self.gone_n = 0;
        }
        if self.gone_n >= GONE_FRAMES && self.mode.is_some() {
            self.data.truncate(self.gone_idx);
            self.f.last[lead] = goal;
            let last_t = self.data.times.last().copied().unwrap_or(0.0);
            let c = (self.f.last[0], self.f.last[1]);
            self.add(self.gone_t0.max(last_t), c);
            cur = c;
            self.gone_n = 0;
            changed = true;
        }
        if self.mode.is_some() && cur.0.max(cur.1) >= goal && self.drive.is_none() {
            if self.mode == Some("hijack") {
                self.end_half(false, log);
            } else {
                self.finish(t, log);
            }
            return true;
        }
        changed
    }

    fn prev_pair_low(&self) -> bool {
        !self.data.times.is_empty() && (*self.data.left.last().unwrap()).max(*self.data.right.last().unwrap()) >= 40
    }

    /// `_end_half(timer)`.
    pub fn end_half(&mut self, timer: bool, log: Option<&Log>) {
        let end_t = self.half as f64 * HALF_SECONDS;
        if timer && self.data.times.last().map(|&l| l < end_t - 0.05).unwrap_or(false) {
            let c = (self.f.last[0], self.f.last[1]);
            self.add(end_t, c);
        }
        self.drive = None;
        self.gone_n = 0;
        if self.half == 1 {
            self.state = "halftime";
            self.pending_half = 2;
            self.allow_climb = true;
            self.prev_pair = Some((self.f.last[0], self.f.last[1]));
            self.climbing = 0;
            self.banner_seen = 0;
            if let Some(l) = log {
                l.info(format!("Game flow: first half over {}-{}", self.f.last[0], self.f.last[1]));
            }
        } else {
            self.finish(end_t, log);
        }
    }

    /// `_finish(t)`: the game is over (the target, the timer, or the next game began).
    pub fn finish(&mut self, _t: f64, log: Option<&Log>) {
        if self.data.times.len() >= 2 && self.mode.is_some() {
            self.state = "final";
            self.finished = Some(self.build("final"));
            if let Some(l) = log {
                l.info(format!("Game flow: {} over {}-{}", self.mode.unwrap(), self.f.last[0], self.f.last[1]));
            }
        } else {
            self.state = "waiting";
        }
        self.pending_half = 1;
        self.allow_climb = false;
        self.drive = None;
        self.prev_pair = None;
        self.climbing = 0;
        self.banner_seen = 0;
    }

    // --- what the GFX Engine gets ---------------------------------------------------

    /// `summary()`: {} before a Hardpoint / Hijack game has started; else the
    /// numbers the Game flow graphic draws.
    pub fn summary(&self) -> Value {
        if let Some(f) = &self.finished {
            if self.state != "running" {
                let mut out = f.clone();
                out.insert("state".into(), json!("final"));
                return Value::Object(out);
            }
        }
        let second_half_next = self.state == "countdown" && self.pending_half == 2;
        if (!["running", "halftime"].contains(&self.state) && !second_half_next) || self.mode.is_none() || self.data.times.len() < 2 {
            return json!({});
        }
        Value::Object(self.build(if ["halftime", "countdown"].contains(&self.state) { "halftime" } else { "live" }))
    }

    fn build(&self, state: &str) -> Map<String, Value> {
        let d = &self.data;
        let mut out = Map::new();
        out.insert("mode".into(), json!(self.mode.unwrap_or("")));
        out.insert("map".into(), json!(self.map_name));
        out.insert("map_no".into(), json!(self.map_no));
        out.insert("state".into(), json!(state));
        out.insert("score".into(), json!([d.left.last(), d.right.last()]));
        out.insert("clock".into(), json!(round_nd(*d.times.last().unwrap(), 1)));
        let more = if self.mode == Some("hardpoint") { hardpoint_summary(d, self.hills, state == "final") } else { hijack_summary(d) };
        for (k, v) in more {
            out.insert(k, v);
        }
        out
    }
}

/// `value_at(times, vals, t)`: the score at time t: the read nearest t
/// (within 0.3 s), else the last before it.
pub fn value_at(times: &[f64], vals: &[i64], t: f64) -> i64 {
    let mut near = 0;
    for i in 1..times.len() {
        if (times[i] - t).abs() < (times[near] - t).abs() {
            near = i;
        }
    }
    if (times[near] - t).abs() <= 0.3 {
        return vals[near];
    }
    match (0..times.len()).filter(|&i| times[i] <= t).last() {
        Some(i) => vals[i],
        None => vals[0],
    }
}

/// `hardpoint_summary(d, hills, final)`: the score at the end of every hill
/// (marks, from 0-0), each hill's label (P1..Pn, round and round) and the
/// points each team took on each hill of the rotation (per_hill).
pub fn hardpoint_summary(d: &Data, hills: i64, final_: bool) -> Map<String, Value> {
    let (times, l, r) = (&d.times, &d.left, &d.right);
    let n = 1i64.max(((times.last().unwrap() - 1.0) / HILL_SECONDS).ceil() as i64);
    let mut marks = vec![[l.first().copied().unwrap_or(0), r.first().copied().unwrap_or(0)]];
    for k in 1..=n {
        if k == n {
            marks.push([*l.last().unwrap(), *r.last().unwrap()]);
        } else {
            let t = k as f64 * HILL_SECONDS;
            marks.push([value_at(times, l, t), value_at(times, r, t)]);
        }
    }
    let hills_u = hills.max(1) as usize;
    let mut per = vec![[0i64; 2]; hills_u];
    for k in 1..marks.len() {
        for s in 0..2 {
            per[(k - 1) % hills_u][s] += (HILL_SECONDS as i64).min((marks[k][s] - marks[k - 1][s]).max(0));
        }
    }
    let labels: Vec<String> = (0..marks.len() - 1).map(|k| format!("P{}", (k as i64 % hills) + 1)).collect();
    let hill_now = if final_ {
        Value::Null
    } else {
        json!(labels.last().cloned().unwrap_or_else(|| "P1".into()))
    };
    let mut out = Map::new();
    out.insert("hills".into(), json!(hills));
    out.insert("marks".into(), json!(marks));
    out.insert("labels".into(), json!(labels));
    out.insert("per_hill".into(), json!(per));
    out.insert("hill_now".into(), hill_now);
    out
}

/// A Hijack score (`find_drives`).
#[derive(Clone, Debug, PartialEq)]
pub struct DriveRec {
    pub team: usize,
    pub half: i64,
    pub t: f64,
    pub y0: i64,
    pub y1: i64,
    pub total: i64,
    pub chunk: i64,
    pub bonus: i64,
}

/// `find_drives(times, left, right, halves)`: Hijack scores: a 15 or 30 and
/// the runoff after it, all at one moment of the game clock.
pub fn find_drives(times: &[f64], left: &[i64], right: &[i64], halves: &[i64]) -> Vec<DriveRec> {
    let n = times.len();
    let mut out = Vec::new();
    for (team, ser) in [(0usize, left), (1, right)] {
        let mut j = 1;
        while j < n {
            let gain = ser[j] - ser[j - 1];
            if gain >= DRIVE_JUMP_MIN && halves[j] == halves[j - 1] {
                let (t0, mut k) = (times[j], j);
                while k + 1 < n && halves[k + 1] == halves[j] {
                    let step = ser[k + 1] - ser[k];
                    if !((times[k + 1] - t0).abs() <= 0.011 || (0 < step && step <= 3 && times[k + 1] - times[k] <= 1.6)) {
                        break;
                    }
                    k += 1;
                }
                let total = ser[k] - ser[j - 1];
                let chunk = if gain >= 22 { 30 } else { 15 };
                out.push(DriveRec { team, half: halves[j], t: t0, y0: ser[j - 1], y1: ser[k], total, chunk, bonus: (total - chunk).max(0) });
                j = k + 1;
            } else {
                j += 1;
            }
        }
    }
    out.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// `hijack_summary(d)`.
pub fn hijack_summary(d: &Data) -> Map<String, Value> {
    let (times, l, r, h) = (&d.times, &d.left, &d.right, &d.half);
    let drives = find_drives(times, l, r, h);
    let mut halves = Vec::new();
    let mut prev = (0i64, 0i64);
    for hh in [1, 2] {
        let idx: Vec<usize> = (0..h.len()).filter(|&i| h[i] == hh).collect();
        let Some(&last) = idx.last() else {
            halves.push(Value::Null);
            continue;
        };
        let end = (l[last], r[last]);
        halves.push(json!([end.0 - prev.0, end.1 - prev.1]));
        prev = end;
    }
    let mut stats = Vec::new();
    for team in 0..2 {
        let mine: Vec<&DriveRec> = drives.iter().filter(|x| x.team == team).collect();
        let pts: i64 = mine.iter().map(|x| x.total).sum();
        stats.push(json!({
            "throws": mine.iter().filter(|x| x.chunk == 15).count(),
            "dunks": mine.iter().filter(|x| x.chunk == 30).count(),
            "runoff": mine.iter().map(|x| x.bonus).sum::<i64>(),
            "avg": if mine.is_empty() { Value::Null } else { json!(round_nd(pts as f64 / mine.len() as f64, 1)) },
        }));
    }
    // The line: only where the score changed, and each half's ends.
    let n = times.len();
    let mut line: Vec<(f64, i64, i64, i64)> = Vec::new();
    for i in 0..n {
        let edge = i == 0 || i == n - 1 || h[i - 1] != h[i] || h[i + 1] != h[i];
        let moved = i > 0 && (l[i - 1], r[i - 1]) != (l[i], r[i]);
        let moves = i + 1 < n && (l[i + 1], r[i + 1]) != (l[i], r[i]);
        if edge || moved || moves {
            line.push((round_nd(times[i], 2), l[i], r[i], h[i]));
        }
    }
    // (a score's runoff is all at one moment: only its first and last point)
    let kept: Vec<Value> = (0..line.len())
        .filter(|&i| {
            let p = line[i];
            !(0 < i && i + 1 < line.len() && line[i - 1].0 == p.0 && p.0 == line[i + 1].0 && line[i - 1].3 == p.3 && p.3 == line[i + 1].3)
        })
        .map(|i| json!([line[i].0, line[i].1, line[i].2, line[i].3]))
        .collect();
    let mut out = Map::new();
    out.insert("line".into(), Value::Array(kept));
    out.insert(
        "drives".into(),
        Value::Array(
            drives
                .iter()
                .map(|x| json!({"team": x.team, "half": x.half, "t": x.t, "y0": x.y0, "y1": x.y1, "total": x.total, "chunk": x.chunk, "bonus": x.bonus}))
                .collect(),
        ),
    );
    out.insert("halves".into(), Value::Array(halves));
    out.insert("stats".into(), Value::Array(stats));
    out.insert("half".into(), json!(h.last().copied().unwrap_or(1)));
    out
}

// --- reading the picture -------------------------------------------------------------

fn lookalike(c: char) -> char {
    match c {
        'l' | 'I' | '|' | 'i' => '1',
        'O' | 'o' | 'D' => '0',
        'S' | 's' => '5',
        'B' => '8',
        'Z' | 'z' => '2',
        'g' | 'q' => '9',
        o => o,
    }
}

/// The bright pixels (any channel 170 or more) of a cell, as a mask.
pub fn bright(cell: &Image) -> Vec<bool> {
    let rgb = cell.rgb_pixels();
    rgb.chunks_exact(3).map(|p| p[0].max(p[1]).max(p[2]) >= 170).collect()
}

/// `score_ink(cell)`: the score's digits (white on the dark score box) as
/// black on white, trimmed to the digits with a margin, enlarged. None when
/// there's nothing bright there (the score box isn't up).
pub fn score_ink(cell: &Image) -> Option<Image> {
    let on = bright(cell);
    if on.iter().filter(|&&b| b).count() < 25 {
        return None;
    }
    let (w, h) = (cell.width, cell.height);
    let (mut x0, mut x1, mut y0, mut y1) = (usize::MAX, 0, usize::MAX, 0);
    for y in 0..h {
        for x in 0..w {
            if on[y * w + x] {
                x0 = x0.min(x);
                x1 = x1.max(x);
                y0 = y0.min(y);
                y1 = y1.max(y);
            }
        }
    }
    let (bx0, by0) = (x0.saturating_sub(2), y0.saturating_sub(2));
    let (bx1, by1) = ((x1 + 3).min(w), (y1 + 3).min(h));
    let (bw, bh) = (bx1 - bx0, by1 - by0);
    let mut px = Vec::with_capacity(bw * bh);
    for y in by0..by1 {
        for x in bx0..bx1 {
            px.push(if on[y * w + x] { 0u8 } else { 255u8 });
        }
    }
    let img = Image::from_raw(Mode::L, bw, bh, px);
    let pad = 10usize.max(bh / 2);
    let mut out = Image::new(Mode::L, bw + 2 * pad, bh + 2 * pad, 255);
    out.paste(&img, pad as i64, pad as i64);
    Some(out.resize(out.width * 3, out.height * 3, Filter::Lanczos))
}

/// `_digits(words)`: the digits read, look-alike letters as digits.
pub fn digits(mut words: Vec<Word>) -> String {
    words.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    words.iter().flat_map(|w| w.0.chars()).map(lookalike).filter(|c| c.is_ascii_digit()).collect()
}

pub const GLYPH_W: usize = 12;
pub const GLYPH_H: usize = 20;
pub type Mask = Vec<bool>;

/// `glyphs(cell)`: the score's digits, left to right, each as a GLYPH_W x
/// GLYPH_H mask.
pub fn glyphs(cell: &Image) -> Vec<Mask> {
    let on = bright(cell);
    let (w, h) = (cell.width, cell.height);
    let col = |x: usize| (0..h).any(|y| on[y * w + x]);
    let cols: Vec<bool> = (0..w).map(col).collect();
    let mut out = Vec::new();
    let mut x = 0;
    while x < w {
        if cols[x] {
            let x0 = x;
            while x < w && cols[x] {
                x += 1;
            }
            let ys: Vec<usize> = (0..h).filter(|&y| (x0..x).any(|xx| on[y * w + xx])).collect();
            if x - x0 >= 2 && ys.len() as f64 >= h as f64 * 0.3 {
                let (ya, yb) = (ys[0], *ys.last().unwrap());
                let (ph, pw) = (yb - ya + 1, x - x0);
                // (a thin glyph - a 1 - keeps its thinness: placed in a box as wide as it is tall x 0.6)
                let bw = pw.max((ph as f64 * 0.6) as usize);
                let off = (bw - pw) / 2;
                let mut b = vec![false; ph * bw];
                for yy in 0..ph {
                    for xx in 0..pw {
                        b[yy * bw + off + xx] = on[(ya + yy) * w + x0 + xx];
                    }
                }
                let yi: Vec<usize> = (0..GLYPH_H).map(|i| (i as f64 * ph as f64 / GLYPH_H as f64) as usize).collect();
                let xi: Vec<usize> = (0..GLYPH_W).map(|i| (i as f64 * bw as f64 / GLYPH_W as f64) as usize).collect();
                let mut m = Vec::with_capacity(GLYPH_W * GLYPH_H);
                for &yy in &yi {
                    for &xx in &xi {
                        m.push(b[yy * bw + xx]);
                    }
                }
                out.push(m);
            }
        }
        x += 1;
    }
    out
}

fn iou(a: &Mask, b: &Mask) -> f64 {
    let (mut i, mut u) = (0usize, 0usize);
    for (x, y) in a.iter().zip(b.iter()) {
        i += (*x && *y) as usize;
        u += (*x || *y) as usize;
    }
    i as f64 / (u as f64).max(1.0)
}

/// `DigitBook`: the score box's digits as seen: learnt from every number
/// Windows reads (and a few from a real CDL screenshot to start with), so a
/// lone digit, which text recognition often can't read, is still known.
#[derive(Clone, Debug, Default)]
pub struct DigitBook {
    pub path: Option<PathBuf>,
    /// digit -> masks (Python dict order)
    pub book: Vec<(String, Vec<Mask>)>,
    dirty: bool,
}

impl DigitBook {
    /// `DigitBook(path)`: the starting digits (web/assets/gameflow-digits.json),
    /// then those learnt (`path`).
    pub fn new(start: &Path, path: Option<PathBuf>) -> DigitBook {
        let mut b = DigitBook { path: path.clone(), book: vec![], dirty: false };
        for f in [Some(start.to_path_buf()), path].into_iter().flatten() {
            let Ok(text) = std::fs::read_to_string(&f) else { continue };
            let Ok(Value::Object(o)) = scc_core::pyjson::loads(&text) else { continue };
            for (d, masks) in o {
                let Some(ms) = masks.as_array() else { continue };
                for m in ms {
                    let Some(s) = m.as_str() else { continue };
                    if s.chars().count() != GLYPH_W * GLYPH_H {
                        continue;
                    }
                    b.add(&d, s.chars().map(|c| c == '1').collect());
                }
            }
        }
        b.dirty = false;
        b
    }

    /// The book's digits and masks, sorted by digit (for comparisons).
    pub fn entries(&self) -> Vec<(String, Vec<Mask>)> {
        let mut v = self.book.clone();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    fn add(&mut self, d: &str, mask: Mask) -> bool {
        let have = match self.book.iter().position(|(k, _)| k == d) {
            Some(i) => &mut self.book[i].1,
            None => {
                self.book.push((d.to_string(), vec![]));
                &mut self.book.last_mut().unwrap().1
            }
        };
        if have.iter().any(|m| iou(&mask, m) > 0.92) {
            return false;
        }
        have.push(mask);
        if have.len() > 4 {
            let cut = have.len() - 4;
            have.drain(..cut);
        }
        true
    }

    pub fn learn(&mut self, text: &str, gl: &[Mask]) {
        if text.chars().count() == gl.len() && !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) {
            for (d, m) in text.chars().zip(gl.iter()) {
                let added = self.add(&d.to_string(), m.clone());
                self.dirty |= added;
            }
        }
    }

    pub fn read(&self, gl: &[Mask]) -> String {
        let mut out = String::new();
        for g in gl {
            let mut scores: Vec<(f64, &str)> = self
                .book
                .iter()
                .filter(|(_, ms)| !ms.is_empty())
                .map(|(d, ms)| (ms.iter().map(|m| iou(g, m)).fold(f64::NEG_INFINITY, f64::max), d.as_str()))
                .collect();
            // sorted(..., reverse=True): by score, then digit, both descending
            scores.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(b.1.cmp(a.1)));
            if scores.is_empty() || scores[0].0 < 0.8 || (scores.len() > 1 && scores[0].0 - scores[1].0 < 0.06) {
                return String::new();
            }
            out.push_str(scores[0].1);
        }
        out
    }

    pub fn save(&mut self) -> std::io::Result<()> {
        let Some(path) = self.path.clone().filter(|_| self.dirty) else { return Ok(()) };
        let mut o = Map::new();
        for (d, ms) in &self.book {
            o.insert(d.clone(), json!(ms.iter().map(|m| m.iter().map(|&v| if v { '1' } else { '0' }).collect::<String>()).collect::<Vec<_>>()));
        }
        let tmp = PathBuf::from(format!("{}.tmp", path.display()));
        std::fs::write(&tmp, scc_core::pyjson::dumps(&Value::Object(o)))?;
        std::fs::rename(&tmp, &path)?;
        self.dirty = false;
        Ok(())
    }
}

/// The score reads remembered by picture (`cache`: key -> (signature, value)).
pub type ScoreCache = HashMap<String, (Vec<u8>, i64)>;

fn ocr_words(ocr: &dyn Ocr, img: &Image) -> Result<Vec<Word>, PyErr> {
    ocr.words(img).map_err(|e| PyErr::new("OSError", e.to_string()))
}

/// `read_score(cell, ocr, cache, key, book)`: a score (an int) off its cell
/// of the score box, or None.
pub fn read_score(cell: &Image, ocr: &dyn Ocr, cache: Option<&mut ScoreCache>, key: &str, book: &mut DigitBook) -> Result<Option<i64>, PyErr> {
    let Some(img) = score_ink(cell) else { return Ok(None) };
    let mut sig = Vec::new();
    if let Some(c) = cache.as_ref() {
        sig = img.resize(48, 24, Filter::Bicubic).data;
        if let Some(hit) = c.get(key) {
            if hit.0 == sig {
                return Ok(Some(hit.1));
            }
        }
    }
    let gl = glyphs(cell);
    let mut text = digits(ocr_words(ocr, &img)?);
    if !text.is_empty() {
        book.learn(&text, &gl);
    } else {
        // A lone digit is the hardest thing for text recognition: the digits seen before,
        // else read it twice side by side ("77").
        text = book.read(&gl);
        if text.is_empty() {
            let mut two = Image::new(Mode::L, img.width * 2, img.height, 255);
            two.paste(&img, 0, 0);
            two.paste(&img, (img.width - img.width / 6) as i64, 0);
            let t2 = digits(ocr_words(ocr, &two)?);
            let n = t2.len();
            text = if n % 2 == 0 && n > 0 && t2[..n / 2] == t2[n / 2..] { t2[..n / 2].to_string() } else { String::new() };
        }
    }
    let value = if !text.is_empty() && text.len() <= 3 {
        text.parse::<i64>().ok().filter(|&v| v <= READ_MAX)
    } else {
        None
    };
    if let (Some(c), Some(v)) = (cache, value) {
        c.insert(key.to_string(), (sig, v));
    }
    Ok(value)
}

/// `banner_mask(cell)`: the banner's letters (bright) as a mask.
pub fn banner_mask(cell: &Image) -> Mask {
    bright(cell)
}

/// `banner_still(cell, mask)`: is the banner seen before still there?
pub fn banner_still(cell: &Image, mask: &Mask) -> bool {
    let m = banner_mask(cell);
    if m.len() != mask.len() {
        return false;
    }
    let hit = m.iter().zip(mask.iter()).filter(|(a, b)| **a && **b).count() as f64;
    let ms = mask.iter().filter(|&&b| b).count() as f64;
    let mm = m.iter().filter(|&&b| b).count() as f64;
    hit / ms.max(1.0) >= 0.6 && hit / mm.max(1.0) >= 0.4
}

/// `says_starting(cell, ocr)`: does this read STARTING IN?
pub fn says_starting(cell: &Image, ocr: &dyn Ocr) -> Result<bool, PyErr> {
    let words = ocr_words(ocr, &ink3(cell))?;
    let text: Vec<&str> = words.iter().map(|w| w.0.as_str()).collect();
    let letters: String = text.join(" ").to_uppercase().chars().filter(|c| c.is_ascii_uppercase()).collect();
    Ok(letters.contains("STARTING") || crate::names::ratio(&letters, "STARTINGIN") >= 0.75)
}

/// `_box(cfg, name)`: a region, as set in the Game flow settings ("regions") or the usual one.
pub fn region_of(g: &Value, name: &str) -> Result<[i64; 4], PyErr> {
    let r = g.get("regions").filter(|r| scc_core::pyjson::truthy(r)).and_then(|r| r.get(name)).filter(|r| scc_core::pyjson::truthy(r));
    match r {
        None => Ok(region(name)),
        Some(Value::Array(a)) => {
            let mut out = [0i64; 4];
            if a.len() != 4 {
                return Err(PyErr::value(format!("not enough values to unpack (expected 4, got {})", a.len())));
            }
            for (i, v) in a.iter().enumerate() {
                out[i] = crate::py::to_int(v)?;
            }
            Ok(out)
        }
        Some(other) => Err(PyErr::type_(format!("'{}' object is not iterable", crate::py::type_name(other)))),
    }
}

fn cell_of(frame: &Image, b: [i64; 4]) -> Image {
    crop(frame, b[0], b[1], b[2], b[3])
}

struct ReaderState {
    tracker: Tracker,
    status: String,
    reads: (Option<i64>, Option<i64>),
    version: u64,
    settings: Option<(Value, Value)>,
}

/// `GameFlowReader`: reads the scores and the countdown banner off the
/// scanner's picture and keeps the Tracker; the summary goes to the GFX Engine.
pub struct GameFlowReader {
    st: Mutex<ReaderState>,
    work: Mutex<Work>,
    pub on_change: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    log: Arc<Log>,
}

/// The reading's own memory (only the reader's thread uses it).
struct Work {
    cache: ScoreCache,
    tpl: Option<Mask>,
    next_banner: f64,
    book: DigitBook,
    saved_at: f64,
}

impl GameFlowReader {
    /// `GameFlowReader()`: the digits learnt are kept in data/codhud/gameflow-digits.json.
    pub fn new(web: &Path, data: Option<&Path>, log: Arc<Log>) -> GameFlowReader {
        let start = web.join("assets").join("gameflow-digits.json");
        GameFlowReader {
            st: Mutex::new(ReaderState {
                tracker: Tracker::new("auto", None, "", 1),
                status: "Waiting for a Hardpoint or Hijack game".into(),
                reads: (None, None),
                version: 0,
                settings: None,
            }),
            work: Mutex::new(Work {
                cache: HashMap::new(),
                tpl: None,
                next_banner: 0.0,
                book: DigitBook::new(&start, data.map(|d| d.join("gameflow-digits.json"))),
                saved_at: now(),
            }),
            on_change: Mutex::new(None),
            log,
        }
    }

    pub fn info(&self) -> Value {
        let st = self.st.lock();
        let t = &st.tracker;
        json!({"status": st.status, "state": t.state, "mode": t.mode.unwrap_or(""), "want": t.want,
               "reads": [crate::opt_json(st.reads.0), crate::opt_json(st.reads.1)], "score": t.f.last, "map": t.map_name, "map_no": t.map_no,
               "hills": t.hills, "half": t.half,
               "clock": if t.state == "running" { json!(round_nd(t.clock(now()), 1)) } else { Value::Null },
               "summary": t.summary()})
    }

    pub fn summary(&self) -> Value {
        self.st.lock().tracker.summary()
    }

    pub fn state(&self) -> &'static str {
        self.st.lock().tracker.state
    }

    pub fn want(&self) -> String {
        self.st.lock().tracker.want.clone()
    }

    pub fn set_status(&self, s: impl Into<String>) {
        self.st.lock().status = s.into();
    }

    pub fn with_tracker<R>(&self, f: impl FnOnce(&mut Tracker) -> R) -> R {
        f(&mut self.st.lock().tracker)
    }

    /// `configure(cfg, map_no)`: the Game flow settings (mode, map) into the
    /// tracker, when they change.
    pub fn configure(&self, g: &Value, map_no: Option<i64>) {
        let key = (g.get("mode").cloned().unwrap_or(Value::Null), g.get("map").cloned().unwrap_or(Value::Null));
        let mut st = self.st.lock();
        if st.settings.as_ref() != Some(&key) {
            st.settings = Some(key);
            let t = &mut st.tracker;
            let mode = g.get("mode").and_then(Value::as_str).filter(|m| MODES.contains(m)).unwrap_or("auto");
            t.want = mode.into();
            if (mode == "hardpoint" || mode == "hijack") && t.state != "final" {
                t.mode = mode_of(mode);
            }
            t.map_name = scc_core::util::s(scc_core::util::get(g, "map"));
            t.hills = hills_of(&t.map_name);
        }
        if let Some(n) = map_no.filter(|&n| n != 0) {
            let t = &mut st.tracker;
            if t.state == "waiting" || t.state == "countdown" {
                t.map_no = n;
            }
        }
    }

    pub fn clear(&self) {
        {
            let mut st = self.st.lock();
            st.tracker.new_game();
            st.tracker.finished = None;
            st.status = "Cleared: waiting for a Hardpoint or Hijack game".into();
            st.version += 1;
        }
        self.log.info("Game flow cleared");
    }

    /// `start_now()`: the Control page's "Start clock now".
    pub fn start_now(&self) {
        {
            let mut st = self.st.lock();
            let t = &mut st.tracker;
            if t.state == "halftime" || (t.state == "countdown" && t.pending_half == 2) {
                t.begin(now(), 2, None);
            } else {
                t.new_game();
                t.begin(now(), 1, None);
            }
            st.version += 1;
        }
        self.log.info("Game flow: clock started by hand");
    }

    /// One turn of `_run` (after its wait): the settings in, then a look.
    /// Returns how long to wait before the next turn.
    pub fn tick(&self, g: &Value, map_no: i64, names: &crate::names::NameReader, frame: Option<Arc<Image>>, hud: &str) {
        self.configure(g, Some(map_no));
        if self.want() == "off" {
            self.set_status("Off");
            return;
        }
        let ocr = names.ocr();
        let Some(frame) = frame else { return };
        let Some(ocr) = ocr else {
            self.set_status("Needs Windows text recognition to read the score");
            return;
        };
        if let Err(e) = self.look(&frame, hud, &ocr, g, now()) {
            self.set_status(format!("Read error: {}", e.repr()));
        }
    }

    /// `look(frame, hud, ocr, g, now)`.
    pub fn look(&self, frame: &Image, hud: &str, ocr: &OcrRef, g: &Value, at: f64) -> Result<(), PyErr> {
        let mut w = self.work.lock();
        let state = self.state();
        let reads = if hud == "on" || hud == "score" {
            let mut r = [None, None];
            for (i, sd) in ["left", "right"].iter().enumerate() {
                let cell = cell_of(frame, region_of(g, sd)?);
                let Work { cache, book, .. } = &mut *w;
                r[i] = read_score(&cell, ocr.as_ref(), Some(cache), sd, book)?;
            }
            if at - w.saved_at > 30.0 {
                // (the digits learnt, kept for the next start)
                w.saved_at = at;
                let _ = w.book.save();
            }
            (r[0], r[1])
        } else {
            (None, None)
        };
        let mut banner = None;
        let cell = cell_of(frame, region_of(g, "banner")?);
        if state == "countdown" && w.tpl.is_some() {
            let mut b = banner_still(&cell, w.tpl.as_ref().unwrap());
            if !b && says_starting(&cell, ocr.as_ref())? {
                // (the quick look was fooled)
                w.tpl = Some(banner_mask(&cell));
                b = true;
            }
            banner = Some(b);
        } else if state != "running" || at >= w.next_banner {
            // (while a game runs: a look now and then, for a countdown missed)
            let b = says_starting(&cell, ocr.as_ref())?;
            if b {
                w.tpl = Some(banner_mask(&cell));
            }
            if state == "running" {
                w.next_banner = at + 1.5;
            }
            banner = Some(b);
        }
        drop(w);
        let changed = {
            let mut st = self.st.lock();
            let t = &mut st.tracker;
            if t.state == "running" && banner == Some(true) && t.clock(at) > 30.0 {
                // The next countdown came up with this game still going: that game is over.
                if t.mode == Some("hijack") && t.half == 1 {
                    t.end_half(false, Some(&self.log));
                } else {
                    let c = t.clock(at);
                    t.finish(c, Some(&self.log));
                }
            }
            st.reads = reads;
            let b = if st.tracker.state != "running" { banner } else { None };
            let changed = st.tracker.step_log(at, reads.0, reads.1, b, Some(&self.log));
            st.status = describe(&st.tracker);
            if changed {
                st.version += 1;
            }
            changed
        };
        if changed {
            if let Some(f) = self.on_change.lock().as_ref() {
                f();
            }
        }
        Ok(())
    }
}

/// `_describe()`: the status line.
fn describe(t: &Tracker) -> String {
    let mode = match t.mode {
        Some("hardpoint") => "Hardpoint",
        Some("hijack") => "Hijack",
        _ => "",
    };
    let s = t.f.last;
    match t.state {
        "running" => {
            let c = t.clock(now());
            if t.mode == Some("hijack") {
                let left = (t.half as f64 * HALF_SECONDS - c).max(0.0);
                return format!("Hijack half {}: {} - {}, {}:{:02} left", t.half, s[0], s[1], (left / 60.0).floor() as i64, (left % 60.0) as i64);
            }
            if t.mode == Some("hardpoint") {
                return format!("Hardpoint: {} - {}, hill P{}", s[0], s[1], ((c / HILL_SECONDS).floor() as i64) % t.hills + 1);
            }
            format!("Recording: {} - {} (telling the mode from the scores)", s[0], s[1])
        }
        "countdown" => "Countdown on screen: the clock starts when it goes".into(),
        "halftime" => format!("Hijack halftime: {} - {}", s[0], s[1]),
        "final" => format!("{} over: {} - {} (on the GFX Engine's Game flow)", mode, s[0], s[1]),
        _ => "Waiting for a Hardpoint or Hijack game (the STARTING IN countdown, or the scores climbing)".into(),
    }
}

// --- checks ---------------------------------------------------------------------------

/// Python's `random.Random(seed)` (MT19937): `random()` and `randint()`
/// give the Python's numbers, so the simulated games are the Python tests'.
pub struct PyRandom {
    mt: [u32; 624],
    i: usize,
}

impl PyRandom {
    pub fn new(seed: u64) -> PyRandom {
        let mut r = PyRandom { mt: [0; 624], i: 624 };
        let mut key: Vec<u32> = Vec::new();
        let mut n = seed;
        while n > 0 {
            key.push(n as u32);
            n >>= 32;
        }
        if key.is_empty() {
            key.push(0);
        }
        r.init_by_array(&key);
        r
    }

    fn init_genrand(&mut self, s: u32) {
        self.mt[0] = s;
        for i in 1..624 {
            self.mt[i] = 1812433253u32.wrapping_mul(self.mt[i - 1] ^ (self.mt[i - 1] >> 30)).wrapping_add(i as u32);
        }
        self.i = 624;
    }

    fn init_by_array(&mut self, key: &[u32]) {
        self.init_genrand(19650218);
        let (mut i, mut j) = (1usize, 0usize);
        let n = 624usize;
        for _ in 0..n.max(key.len()) {
            self.mt[i] = (self.mt[i] ^ (self.mt[i - 1] ^ (self.mt[i - 1] >> 30)).wrapping_mul(1664525)).wrapping_add(key[j]).wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= n {
                self.mt[0] = self.mt[n - 1];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
        }
        for _ in 0..n - 1 {
            self.mt[i] = (self.mt[i] ^ (self.mt[i - 1] ^ (self.mt[i - 1] >> 30)).wrapping_mul(1566083941)).wrapping_sub(i as u32);
            i += 1;
            if i >= n {
                self.mt[0] = self.mt[n - 1];
                i = 1;
            }
        }
        self.mt[0] = 0x80000000;
    }

    fn genrand(&mut self) -> u32 {
        if self.i >= 624 {
            for k in 0..624 {
                let y = (self.mt[k] & 0x80000000) | (self.mt[(k + 1) % 624] & 0x7fffffff);
                let mut v = self.mt[(k + 397) % 624] ^ (y >> 1);
                if y & 1 != 0 {
                    v ^= 0x9908b0df;
                }
                self.mt[k] = v;
            }
            self.i = 0;
        }
        let mut y = self.mt[self.i];
        self.i += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c5680;
        y ^= (y << 15) & 0xefc60000;
        y ^= y >> 18;
        y
    }

    /// `random()`: [0, 1) with 53 bits.
    pub fn random(&mut self) -> f64 {
        let a = (self.genrand() >> 5) as f64;
        let b = (self.genrand() >> 6) as f64;
        (a * 67108864.0 + b) * (1.0 / 9007199254740992.0)
    }

    fn getrandbits(&mut self, k: u32) -> u32 {
        self.genrand() >> (32 - k)
    }

    /// `randint(a, b)`.
    pub fn randint(&mut self, a: i64, b: i64) -> i64 {
        let n = (b - a + 1) as u32;
        let k = 32 - n.leading_zeros();
        let mut r = self.getrandbits(k);
        while r >= n {
            r = self.getrandbits(k);
        }
        a + r as i64
    }
}

/// A step of a simulated game: (wall, left, right, banner).
pub type SimStep = (f64, Option<i64>, Option<i64>, Option<bool>);

/// `simulate_hardpoint(final, hills, seed)`: a made-up Hardpoint game as
/// reads twice a second.
pub fn simulate_hardpoint(seed: u64) -> Vec<SimStep> {
    let mut rnd = PyRandom::new(seed);
    let mut steps = Vec::new();
    let mut t = 1000.0f64;
    let mut s = [0i64, 0];
    for _ in 0..6 {
        steps.push((t, None, None, Some(true)));
        t += 0.1;
    }
    steps.push((t, None, None, Some(false)));
    t += 0.1;
    steps.push((t, None, None, Some(false)));
    let start = t - 0.05;
    while s[0].max(s[1]) < 250 {
        t += 0.5;
        let clock = t - start;
        if ((clock * 2.0) as i64) % 2 == 0 {
            let hill = (clock / 60.0).floor() as i64;
            let owner = if hill % 3 != 0 { 1 } else { 0 };
            if rnd.random() < 0.85 {
                s[owner] = 250.min(s[owner] + 1);
            }
        }
        let l = if rnd.random() > 0.05 { Some(s[0]) } else { None };
        let r = if s[1] < 250 { Some(s[1]) } else { None };
        steps.push((t, l, r, None));
    }
    for _ in 0..4 {
        // (the winning number vanishes as the game ends)
        t += 0.5;
        steps.push((t, Some(s[0]), None, None));
    }
    steps
}

/// `simulate_hijack(seed, stop_at_half)`: a made-up Hijack game.
pub fn simulate_hijack(seed: u64, stop_at_half: bool) -> Vec<SimStep> {
    let mut rnd = PyRandom::new(seed);
    let mut steps: Vec<SimStep> = Vec::new();
    let mut t = 1000.0f64;
    let mut s = [0i64, 0];
    let countdown = |steps: &mut Vec<SimStep>, t: &mut f64| {
        for _ in 0..4 {
            steps.push((*t, None, None, Some(true)));
            *t += 0.1;
        }
        steps.push((*t, None, None, Some(false)));
        *t += 0.1;
        steps.push((*t, None, None, Some(false)));
    };
    countdown(&mut steps, &mut t);
    for (half, goal) in [(1, 150), (2, 300)] {
        let mut clock = 0.0f64;
        while clock < HALF_SECONDS && s[0].max(s[1]) < goal {
            t += 0.5;
            clock += 0.5;
            if rnd.random() < 0.025 {
                let team = if rnd.random() < 0.45 { 0 } else { 1 };
                s[team] += if rnd.random() < 0.35 { 30 } else { 15 };
                steps.push((t, Some(s[0]), Some(s[1]), None));
                t += 0.5;
                steps.push((t, Some(s[0]), Some(s[1]), None));
                for _ in 0..rnd.randint(0, 30) {
                    t += 1.0;
                    s[team] += 1;
                    steps.push((t, Some(s[0]), Some(s[1]), None));
                }
                t += 3.0;
            }
            steps.push((t, Some(s[0]), Some(s[1]), None));
        }
        if half == 1 {
            if stop_at_half {
                return steps;
            }
            for _ in 0..10 {
                t += 1.0;
                steps.push((t, Some(s[0]), Some(s[1]), Some(false)));
            }
            countdown(&mut steps, &mut t);
        }
    }
    for _ in 0..4 {
        t += 1.5;
        steps.push((t, Some(s[0]), Some(s[1]), None));
    }
    steps
}
