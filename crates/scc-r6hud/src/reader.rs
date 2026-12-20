//! Port of apps/r6hud/r6hud/reader.py: reading Siege's spectator HUD off the
//! game's picture: each team's rounds won, the round timer and the
//! spectated player's name, with Windows' own text recognition (see
//! [`crate::names`]). Rainbow Six Siege has no live data an observer can use,
//! so the picture it is.
//!
//! Each box is set on the Calibration page (config["reader"]): in 1920x1080
//! pixels, wherever the spectator HUD draws it.
//!
//! A round score only changes once the same new number is read twice in a
//! row and it's one more than before (or the map restarted at 0-0), so one
//! misread can't jump the score. Sides and the round number follow from the
//! score and the BLAST R6 match settings (see [`sides`]).
//!
//! The reader's thread (`Reader.start` / `_run`) is the scanner's
//! ([`crate::scanner::Scanner`]), from its latest picture.

use crate::detect::crop;
use crate::names::{clean_name, ink3, joined, make_ocr, OcrRef};
use crate::py::{self, PyErr};
use parking_lot::Mutex;
use regex::Regex;
use scc_core::log::Log;
use crate::py_str;
use scc_core::pyjson::truthy;
use scc_core::util::now;
use scc_valreader::ocr::Ocr;
use scc_valreader::pil::Image;
use serde_json::{json, Map, Value};
use std::sync::{Arc, OnceLock};

// BLAST R6 match settings (Global Rulebook 2026, 5.1.2): 12 rounds, roles swap
// after 6, overtime at 6-6 (3 rounds, 2 rounds ahead, i.e. first to 8),
// roles change every round in overtime.
pub const REGULATION: i64 = 12;
pub const SWAP_AFTER: i64 = 6;
pub const WIN: i64 = 7;

/// `other(side)`.
pub fn other(side: &str) -> &'static str {
    if side == "attack" {
        "defence"
    } else {
        "attack"
    }
}

/// `int(x or default)` with Python's errors.
pub fn int_or(v: &Value, default: i64) -> Result<i64, PyErr> {
    if truthy(v) {
        py::to_int(v)
    } else {
        Ok(default)
    }
}

/// `sides(left_start, left, right, swap_after, win, ot_left_side)`: the side
/// ("attack" / "defence") the left team plays the round being played on,
/// after left-right rounds. left_start: the side it started the map on;
/// ot_left_side: the side it picked (or was given) for overtime's first
/// round ("" = the side it started the map on). The numbers are taken as the
/// Python does (`int(x or default)`).
pub fn sides(left_start: &str, left: &Value, right: &Value, swap_after: &Value, win: &Value, ot_left_side: &str) -> Result<&'static str, PyErr> {
    let left_start = if left_start == "defence" { "defence" } else { "attack" };
    let played = int_or(left, 0)?.max(0) + int_or(right, 0)?.max(0);
    let swap_after = int_or(swap_after, SWAP_AFTER)?.max(1);
    let regulation = 2 * (int_or(win, WIN)? - 1).max(1);
    if played < regulation {
        return Ok(if (played.div_euclid(swap_after)) % 2 == 0 { left_start } else { other(left_start) });
    }
    let first = if ot_left_side == "attack" || ot_left_side == "defence" { ot_left_side } else { left_start };
    let first = if first == "attack" { "attack" } else { "defence" };
    Ok(if (played - regulation) % 2 == 0 { first } else { other(first) })
}

/// `sides` with plain numbers (the tests).
pub fn sides_n(left_start: &str, left: i64, right: i64) -> &'static str {
    sides(left_start, &json!(left), &json!(right), &json!(SWAP_AFTER), &json!(WIN), "").unwrap()
}

/// `map_over(left, right, win)`: has someone won the map? (first to 7; from
/// 6-6, first to 8)
pub fn map_over(left: &Value, right: &Value, win: &Value) -> Result<bool, PyErr> {
    let (left, right, win) = (int_or(left, 0)?, int_or(right, 0)?, int_or(win, WIN)?);
    let (hi, lo) = (left.max(right), left.min(right));
    // (overtime: first to 8, 3 rounds at most)
    Ok(if lo < win - 1 { hi >= win } else { hi >= win + 1 })
}

/// `map_over` with plain numbers.
pub fn map_over_n(left: i64, right: i64, win: i64) -> bool {
    map_over(&json!(left), &json!(right), &json!(win)).unwrap()
}

fn translate(t: &str, table: &[(char, char)]) -> String {
    t.chars().map(|c| table.iter().find(|(a, _)| *a == c).map_or(c, |(_, b)| *b)).collect()
}

/// `int()` of a run of (possibly non-ASCII) decimal digits.
fn digits_value(s: &str) -> Option<i64> {
    let mut n: i64 = 0;
    for c in s.chars() {
        let d = c.to_digit(10).or_else(|| unicode_digit(c))?;
        n = n.checked_mul(10)?.checked_add(d as i64)?;
    }
    Some(n)
}

/// The value of a Unicode decimal digit (Nd): the common blocks, each a run
/// of ten from its zero.
fn unicode_digit(c: char) -> Option<u32> {
    const ZEROS: [u32; 24] = [
        0x0660, 0x06F0, 0x07C0, 0x0966, 0x09E6, 0x0A66, 0x0AE6, 0x0B66, 0x0BE6, 0x0C66, 0x0CE6, 0x0D66, 0x0DE6, 0x0E50, 0x0ED0, 0x0F20, 0x1040,
        0x17E0, 0x1810, 0xFF10, 0x1946, 0x19D0, 0x1B50, 0xA620,
    ];
    let u = c as u32;
    ZEROS.iter().find(|&&z| u >= z && u < z + 10).map(|z| u - z)
}

/// `parse_score(text)`: '4' -> 4; misread letters for digits; None when it
/// isn't a score.
pub fn parse_score(text: &str) -> Option<i64> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\A[^\dA-Z]*(\d{1,2})[^\dA-Z]*\z").unwrap());
    const T: [(char, char); 11] =
        [('O', '0'), ('D', '0'), ('Q', '0'), ('I', '1'), ('L', '1'), ('|', '1'), ('S', '5'), ('Z', '2'), ('B', '8'), ('G', '6'), ('T', '7')];
    let t = translate(&py_upper(text.trim()), &T);
    let m = re.captures(&t)?;
    let n = digits_value(&m[1])?;
    if n <= 20 {
        Some(n)
    } else {
        None
    }
}

/// Python's `str.upper()` (and `strip()` of Unicode spaces happens before).
fn py_upper(t: &str) -> String {
    t.to_uppercase()
}

/// `parse_timer(text)`: '1:19' / '0:07' / '45' / '1 19' -> '1:19', '0:07',
/// '0:45'; '' when it isn't a time.
pub fn parse_timer(text: &str) -> String {
    static RES: OnceLock<[Regex; 4]> = OnceLock::new();
    let [ws, a, b, c] = RES.get_or_init(|| {
        [
            Regex::new(r"\s+").unwrap(),
            Regex::new(r"\A\D*([0-3])\s?[: ]\s?([0-5]\d)\D*\z").unwrap(),
            Regex::new(r"\A\D*([0-3])([0-5]\d)\D*\z").unwrap(),
            Regex::new(r"\A\D*([0-5]?\d)\D*\z").unwrap(),
        ]
    });
    const T: [(char, char); 10] = [('O', '0'), ('D', '0'), ('I', '1'), ('L', '1'), ('|', '1'), ('S', '5'), (';', ':'), ('.', ':'), (',', ':'), ('\'', ':')];
    let t = translate(&py_upper(text.trim()), &T);
    let t = ws.replace_all(&t, " ").into_owned();
    if let Some(m) = a.captures(&t).or_else(|| b.captures(&t)) {
        return format!("{}:{}", digits_value(&m[1]).unwrap_or(0), &m[2]);
    }
    if let Some(m) = c.captures(&t) {
        return format!("0:{:02}", digits_value(&m[1]).unwrap_or(0));
    }
    String::new()
}

/// `ScoreKeeper`: a team's rounds won, as read: a change counts once read
/// twice in a row, and only one round up (or back to 0, a new map).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScoreKeeper {
    pub value: Option<i64>,
    cand: Option<i64>,
}

impl ScoreKeeper {
    pub fn new() -> ScoreKeeper {
        ScoreKeeper::default()
    }

    pub fn feed(&mut self, n: Option<i64>) -> Option<i64> {
        let Some(n) = n else { return self.value };
        if self.value.is_none() || Some(n) == self.value {
            if self.value.is_none() && Some(n) == self.cand {
                self.value = Some(n);
            }
            self.cand = if self.value.is_none() { Some(n) } else { None };
            return self.value;
        }
        let v = self.value.unwrap();
        if Some(n) == self.cand && (n == v + 1 || n == 0) {
            self.value = Some(n);
            self.cand = None;
        } else {
            self.cand = Some(n);
        }
        self.value
    }

    pub fn set(&mut self, n: Option<i64>) {
        self.value = n;
        self.cand = None;
    }
}

/// The demo's players (`Reader._demo`).
pub const DEMO_NAMES: [&str; 10] = ["Rexen", "Spoit", "Canadian", "Ambi", "Surf", "P9", "Guardz", "hashom-7", "jlaD", "Tr1ixd"];

struct Inner {
    status: String,
    left: ScoreKeeper,
    right: ScoreKeeper,
    timer: String,
    timer_at: f64,
    spectated: String,
    raw: Map<String, Value>,
    read_at: f64,
    spec_cand: String,
    demo_at: f64,
}

/// A new score was read: (left, right).
pub type OnScore = Box<dyn Fn(i64, i64) + Send + Sync>;

/// `Reader`: reads the spectator HUD from the scanner's latest picture.
/// info() -> what it read.
pub struct Reader {
    inner: Mutex<Inner>,
    ocr: Mutex<(bool, Option<OcrRef>)>,
    /// `on_score`: (left, right) -> None: a new score was read.
    pub on_score: Mutex<Option<OnScore>>,
    log: Arc<Log>,
}

impl Reader {
    pub fn new(log: Arc<Log>) -> Reader {
        Reader {
            inner: Mutex::new(Inner {
                status: "Starting".into(),
                left: ScoreKeeper::new(),
                right: ScoreKeeper::new(),
                timer: String::new(),
                timer_at: 0.0,
                spectated: String::new(),
                raw: Map::new(),
                read_at: 0.0,
                spec_cand: String::new(),
                demo_at: 0.0,
            }),
            ocr: Mutex::new((false, None)),
            on_score: Mutex::new(None),
            log,
        }
    }

    /// A reader with this text recognition (tests, the parity harness).
    pub fn with_ocr(log: Arc<Log>, ocr: Option<OcrRef>) -> Reader {
        let r = Reader::new(log);
        *r.ocr.lock() = (true, ocr);
        r
    }

    /// `available()`: Windows' text recognition, made the first time it's asked for.
    pub fn available(&self) -> bool {
        let mut o = self.ocr.lock();
        if !o.0 {
            o.0 = true;
            match make_ocr() {
                Ok(ocr) => {
                    o.1 = Some(ocr);
                    self.inner.lock().status = "Ready".into();
                }
                Err(e) => {
                    o.1 = None;
                    self.inner.lock().status = format!("Text recognition unavailable: {}", e);
                    self.log.warn(format!("The spectator HUD can't be read on this PC ({})", e));
                }
            }
        }
        o.1.is_some()
    }

    /// The text recognition, once `available()`.
    pub fn ocr(&self) -> Option<OcrRef> {
        self.ocr.lock().1.clone()
    }

    pub fn status(&self) -> String {
        self.inner.lock().status.clone()
    }

    pub fn set_status(&self, s: impl Into<String>) {
        self.inner.lock().status = s.into();
    }

    /// `info()`.
    pub fn info(&self) -> Value {
        let i = self.inner.lock();
        let t = now();
        let fresh = t - i.timer_at < 1.5;
        let age = if i.read_at != 0.0 { json!(crate::py_round1(t - i.read_at)) } else { Value::Null };
        json!({"status": i.status, "left": i.left.value, "right": i.right.value,
            "timer": if fresh { i.timer.as_str() } else { "" }, "spectated": i.spectated, "raw": i.raw, "age": age})
    }

    /// The reader's working state (the parity harness): `_spec_cand`, each
    /// ScoreKeeper's `[value, _cand]` and `timer` (however old).
    pub fn working(&self) -> (String, [[Option<i64>; 2]; 2], String) {
        let i = self.inner.lock();
        (i.spec_cand.clone(), [[i.left.value, i.left.cand], [i.right.value, i.right.cand]], i.timer.clone())
    }

    /// The scores read now (left, right).
    pub fn scores(&self) -> (Option<i64>, Option<i64>) {
        let i = self.inner.lock();
        (i.left.value, i.right.value)
    }

    /// `reset(left, right)`: the scores as set by hand (a new map, or a correction).
    pub fn reset(&self, left: Option<i64>, right: Option<i64>) {
        let mut i = self.inner.lock();
        i.left.set(left);
        i.right.set(right);
    }

    /// `_demo_at = 0.0` (the demo starts again).
    pub fn restart_demo(&self) {
        self.inner.lock().demo_at = 0.0;
    }

    /// `_text(frame, box)`: one box's words, left to right.
    pub fn text(frame: &Image, b: Option<&Value>, ocr: &dyn Ocr) -> Result<String, PyErr> {
        let Some(b) = b.filter(|b| truthy(b)) else { return Ok(String::new()) };
        if !b.get("enabled").map_or(true, truthy) {
            return Ok(String::new());
        }
        let n = |k: &str| -> Result<i64, PyErr> { py::to_int(py::item(b, k)?) };
        let cell = crop(frame, n("x")?, n("y")?, n("w")?, n("h")?);
        let words = ocr.words(&ink3(&cell)).map_err(|e| PyErr::new("OSError", e.to_string()))?;
        Ok(joined(words))
    }

    /// `read(frame, r)`: every box read now.
    pub fn read(&self, frame: &Image, r: &Value, ocr: &dyn Ocr) -> Result<(), PyErr> {
        let raw = Self::read_raw(frame, r, ocr)?;
        self.take(raw, Some(r));
        Ok(())
    }

    /// The text per box (`read`'s first half).
    pub fn read_raw(frame: &Image, r: &Value, ocr: &dyn Ocr) -> Result<Map<String, Value>, PyErr> {
        let mut raw = Map::new();
        for k in ["score_left", "score_right", "timer"] {
            raw.insert(k.into(), json!(Self::text(frame, r.get(k), ocr)?));
        }
        if r.get("names").map_or(true, truthy) {
            raw.insert("spectated".into(), json!(Self::text(frame, r.get("spectated"), ocr)?));
        }
        Ok(raw)
    }

    /// `take(raw, r)`: what was read (text per box) into the reading.
    pub fn take(&self, raw: Map<String, Value>, r: Option<&Value>) {
        let empty = json!({});
        let r = r.filter(|r| truthy(r)).unwrap_or(&empty);
        let s = |k: &str| -> String {
            match raw.get(k) {
                Some(v) if truthy(v) => py_str(v),
                _ => String::new(),
            }
        };
        let (before, after) = {
            let mut i = self.inner.lock();
            let before = (i.left.value, i.right.value);
            if r.get("scores").map_or(true, truthy) {
                i.left.feed(parse_score(&s("score_left")));
                i.right.feed(parse_score(&s("score_right")));
            }
            let t = parse_timer(&s("timer"));
            if !t.is_empty() {
                i.timer = t;
                i.timer_at = now();
            }
            let name = clean_name(&s("spectated"));
            if !name.is_empty() && name == i.spec_cand {
                i.spectated = name.clone();
            }
            i.spec_cand = name;
            i.raw = raw;
            i.status = "Reading".into();
            i.read_at = now();
            (before, (i.left.value, i.right.value))
        };
        if after != before {
            if let (Some(l), Some(r)) = after {
                if let Some(f) = &*self.on_score.lock() {
                    f(l, r);
                }
            }
        }
    }

    /// `_demo(scanner)`: a made-up match.
    pub fn demo(&self) {
        let t_now = now();
        let start = {
            let mut i = self.inner.lock();
            if i.demo_at == 0.0 {
                i.demo_at = t_now;
            }
            i.demo_at
        };
        let raw = demo_raw(t_now - start);
        self.take(raw, Some(&json!({"scores": true})));
        self.set_status("Demo match");
    }
}

/// What the demo "reads" `t` seconds in.
pub fn demo_raw(t: f64) -> Map<String, Value> {
    let rnd = ((t / 40.0).floor() as i64).rem_euclid(12);
    let into = t.rem_euclid(40.0);
    let left = (0..rnd).filter(|k| k % 3 != 1).count() as i64;
    let right = rnd - left;
    let secs = (180 - (into * 4.5) as i64).max(0);
    let name = DEMO_NAMES[((t / 6.0).floor() as i64).rem_euclid(DEMO_NAMES.len() as i64) as usize];
    let mut raw = Map::new();
    raw.insert("score_left".into(), json!(left.to_string()));
    raw.insert("score_right".into(), json!(right.to_string()));
    raw.insert("timer".into(), json!(format!("{}:{:02}", secs / 60, secs % 60)));
    raw.insert("spectated".into(), json!(name));
    raw
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeper() {
        let mut k = ScoreKeeper::new();
        assert_eq!(k.feed(Some(3)), None);
        assert_eq!(k.feed(Some(3)), Some(3));
        assert_eq!(k.feed(Some(5)), Some(3));
        assert_eq!(k.feed(Some(5)), Some(3)); // (not one up)
        assert_eq!(k.feed(Some(4)), Some(3));
        assert_eq!(k.feed(Some(4)), Some(4));
        assert_eq!(k.feed(Some(0)), Some(4));
        assert_eq!(k.feed(None), Some(4));
        assert_eq!(k.feed(Some(0)), Some(0));
    }

    #[test]
    fn timers() {
        assert_eq!(parse_timer("1 19"), "1:19");
        assert_eq!(parse_timer("I:O7"), "1:07");
        assert_eq!(parse_timer("119"), "1:19");
        assert_eq!(parse_timer("abc"), "");
        assert_eq!(parse_score("1O"), Some(10));
        assert_eq!(parse_score("21"), None);
        assert_eq!(parse_score("ß"), None); // ("SS" -> 55)
    }
}
