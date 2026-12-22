//! Port of apps/codhud/codhud/postgame.py: the post-game stats, read off
//! Call of Duty's end-of-game scoreboard (the CDL one: both teams' tables,
//! KILLS/DEATHS, ASSISTS, NON-TRADED KILLS, HIGHEST STREAK, DAMAGE, then the
//! mode's own columns).
//!
//! The screen is found by its layout: under each team's name a coloured line
//! right across the table (the team's colour), and grey lines down the table
//! between the names, the first columns and the mode's columns. The numbers
//! are read by matching each character against the game's own digits (in
//! glyphs.rs, cut from a real screenshot): no text recognition needed. The
//! names (players' and teams') are read with Windows' text recognition when
//! it's there; without it the players are named from the in-game
//! scoreboards, in order.
//!
//! The arithmetic is numpy's, step for step (float32 where the Python's
//! arrays are float32, numpy's summation order), so every reading is the
//! Python's: see tools/parity_dump.py and examples/parity.rs.

use crate::glyphs::{self, H as GH, W as GW};
use crate::names::{clean_name, ink, joined, same_player, OcrRef};
use crate::py::{repr_str, PyErr};
use parking_lot::Mutex;
use scc_core::log::Log;
use scc_core::util::{get, now, s};
use scc_valreader::np::{mean_f32, sum_f64};
use scc_valreader::ocr::Ocr;
use scc_valreader::pil::{Filter, Image, Mode};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// The coloured line under a team's name spans this.
pub const TABLE_X: (usize, usize) = (200, 1820);
/// The grey lines down the table.
pub const DIVIDERS: [usize; 3] = [257, 670, 1213];
/// First row's middle below the line, between rows, rows per team.
pub const ROW_DY: i64 = 34;
pub const ROW_STEP: i64 = 60;
pub const ROWS: i64 = 4;
pub const ROW_H: i64 = 40;
/// Each number's column: (field, left, right).
pub const COLUMNS: [(&str, usize, usize); 5] = [("kd", 676, 772), ("assists", 782, 876), ("ntk", 888, 982), ("streak", 994, 1088), ("damage", 1100, 1194)];
/// The player's name (after the number in front of it).
pub const NAME_X: (i64, i64) = (322, 664);
/// The team's name: x from, x to, y from/to the line.
pub const TEAM_NAME: (i64, i64, i64, i64) = (196, 664, -46, -6);
pub const STATS: [&str; 6] = ["kills", "deaths", "assists", "damage", "ntk", "streak"];
/// Seconds between looks for the screen.
pub const READ_EVERY: f64 = 1.0;
/// Seconds of the caster HUD back up (the next game) before the stats stop going out.
pub const STALE_AFTER: f64 = 60.0;
/// How unlike the game's characters a piece can be and still count.
pub const LIMIT: f64 = 0.25;
/// A character this much closer to one of the game's than to any other is surely it.
pub const MARGIN_OK: f64 = 0.05;
pub const NUMBERS: [&str; 6] = ["kills", "deaths", "assists", "damage", "ntk", "streak"];
pub const NEEDED: [&str; 4] = ["kills", "deaths", "assists", "damage"];

/// `SAMPLE`: a real end-of-game scoreboard (Hardpoint).
pub fn sample(web: &std::path::Path) -> PathBuf {
    web.join("assets").join("demo").join("postgame.png")
}

// --- finding the screen ------------------------------------------------------------

/// `find_lines(frame)`: the tops of the coloured lines under the teams'
/// names (y, top to bottom), where the grey lines run down the table below them.
pub fn find_lines(frame: &Image) -> Vec<usize> {
    let (w, h) = frame.size();
    let px = |x: usize, y: usize, c: usize| frame.data[(y * w + x) * 3 + c] as f64;
    // band = f[:, 200:1820:4]; mean / std down each row of it (axis 1)
    let xs: Vec<usize> = (TABLE_X.0..TABLE_X.1.min(w)).step_by(4).collect();
    let n = xs.len() as f64;
    let mut mean = vec![[0f64; 3]; h];
    let mut flat = vec![false; h];
    for y in 0..h {
        let mut m = [0f64; 3];
        for c in 0..3 {
            let mut s = 0f64;
            for &x in &xs {
                s += px(x, y, c);
            }
            m[c] = s / n;
        }
        let mut sd = [0f64; 3];
        for c in 0..3 {
            let mut s = 0f64;
            for &x in &xs {
                let d = px(x, y, c) - m[c];
                s += d * d;
            }
            sd[c] = (s / n).sqrt();
        }
        mean[y] = m;
        flat[y] = sd.iter().cloned().fold(f64::NEG_INFINITY, f64::max) < 14.0;
    }
    let diff = |a: &[f64; 3], b: &[f64; 3]| (0..3).map(|c| (a[c] - b[c]).abs()).fold(f64::NEG_INFINITY, f64::max);
    let mut out = Vec::new();
    let mut y = 20usize;
    while (y as i64) < h as i64 - 260 {
        if flat[y] && flat[y + 1] && diff(&mean[y], &mean[y - 6]) > 45.0 && diff(&mean[y + 1], &mean[y + 8]) > 45.0 && dividers(frame, y) {
            out.push(y);
            y += (ROW_STEP * ROWS) as usize;
        } else {
            y += 1;
        }
    }
    out
}

/// `_dividers(f, y)`: the grey lines down the table under a line at y.
fn dividers(frame: &Image, y: usize) -> bool {
    let (w, h) = frame.size();
    let y0 = y + 12;
    let y1 = (y + 12 + (ROW_STEP * ROWS - 30) as usize).min(h);
    let nrows = y1.saturating_sub(y0);
    if nrows == 0 {
        return false;
    }
    // rows = f[...].mean(axis=2): (r + g + b) / 3 as float64
    let row = |yy: usize, x: usize| {
        let i = (yy * w + x) * 3;
        (frame.data[i] as f64 + frame.data[i + 1] as f64 + frame.data[i + 2] as f64) / 3.0
    };
    for &d in &DIVIDERS {
        // rows[:, d-4:d+5].mean(axis=0).argmax(): summed down (row by row)
        let mut best = (f64::NEG_INFINITY, 0usize);
        for j in 0..9 {
            let mut s = 0f64;
            for yy in y0..y1 {
                s += row(yy, d - 4 + j);
            }
            let m = s / nrows as f64;
            if m > best.0 {
                best = (m, j);
            }
        }
        let x = d - 4 + best.1;
        let line: Vec<f64> = (y0..y1).map(|yy| row(yy, x)).collect();
        let mut hits = 0usize;
        for (k, yy) in (y0..y1).enumerate() {
            let side = (row(yy, x - 5) + row(yy, x + 5)) / 2.0;
            if line[k] - side > 25.0 {
                hits += 1;
            }
        }
        let frac = hits as f64 / nrows as f64;
        let mean = sum_f64(&line) / nrows as f64;
        let sq: Vec<f64> = line.iter().map(|v| (v - mean) * (v - mean)).collect();
        let std = (sum_f64(&sq) / nrows as f64).sqrt();
        if !(frac > 0.85 && std < 12.0) {
            return false;
        }
    }
    true
}

pub fn is_postgame(frame: Option<&Image>) -> bool {
    frame.map(|f| find_lines(f).len() >= 2).unwrap_or(false)
}

// --- reading the numbers ------------------------------------------------------------

/// A cell as float32 grey (`_gray`: the mean of r, g, b in float32).
#[derive(Clone)]
pub struct Gray {
    pub w: usize,
    pub h: usize,
    pub g: Vec<f32>,
}

impl Gray {
    /// `frame[y0:y1, x0:x1]` (numpy's slice: clipped to the picture) as grey.
    pub fn of(frame: &Image, x0: i64, y0: i64, x1: i64, y1: i64) -> Gray {
        let (w, h) = (frame.width as i64, frame.height as i64);
        let cl = |v: i64, n: i64| if v < 0 { (v + n).max(0) } else { v.min(n) };
        let (x0, x1, y0, y1) = (cl(x0, w), cl(x1, w), cl(y0, h), cl(y1, h));
        let (cw, ch) = ((x1 - x0).max(0) as usize, (y1 - y0).max(0) as usize);
        let mut g = Vec::with_capacity(cw * ch);
        let fw = frame.width;
        let ch_n = frame.channels();
        for y in y0 as usize..(y0 as usize + ch) {
            for x in x0 as usize..(x0 as usize + cw) {
                let i = (y * fw + x) * ch_n;
                let s = 0.0f32 + frame.data[i] as f32 + frame.data[i + 1] as f32 + frame.data[i + 2] as f32;
                g.push(s / 3.0f32);
            }
        }
        Gray { w: cw, h: ch, g }
    }

    fn at(&self, x: usize, y: usize) -> f32 {
        self.g[y * self.w + x]
    }

    /// `float(np.median(g))`.
    pub fn median(&self) -> f64 {
        let mut v = self.g.clone();
        let n = v.len();
        if n == 0 {
            return f64::NAN;
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        if n % 2 == 1 {
            v[n / 2] as f64
        } else {
            ((0.0f32 + v[n / 2 - 1] + v[n / 2]) / 2.0f32) as f64
        }
    }

    pub fn max(&self) -> f64 {
        self.g.iter().cloned().fold(f32::NEG_INFINITY, f32::max) as f64
    }
}

/// `_ink(cell)`: light text on the table's dark background: where it's ink,
/// with the grey and its background.
pub struct Ink {
    pub w: usize,
    pub h: usize,
    pub on: Vec<bool>,
    pub bg: f64,
}

impl Ink {
    pub fn of(g: &Gray) -> Ink {
        let bg = g.median();
        let thr = 45.0f64.max((g.max() - bg) * 0.4) as f32;
        let bgf = bg as f32;
        let on = g.g.iter().map(|&v| (v - bgf) > thr).collect();
        Ink { w: g.w, h: g.h, on, bg }
    }
    fn at(&self, x: usize, y: usize) -> bool {
        self.on[y * self.w + x]
    }
    /// ink[:, x0:x1].sum()
    fn count(&self, x0: usize, x1: usize) -> usize {
        let mut n = 0;
        for y in 0..self.h {
            for x in x0..x1.min(self.w) {
                n += self.at(x, y) as usize;
            }
        }
        n
    }
    /// ink[:, x].sum()
    fn col(&self, x: usize) -> usize {
        (0..self.h).filter(|&y| self.at(x, y)).count()
    }
}

pub type Seg = (usize, usize, usize, usize);

/// `segments(cell)`: the pieces of text in a cell: [(x0, x1, y0, y1)], left
/// to right (a piece can be two characters run together in a scaled picture).
pub fn segments(ink: &Ink) -> Vec<Seg> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for x in 0..=ink.w {
        let c = if x < ink.w { ink.col(x) } else { 0 };
        if c > 0 && start.is_none() {
            start = Some(x);
        } else if c == 0 {
            if let Some(st) = start {
                if ink.count(st, x) >= 4 {
                    out.push(bbox(ink, st, x));
                }
                start = None;
            }
        }
    }
    out
}

/// `_box(ink, x0, x1)`.
fn bbox(ink: &Ink, x0: usize, x1: usize) -> Seg {
    let ys: Vec<usize> = (0..ink.h).filter(|&y| (x0..x1.min(ink.w)).any(|x| ink.at(x, y))).collect();
    match (ys.first(), ys.last()) {
        (Some(&a), Some(&b)) => (x0, x1, a, b + 1),
        _ => (x0, x1, 0, 0),
    }
}

/// `glyph(cell, seg)`: a character cut out and scaled to the templates'
/// size (0..1 ink, float32).
pub fn glyph(g: &Gray, ink: &Ink, seg: Seg) -> Vec<f32> {
    let (x0, x1, y0, y1) = seg;
    let bg = ink.bg;
    let mut top = f32::NEG_INFINITY;
    for y in y0..y1 {
        for x in x0..x1 {
            top = top.max(g.at(x, y));
        }
    }
    let top = top as f64 - bg;
    let div = 60.0f64.max(top * 0.65) as f32;
    let bgf = bg as f32;
    let (pw, ph) = (x1 - x0, y1 - y0);
    let mut piece = Vec::with_capacity(pw * ph);
    for y in y0..y1 {
        for x in x0..x1 {
            let v = ((g.at(x, y) - bgf) / div).clamp(0.0, 1.0);
            piece.push((v * 255.0f32) as u8);
        }
    }
    let img = Image::from_raw(Mode::L, pw, ph, piece).resize(GW, GH, Filter::Bilinear);
    img.data.iter().map(|&v| v as f32 / 255.0f32).collect()
}

/// `match(cell, seg, height)`: (character, distance, margin): the template
/// it looks most like, and how much further off the next most like
/// character is (a small margin: it could be either).
pub fn match_seg(g: &Gray, ink: &Ink, seg: Seg, height: usize) -> (Option<char>, f64, f64) {
    let (x0, x1, y0, y1) = seg;
    if y1 < y0 + 2 {
        return (None, 9.0, 0.0);
    }
    let gl = glyph(g, ink, seg);
    let aspect = (x1 - x0) as f64 / 1usize.max(y1 - y0) as f64;
    let tall = (y1 - y0) as f64 / 1usize.max(height) as f64;
    let mut per: Vec<(char, f64)> = Vec::new();
    let mut diff = vec![0f32; GW * GH];
    for (ch, looks) in glyphs::glyphs() {
        let mut best = f64::INFINITY;
        for l in looks {
            for i in 0..GW * GH {
                diff[i] = (gl[i] - l.tmpl[i]).abs();
            }
            let d = mean_f32(&diff) as f64 + (aspect - l.aspect).abs() * 0.4 + (tall - l.tall).abs() * 0.6;
            if d < best {
                best = d;
            }
        }
        per.push((*ch, best));
    }
    // sorted(per.items(), key=value): stable
    per.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    (Some(per[0].0), per[0].1, per[1].1 - per[0].1)
}

/// `split(cell, seg, height, ink)`: a piece read as one or more characters:
/// (text, worst distance, smallest margin). Two characters run together are
/// cut where the ink is thinnest.
pub fn split(g: &Gray, ink: &Ink, seg: Seg, height: usize) -> (String, f64, f64) {
    let (ch, d, margin) = match_seg(g, ink, seg, height);
    let (x0, x1) = (seg.0, seg.1);
    let one = || (ch.map(|c| c.to_string()).unwrap_or_default(), d, margin);
    if d <= LIMIT || ((x1 - x0) as f64) < height as f64 * 0.6 {
        return one();
    }
    let cols: Vec<usize> = (x0..x1).map(|x| ink.col(x)).collect();
    let cmax = *cols.iter().max().unwrap_or(&0) as f64;
    let thin = 1f64.max(cmax * 0.35);
    let mut cuts = vec![x0];
    for i in 2..cols.len().saturating_sub(1) {
        if cols[i] as f64 <= thin {
            cuts.push(x0 + i);
        }
    }
    cuts.push(x1);
    let mut best: HashMap<usize, (String, f64, f64)> = HashMap::new();
    best.insert(0, (String::new(), 0.0, 9.0));
    let hf = height as f64;
    for j in 1..cuts.len() {
        for i in 0..j {
            let span = (cuts[j] - cuts[i]) as f64;
            if !best.contains_key(&i) || !(hf * 0.15 <= span && span <= hf * 0.9) {
                continue;
            }
            let (c, dd, mm) = match_seg(g, ink, bbox(ink, cuts[i], cuts[j]), height);
            if dd > LIMIT {
                continue;
            }
            let (text, worst, low) = best[&i].clone();
            let mut t = text;
            if let Some(c) = c {
                t.push(c);
            }
            let cand = (t, worst.max(dd), low.min(mm));
            let better = match best.get(&j) {
                None => true,
                Some(b) => {
                    let (la, lb) = (cand.0.chars().count(), b.0.chars().count());
                    la < lb || (la == lb && cand.1 < b.1)
                }
            };
            if better {
                best.insert(j, cand);
            }
        }
    }
    best.remove(&(cuts.len() - 1)).unwrap_or_else(one)
}

/// `read_cell(cell)`: the number(s) in a cell as text ("17/10") and how sure
/// (0..1): ("", 1) for an empty cell, (None, 0) when a character doesn't
/// look like any of the game's.
pub fn read_cell(g: &Gray) -> (Option<String>, f64) {
    let ink = Ink::of(g);
    let segs = segments(&ink);
    if segs.is_empty() {
        return (Some(String::new()), 1.0);
    }
    let height = segs.iter().map(|s| s.3 - s.2).max().unwrap();
    let mut out = String::new();
    let mut sure = 1.0f64;
    for s in segs {
        if ((s.3 - s.2) as f64) < height as f64 * 0.3 {
            continue; // (a speck)
        }
        let (text, d, margin) = split(g, &ink, s, height);
        if d > LIMIT {
            return (None, 0.0);
        }
        out.push_str(&text);
        sure = sure.min(0.05f64.max(1.0 - d / LIMIT) * 1.0f64.min(0.15f64.max(margin / MARGIN_OK)));
    }
    (Some(out), sure)
}

/// `read_text(cell)`.
pub fn read_text(g: &Gray) -> Option<String> {
    read_cell(g).0
}

/// `number(text)`.
pub fn number(text: &Option<String>) -> Option<i64> {
    match text {
        Some(t) if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) => t.parse().ok(),
        _ => None,
    }
}

fn opt(v: Option<i64>) -> Value {
    v.map(|x| json!(x)).unwrap_or(Value::Null)
}

fn opt_repr(t: &Option<String>) -> String {
    t.as_ref().map(|x| repr_str(x)).unwrap_or_else(|| "None".into())
}

/// `read_row(frame, y)`: a player's numbers on the row whose middle is at
/// y: {"kills", ..., "sure": {field: 0..1}}, None for an empty row, or with
/// "error" when one doesn't read (the numbers that did read are kept).
pub fn read_row(frame: &Image, y: i64) -> Option<Map<String, Value>> {
    let (top, bottom) = (y - ROW_H / 2, y + ROW_H / 2);
    let mut texts: Vec<(&str, Option<String>)> = Vec::new();
    let mut sure: HashMap<&str, f64> = HashMap::new();
    for (field, x0, x1) in COLUMNS {
        let (t, s) = read_cell(&Gray::of(frame, x0 as i64, top, x1 as i64, bottom));
        texts.push((field, t));
        sure.insert(field, s);
    }
    if !texts.iter().any(|(_, t)| t.as_deref().map(|x| !x.is_empty()).unwrap_or(false)) {
        return None;
    }
    let text = |k: &str| texts.iter().find(|(f, _)| *f == k).unwrap().1.clone();
    let kd = text("kd").unwrap_or_default();
    let re = regex::Regex::new(r"^(\d+)/(\d+)$").unwrap();
    let (kills, deaths) = match re.captures(&kd) {
        Some(c) => (c[1].parse::<i64>().ok(), c[2].parse::<i64>().ok()),
        None => (None, None),
    };
    let mut vals: Vec<(&str, Option<i64>)> = vec![("kills", kills), ("deaths", deaths)];
    for k in ["assists", "ntk", "streak", "damage"] {
        vals.push((k, number(&text(k))));
    }
    let val = |vals: &Vec<(&str, Option<i64>)>, k: &str| vals.iter().find(|(f, _)| *f == k).unwrap().1;
    let mut sure_row: Vec<(&str, f64)> = vec![("kills", sure["kd"]), ("deaths", sure["kd"])];
    for k in ["assists", "ntk", "streak", "damage"] {
        sure_row.push((k, sure[k]));
    }
    for k in NUMBERS {
        if val(&vals, k).is_none() {
            sure_row.iter_mut().find(|(f, _)| *f == k).unwrap().1 = 0.0;
        }
    }
    // The game's own rules: no more non-traded kills, nor a longer streak, than kills.
    for k in ["ntk", "streak"] {
        if let (Some(v), Some(kl)) = (val(&vals, k), val(&vals, "kills")) {
            if v > kl {
                for f in [k, "kills"] {
                    sure_row.iter_mut().find(|(x, _)| *x == f).unwrap().1 *= 0.3;
                }
            }
        }
    }
    let mut row = Map::new();
    for (k, v) in &vals {
        row.insert(k.to_string(), opt(*v));
    }
    row.insert("sure".into(), Value::Object(sure_row.iter().map(|(k, v)| (k.to_string(), json!(v))).collect()));
    let bad: Vec<&str> = NEEDED.iter().copied().filter(|k| val(&vals, k).is_none()).collect();
    if !bad.is_empty() {
        let shown: Vec<String> = texts.iter().map(|(k, t)| format!("{}: {}", repr_str(k), opt_repr(t))).collect();
        row.insert("error".into(), json!(format!("couldn't read {} ({{{}}})", bad.join(", "), shown.join(", "))));
    }
    Some(row)
}

fn int_of(p: &Value, k: &str) -> Option<i64> {
    p.get(k).and_then(Value::as_i64)
}

/// Python's repr of a reading's number (an int or None).
fn repr_num(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::String(s) => repr_str(s),
        other => scc_core::pyjson::py_str(other),
    }
}

/// `problems(got)`: everything that doesn't add up in a reading: [(why,
/// cells)] where cells are the (team, row, field) that could be the
/// misread one.
///
/// Every kill on one team is a death on the other (deaths can also be falls
/// and suicides), so a team's kills are never more than the other team's
/// deaths; a player never has more non-traded kills, nor a longer streak,
/// than kills.
pub fn problems(got: &Value) -> Vec<(String, Vec<(usize, usize, &'static str)>)> {
    let empty = vec![];
    let teams = got.get("teams").and_then(Value::as_array).unwrap_or(&empty);
    let mut out = Vec::new();
    for (t, team) in teams.iter().enumerate() {
        let players = team.get("players").and_then(Value::as_array).unwrap_or(&empty);
        for (r, p) in players.iter().enumerate() {
            for k in ["ntk", "streak"] {
                if let (Some(v), Some(kl)) = (int_of(p, k), int_of(p, "kills")) {
                    if v > kl {
                        let name = s(get(p, "name"));
                        out.push((
                            format!(
                                "{}'s {} ({}) are more than their kills ({})",
                                if name.is_empty() { "a player".to_string() } else { name },
                                if k == "ntk" { "non-traded kills" } else { "streak" },
                                v,
                                kl
                            ),
                            vec![(t, r, k), (t, r, "kills")],
                        ));
                    }
                }
            }
            let big = |k: &str, lim: i64| int_of(p, k).unwrap_or(0) > lim;
            if big("kills", 150) || big("deaths", 150) || big("damage", 40000) {
                let shown: Vec<String> = NUMBERS.iter().map(|k| format!("{}: {}", repr_str(k), repr_num(get(p, k)))).collect();
                out.push((
                    format!("a number too big to be right ({{{}}})", shown.join(", ")),
                    vec![(t, r, "kills"), (t, r, "deaths"), (t, r, "damage")],
                ));
            }
        }
    }
    let has = |t: &Value| t.get("players").and_then(Value::as_array).map(|a| !a.is_empty()).unwrap_or(false);
    if teams.len() == 2 && teams.iter().all(has) {
        let total = |t: &Value, k: &str| -> i64 { t["players"].as_array().unwrap().iter().map(|p| int_of(p, k).unwrap_or(0)).sum() };
        for (a, b, which) in [(0usize, 1usize, "top"), (1, 0, "bottom")] {
            if total(&teams[a], "kills") > total(&teams[b], "deaths") {
                let na = teams[a]["players"].as_array().unwrap().len();
                let nb = teams[b]["players"].as_array().unwrap().len();
                let mut cells: Vec<(usize, usize, &'static str)> = (0..na).map(|r| (a, r, "kills")).collect();
                cells.extend((0..nb).map(|r| (b, r, "deaths")));
                out.push((
                    format!(
                        "the {} team's kills ({}) are more than the other team's deaths ({}): a number's misread",
                        which,
                        total(&teams[a], "kills"),
                        total(&teams[b], "deaths")
                    ),
                    cells,
                ));
            }
        }
    }
    out
}

/// `check(got)`: why the reading doesn't add up, or None.
pub fn check(got: &Value) -> Option<String> {
    problems(got).into_iter().next().map(|p| p.0)
}

/// `ScoreboardSaver`: keeps the end-of-game scoreboards the reader saw (the
/// picture and what it read, or why not) in a folder, so every real one can
/// become a test.
pub struct ScoreboardSaver {
    pub folder: PathBuf,
    /// pictures kept (the oldest go first)
    pub keep: usize,
    /// seconds between saves of the same kind of reading
    pub every: f64,
    at: Mutex<HashMap<&'static str, f64>>,
    log: Arc<Log>,
}

impl ScoreboardSaver {
    pub const KEEP: usize = 200;
    pub const EVERY: f64 = 20.0;

    pub fn new(folder: PathBuf, log: Arc<Log>) -> ScoreboardSaver {
        ScoreboardSaver { folder, keep: Self::KEEP, every: Self::EVERY, at: Mutex::new(HashMap::new()), log }
    }

    pub fn forget(&self) {
        self.at.lock().clear();
    }

    pub fn save(&self, frame: &Image, got: Option<&Value>, error: Option<&str>) -> Option<PathBuf> {
        let kind = if error.is_some() { "error" } else { "read" };
        let t = now();
        {
            let mut at = self.at.lock();
            if t - at.get(kind).copied().unwrap_or(0.0) < self.every {
                return None;
            }
            at.insert(kind, t);
        }
        let r = (|| -> anyhow::Result<PathBuf> {
            std::fs::create_dir_all(&self.folder)?;
            let stamp = chrono::DateTime::from_timestamp(t as i64, 0)
                .map(|d| d.with_timezone(&chrono::Local).format("%Y%m%d-%H%M%S").to_string())
                .unwrap_or_default();
            let base = self.folder.join(format!(
                "{}-{:03}{}",
                stamp,
                ((t * 1000.0) as i64) % 1000,
                if error.is_some() { "-error" } else { "" }
            ));
            frame.convert(Mode::RGB).save_png(&PathBuf::from(format!("{}.png", base.display())))?;
            let body = json!({"read": got.cloned().unwrap_or(Value::Null), "error": error});
            std::fs::write(format!("{}.json", base.display()), scc_core::pyjson::dumps_indent(&body, 1))?;
            self.prune();
            Ok(base)
        })();
        match r {
            Ok(b) => Some(b),
            Err(e) => {
                self.log.warn(format!("Couldn't keep the scoreboard picture: {}", e));
                None
            }
        }
    }

    fn prune(&self) {
        let mut pics: Vec<String> = std::fs::read_dir(&self.folder)
            .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".png")).collect())
            .unwrap_or_default();
        pics.sort();
        if pics.len() > self.keep {
            for n in &pics[..pics.len() - self.keep] {
                for ext in [".png", ".json"] {
                    let _ = std::fs::remove_file(self.folder.join(format!("{}{}", &n[..n.len() - 4], ext)));
                }
            }
        }
    }
}

// --- reading the names --------------------------------------------------------------

/// `read_words(frame, box, ocr)`: text in a box (x0, y0, x1, y1) with
/// Windows' text recognition, words in order.
pub fn read_words(frame: &Image, b: (i64, i64, i64, i64), ocr: &dyn Ocr) -> Result<String, PyErr> {
    let (x0, y0, x1, y1) = b;
    let (w, h) = (frame.width as i64, frame.height as i64);
    let cl = |v: i64, n: i64| if v < 0 { (v + n).max(0) } else { v.min(n) };
    let (cx0, cx1, cy0, cy1) = (cl(x0, w), cl(x1, w), cl(y0, h), cl(y1, h));
    let cell = frame.crop(cx0, cy0, cx1.max(cx0), cy1.max(cy0));
    let words = |img: &Image| ocr.words(img).map_err(|e| PyErr::new("OSError", e.to_string()));
    let mut text = joined(words(&ink(&cell, 3, 90.0))?).trim().to_string();
    if text.is_empty() {
        // (a short name in a wide cell can go unread: again, cut to the text and bigger)
        let g = Gray::of(&cell, 0, 0, cell.width as i64, cell.height as i64);
        let med = g.median() as f32;
        let mut xs: Option<(usize, usize)> = None;
        for y in 0..g.h {
            for x in 0..g.w {
                if g.at(x, y) - med > 70.0f32 {
                    xs = Some(match xs {
                        None => (x, x),
                        Some((a, b)) => (a.min(x), b.max(x)),
                    });
                }
            }
        }
        if let Some((lo, hi)) = xs {
            let cx0 = lo.saturating_sub(10);
            let cx1 = cell.width.min(hi + 11);
            let part = cell.crop(cx0 as i64, 0, cx1 as i64, cell.height as i64);
            text = joined(words(&ink(&part, 4, 90.0))?).trim().to_string();
        }
    }
    Ok(text)
}

/// The players' rows and team names as read (`scan()`): None when the
/// screen isn't up.
pub fn scan(frame: &Image, ocr: Option<&dyn Ocr>, names: bool) -> Result<Option<Value>, PyErr> {
    let lines = find_lines(frame);
    if lines.len() < 2 {
        return Ok(None);
    }
    let mut teams = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let ws = regex::Regex::new(r"\s+").unwrap();
    for &line in lines.iter().take(2) {
        let line = line as i64;
        let mut name = String::new();
        if let (Some(o), true) = (ocr, names) {
            let (x0, x1, dy0, dy1) = TEAM_NAME;
            name = read_words(frame, (x0, 0.max(line + dy0), x1, line + dy1), o)?;
        }
        let mut players = Vec::new();
        for k in 0..ROWS {
            let y = line + ROW_DY + k * ROW_STEP;
            let Some(mut row) = read_row(frame, y) else { continue };
            if let Some(e) = row.remove("error") {
                errors.push(format!("{} team, row {}: {}", if teams.is_empty() { "top" } else { "bottom" }, k + 1, s(&e)));
            }
            let pname = match (ocr, names) {
                (Some(o), true) => clean_name(&read_words(frame, (NAME_X.0, y - ROW_H / 2, NAME_X.1, y + ROW_H / 2), o)?),
                _ => String::new(),
            };
            row.insert("name".into(), json!(pname));
            row.insert("row".into(), json!(k));
            players.push(Value::Object(row));
        }
        teams.push(json!({"name": ws.replace_all(&name, " ").to_string(), "players": players}));
    }
    if !teams.iter().any(|t| !t["players"].as_array().unwrap().is_empty()) {
        errors.push("no players' numbers on the scoreboard".into());
    }
    Ok(Some(json!({"teams": teams, "errors": errors})))
}

/// `read(frame, ocr)`: the post-game screen -> {"teams": [top, bottom]}
/// where each team is {"name", "players": [{"kills", ..., "name"}]}; None
/// when it isn't on screen; a ValueError when it is but doesn't read.
pub fn read(frame: &Image, ocr: Option<&dyn Ocr>) -> Result<Option<Value>, PyErr> {
    let Some(mut got) = scan(frame, ocr, true)? else { return Ok(None) };
    if let Some(e) = got["errors"].as_array().and_then(|a| a.first()) {
        return Err(PyErr::value(s(e)));
    }
    for t in got["teams"].as_array_mut().unwrap() {
        for p in t["players"].as_array_mut().unwrap() {
            let o = p.as_object_mut().unwrap();
            o.remove("sure");
            o.remove("row");
        }
    }
    Ok(Some(json!({"teams": got["teams"]})))
}

// --- many looks at the screen, one reading ----------------------------------------------

/// A voted value: a number or a name.
#[derive(Clone, Debug, PartialEq)]
pub enum Vote {
    Int(i64),
    Str(String),
}

impl Vote {
    fn of(v: &Value) -> Option<Vote> {
        match v {
            Value::Null => None,
            Value::String(s) if s.is_empty() => None,
            Value::String(s) => Some(Vote::Str(s.clone())),
            Value::Number(n) => n.as_i64().map(Vote::Int),
            Value::Bool(b) => Some(Vote::Int(*b as i64)),
            _ => None,
        }
    }
    fn json(&self) -> Value {
        match self {
            Vote::Int(i) => json!(i),
            Vote::Str(s) => json!(s),
        }
    }
}

/// (team, row or None for the team's name, field)
pub type VoteKey = (usize, Option<i64>, &'static str);

fn field(f: &str) -> &'static str {
    match f {
        "name" => "name",
        "kills" => "kills",
        "deaths" => "deaths",
        "assists" => "assists",
        "damage" => "damage",
        "ntk" => "ntk",
        _ => "streak",
    }
}

/// `Tally`: the readings of one end-of-game scoreboard over many pictures:
/// each number (and name) voted on, a vote counting for as sure as its read
/// was. A number misread in one picture is outvoted by the others; what's
/// left that doesn't add up (problems()) is put right with the next most
/// voted number where that makes it add up.
#[derive(Default)]
pub struct Tally {
    votes: HashMap<VoteKey, Vec<(Vote, f64)>>,
    pub frames: usize,
    /// (how sure, frame): the clearest picture, kept for the tests folder
    pub best: Option<(f64, Arc<Image>)>,
    /// (team, row on screen) -> looks it was in
    seen: Vec<((usize, i64), usize)>,
    /// (which tally this is: `self._saved is not tally`)
    pub id: u64,
}

fn new_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Ordering::Relaxed)
}

fn row_of(p: &Value, i: usize) -> i64 {
    match p.get("row") {
        Some(v) if !v.is_null() => v.as_i64().unwrap_or(i as i64),
        Some(_) => i as i64,
        None => i as i64,
    }
}

impl Tally {
    pub fn new() -> Tally {
        Tally { id: new_id(), ..Default::default() }
    }

    pub fn add(&mut self, got: &Value, frame: Option<Arc<Image>>) {
        self.frames += 1;
        let mut sure_all: Vec<f64> = Vec::new();
        let empty = vec![];
        for (t, team) in got["teams"].as_array().unwrap_or(&empty).iter().take(2).enumerate() {
            self.vote((t, None, "name"), get(team, "name"), 1.0);
            for (i, p) in team.get("players").and_then(Value::as_array).unwrap_or(&empty).iter().enumerate() {
                let r = row_of(p, i);
                match self.seen.iter_mut().find(|(k, _)| *k == (t, r)) {
                    Some(e) => e.1 += 1,
                    None => self.seen.push(((t, r), 1)),
                }
                self.vote((t, Some(r), "name"), get(p, "name"), 1.0);
                for f in NUMBERS {
                    let w = p.get("sure").and_then(|s| s.get(f)).and_then(Value::as_f64).unwrap_or(1.0);
                    let v = get(p, f);
                    sure_all.push(if v.is_null() { 0.0 } else { w });
                    if !v.is_null() {
                        self.vote((t, Some(r), field(f)), v, 0.05f64.max(w));
                    }
                }
            }
        }
        let sure = if sure_all.is_empty() { 0.0 } else { sure_all.iter().sum::<f64>() / sure_all.len() as f64 };
        if let Some(f) = frame {
            if self.best.as_ref().map(|b| sure >= b.0).unwrap_or(true) {
                self.best = Some((sure, f));
            }
        }
    }

    fn vote(&mut self, key: VoteKey, value: &Value, weight: f64) {
        let Some(v) = Vote::of(value) else { return };
        let b = self.votes.entry(key).or_default();
        match b.iter_mut().find(|(x, _)| *x == v) {
            Some(e) => e.1 += weight,
            None => b.push((v, weight)),
        }
    }

    /// `ranked(key)`: [(value, weight)], most voted first.
    pub fn ranked(&self, key: &VoteKey) -> Vec<(Vote, f64)> {
        let mut v = self.votes.get(key).cloned().unwrap_or_default();
        v.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        v
    }

    /// `rows(t)`: the team's rows on screen (in most of the looks), top to bottom.
    pub fn rows(&self, t: usize) -> Vec<i64> {
        let mut r: Vec<i64> = self.seen.iter().filter(|((tt, _), n)| *tt == t && n * 2 >= self.frames).map(|((_, r), _)| *r).collect();
        r.sort();
        r
    }

    /// `names_known()`: every name read the same at least twice.
    pub fn names_known(&self) -> bool {
        let mut keys: Vec<VoteKey> = (0..2).map(|t| (t, None, "name")).collect();
        for t in 0..2 {
            for r in self.rows(t) {
                keys.push((t, Some(r), "name"));
            }
        }
        self.frames >= 2 && keys.iter().all(|k| self.ranked(k).first().map(|x| x.1).unwrap_or(0.0) >= 2.0)
    }

    /// `agreement(got)`: how much of a reading (0..1) agrees with what's been voted.
    pub fn agreement(&self, got: &Value) -> f64 {
        let (mut same, mut total) = (0usize, 0usize);
        let empty = vec![];
        for (t, team) in got["teams"].as_array().unwrap_or(&empty).iter().take(2).enumerate() {
            for (i, p) in team.get("players").and_then(Value::as_array).unwrap_or(&empty).iter().enumerate() {
                let r = row_of(p, i);
                for f in NUMBERS {
                    let top = self.ranked(&(t, Some(r), field(f)));
                    let v = get(p, f);
                    if v.is_null() || top.is_empty() {
                        continue;
                    }
                    total += 1;
                    same += (Vote::of(v) == Some(top[0].0.clone())) as usize;
                }
            }
        }
        if total > 0 {
            same as f64 / total as f64
        } else {
            0.0
        }
    }

    /// `unsure(picked)`: the numbers not voted clearly: [(team, row, field)].
    pub fn unsure(&self, picked: &Value) -> Vec<(usize, usize, &'static str)> {
        let mut out = Vec::new();
        for (t, team) in picked["teams"].as_array().unwrap().iter().enumerate() {
            for (i, p) in team["players"].as_array().unwrap().iter().enumerate() {
                for f in NUMBERS {
                    let mut votes = self.ranked(&(t, Some(row_of(p, i)), field(f)));
                    let have = Vote::of(get(p, f));
                    let lead = match votes.iter().position(|(v, _)| Some(v) == have.as_ref()) {
                        Some(k) => votes.remove(k).1,
                        None => 0.0,
                    };
                    let second = votes.iter().map(|x| x.1).fold(0.0f64, |a, b| if b > a { b } else { a });
                    if lead < 1.2 || lead < 2.0 * second {
                        out.push((t, i, field(f)));
                    }
                }
            }
        }
        out
    }

    /// `result()`: the most voted reading, put right where it doesn't add
    /// up: ({"teams": [...]}, [problems left], [unsure numbers]).
    pub fn result(&self, log: &Log) -> (Value, Vec<String>, Vec<(usize, usize, &'static str)>) {
        let mut teams = Vec::new();
        for t in 0..2 {
            let mut players = Vec::new();
            for r in self.rows(t) {
                let mut p = Map::new();
                let name = self.ranked(&(t, Some(r), "name")).first().map(|x| x.0.json()).unwrap_or(json!(""));
                p.insert("name".into(), name);
                p.insert("row".into(), json!(r));
                for f in NUMBERS {
                    let top = self.ranked(&(t, Some(r), field(f)));
                    p.insert(f.into(), top.first().map(|x| x.0.json()).unwrap_or(Value::Null));
                }
                players.push(Value::Object(p));
            }
            let name = self.ranked(&(t, None, "name")).first().map(|x| x.0.json()).unwrap_or(json!(""));
            teams.push(json!({"name": name, "players": players}));
        }
        let mut picked = json!({"teams": teams});
        self.put_right(&mut picked, 6, log);
        let mut missing = Vec::new();
        for (t, team) in picked["teams"].as_array().unwrap().iter().enumerate() {
            for p in team["players"].as_array().unwrap() {
                for f in NEEDED {
                    if p[f].is_null() {
                        missing.push(format!("{} team, row {}: no {} yet", ["top", "bottom"][t], p["row"].as_i64().unwrap_or(0) + 1, f));
                    }
                }
            }
        }
        if !picked["teams"].as_array().unwrap().iter().any(|t| !t["players"].as_array().unwrap().is_empty()) {
            missing.push("no players' numbers on the scoreboard".into());
        }
        let mut wrong = missing;
        wrong.extend(problems(&picked).into_iter().map(|p| p.0));
        let unsure = self.unsure(&picked);
        for team in picked["teams"].as_array_mut().unwrap() {
            for p in team["players"].as_array_mut().unwrap() {
                p.as_object_mut().unwrap().remove("row");
            }
        }
        (picked, wrong, unsure)
    }

    /// `_put_right(picked)`: where the reading doesn't add up, the one number
    /// whose next most voted value makes it add up (losing the fewest votes)
    /// is changed.
    fn put_right(&self, picked: &mut Value, tries: usize, log: &Log) {
        for _ in 0..tries {
            let found = problems(picked);
            if found.is_empty() {
                return;
            }
            let before = found.len();
            let mut best: Option<((usize, f64), usize, usize, &'static str, Vote)> = None;
            for (_, cells) in &found {
                for &(t, r, f) in cells {
                    let prow = row_of(&picked["teams"][t]["players"][r], r);
                    let ranked = self.ranked(&(t, Some(prow), f));
                    if ranked.len() < 2 {
                        continue;
                    }
                    let now_v = picked["teams"][t]["players"][r][f].clone();
                    let now_vote = Vote::of(&now_v);
                    let lead = ranked.iter().find(|(v, _)| Some(v) == now_vote.as_ref()).map(|x| x.1).unwrap_or(0.0);
                    for (value, w) in &ranked {
                        if Some(value) == now_vote.as_ref() {
                            continue;
                        }
                        picked["teams"][t]["players"][r][f] = value.json();
                        let left = problems(picked).len();
                        picked["teams"][t]["players"][r][f] = now_v.clone();
                        let score = (left, lead - w);
                        let better = match &best {
                            None => true,
                            Some(b) => score.0 < b.0 .0 || (score.0 == b.0 .0 && score.1 < b.0 .1),
                        };
                        if left < before && better {
                            best = Some((score, t, r, f, value.clone()));
                        }
                    }
                }
            }
            let Some((_, t, r, f, value)) = best else { return };
            log.info(format!(
                "Post-game stats: {} team, player {}'s {} {} -> {} (so the numbers add up)",
                ["top", "bottom"][t],
                r + 1,
                f,
                repr_num(&picked["teams"][t]["players"][r][f]),
                repr_num(&value.json())
            ));
            picked["teams"][t]["players"][r][f] = value.json();
        }
    }
}

// --- whose side ----------------------------------------------------------------------

fn team_key(name: &str) -> String {
    name.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

/// `name_likeness(a, b)`.
pub fn name_likeness(a: &str, b: &str) -> f64 {
    let (a, b) = (team_key(a), team_key(b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a.contains(&b) || b.contains(&a) {
        return 1.0;
    }
    crate::names::ratio(&a, &b)
}

/// `sides(teams, match, live_names)`: which side (left, right) the top
/// table is: by the teams' names, else by the players' names (the in-game
/// scoreboards: left team first), else the top one is the left team.
pub fn sides(teams: &[Value], m: &Value, live: &[String]) -> (&'static str, &'static str) {
    let (top, bottom) = (&teams[0], &teams[1]);
    let nm = |side: &str| s(get(get(m, side), "name"));
    let straight = name_likeness(&s(get(top, "name")), &nm("left")) + name_likeness(&s(get(bottom, "name")), &nm("right"));
    let crossed = name_likeness(&s(get(top, "name")), &nm("right")) + name_likeness(&s(get(bottom, "name")), &nm("left"));
    if (straight - crossed).abs() >= 0.3 {
        return if straight > crossed { ("left", "right") } else { ("right", "left") };
    }
    let left: Vec<&String> = live.iter().take(4).filter(|n| !n.is_empty()).collect();
    let right: Vec<&String> = live.iter().skip(4).take(4).filter(|n| !n.is_empty()).collect();
    let hits = |team: &Value, names: &[&String]| -> usize {
        let empty = vec![];
        team.get("players")
            .and_then(Value::as_array)
            .unwrap_or(&empty)
            .iter()
            .filter(|p| !s(get(p, "name")).is_empty())
            .filter(|p| names.iter().any(|n| same_player(&s(get(p, "name")), n)))
            .count()
    };
    let straight = hits(top, &left) + hits(bottom, &right);
    let crossed = hits(top, &right) + hits(bottom, &left);
    if crossed > straight {
        ("right", "left")
    } else {
        ("left", "right")
    }
}

/// `assign(result, match, live_names)`: the read screen with each table on
/// its side, players without a name read named from the in-game scoreboards
/// in order: {"left": team, "right": team} (in the order the tables were).
pub fn assign(result: &Value, m: &Value, live: &[String]) -> Map<String, Value> {
    let teams = result["teams"].as_array().unwrap();
    let order = sides(teams, m, live);
    let mut out = Map::new();
    for (team, side) in teams.iter().zip([order.0, order.1]) {
        let names: Vec<&String> = if side == "left" { live.iter().take(4).collect() } else { live.iter().skip(4).take(4).collect() };
        let empty = vec![];
        let players: Vec<Value> = team
            .get("players")
            .and_then(Value::as_array)
            .unwrap_or(&empty)
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mut q = p.as_object().cloned().unwrap_or_default();
                let have = s(get(p, "name"));
                let name = if !have.is_empty() { have } else { names.get(i).map(|n| n.to_string()).unwrap_or_default() };
                q.insert("name".into(), json!(name));
                Value::Object(q)
            })
            .collect();
        out.insert(side.into(), json!({"name": get(team, "name"), "players": players}));
    }
    out
}

// --- watching for the screen ----------------------------------------------------------

/// What the reader needs of the name reader (`scanner.names`).
pub trait Names {
    fn ocr(&self) -> Option<OcrRef>;
    fn live(&self) -> Vec<String>;
}

impl Names for crate::names::NameReader {
    fn ocr(&self) -> Option<OcrRef> {
        crate::names::NameReader::ocr(self)
    }
    fn live(&self) -> Vec<String> {
        self.names().0
    }
}

struct State {
    result: Option<Map<String, Value>>,
    status: String,
    tally: Option<Tally>,
    pending: Option<Tally>,
    seen_at: f64,
    saved: u64,
    /// (the tally the result came from, when its game was first read)
    game: Option<(u64, f64)>,
    hud_on_since: Option<f64>,
}

/// `PostgameReader`: looks at the scanner's picture every second while the
/// caster HUD is away. Every look at the end-of-game scoreboard is a vote
/// (Tally): the stats go out once every number's been read the same enough
/// times and they add up, and are put right if later looks outvote a
/// number, for as long as the screen's up.
pub struct PostgameReader {
    st: Mutex<State>,
    pub saver: Option<ScoreboardSaver>,
    pub on_read: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    log: Arc<Log>,
}

impl PostgameReader {
    /// looks before the stats can go out (when every number's voted clearly)
    pub const SETTLED_LOOKS: usize = 2;
    /// looks before they go out anyway (some number not clearly voted)
    pub const UNSURE_LOOKS: usize = 6;
    /// a look agreeing with less than this much of the votes is another scoreboard...
    pub const NEW_GAME: f64 = 0.7;
    /// ...as is one after this many seconds of the screen away (or the HUD back)
    pub const GONE_AFTER: f64 = 20.0;

    pub fn new(saver: Option<ScoreboardSaver>, log: Arc<Log>) -> PostgameReader {
        PostgameReader {
            st: Mutex::new(State {
                result: None,
                status: "Waiting for the end-of-game scoreboard".into(),
                tally: None,
                pending: None,
                seen_at: 0.0,
                saved: 0,
                game: None,
                hud_on_since: None,
            }),
            saver,
            on_read: Mutex::new(None),
            log,
        }
    }

    pub fn info(&self) -> Value {
        let st = self.st.lock();
        json!({"status": st.status, "result": st.result.clone().map(Value::Object).unwrap_or(Value::Null)})
    }

    /// The result (`info()["result"]`).
    pub fn result(&self) -> Option<Map<String, Value>> {
        self.st.lock().result.clone()
    }

    /// When the game the result is of was first read (its scoreboard being
    /// read better is the same game). None: no result, or the next game's on.
    pub fn game_at(&self) -> Option<f64> {
        let st = self.st.lock();
        let r = st.result.as_ref()?;
        if r.get("stale") == Some(&json!(true)) {
            return None;
        }
        if r.get("from") == Some(&json!("the game")) {
            st.game.map(|g| g.1)
        } else {
            r.get("at").and_then(Value::as_f64)
        }
    }

    pub fn status(&self) -> String {
        self.st.lock().status.clone()
    }

    pub fn tally_frames(&self) -> Option<usize> {
        self.st.lock().tally.as_ref().map(|t| t.frames)
    }

    pub fn clear(&self) {
        {
            let mut st = self.st.lock();
            st.result = None;
            st.tally = None;
            st.pending = None;
            st.status = "Cleared: waiting for the end-of-game scoreboard".into();
        }
        self.log.info("Post-game stats cleared");
    }

    pub fn swap(&self) {
        {
            let mut st = self.st.lock();
            if let Some(r) = st.result.as_mut() {
                let (l, rt) = (r.get("left").cloned(), r.get("right").cloned());
                // dict(result, left=right, right=left): both keys keep their places
                if let Some(v) = rt {
                    r.insert("left".into(), v);
                }
                if let Some(v) = l {
                    r.insert("right".into(), v);
                }
            }
        }
        self.log.info("Post-game stats: teams swapped");
    }

    /// One turn of `_run` with the caster HUD's state `hud`: returns whether
    /// it looked at the picture.
    pub fn tick_hud(&self, hud: &str, t: f64) -> bool {
        let mut st = self.st.lock();
        if hud == "on" {
            let since = *st.hud_on_since.get_or_insert(t);
            if t - since > Self::GONE_AFTER {
                st.tally = None;
                st.pending = None;
            }
            if let Some(r) = st.result.as_mut() {
                if r.get("stale") != Some(&json!(true)) && t - since > STALE_AFTER {
                    r.insert("stale".into(), json!(true));
                    st.status = "Next game started: the last game's stats stay on the GFX Engine".into();
                }
            }
            return false;
        }
        st.hud_on_since = None;
        true
    }

    pub fn set_status(&self, s: impl Into<String>) {
        self.st.lock().status = s.into();
    }

    /// `look(frame, cfg, names, now)`.
    pub fn look(&self, frame: &Arc<Image>, m: &Value, names: &dyn Names, t: f64) -> Result<(), PyErr> {
        let ocr = names.ocr();
        let known = {
            let mut st = self.st.lock();
            if st.tally.is_some() && t - st.seen_at > Self::GONE_AFTER {
                st.tally = None; // (the screen's been away: the next one is another game's)
                st.pending = None;
            }
            st.tally.as_ref().map(|x| x.names_known()).unwrap_or(false)
        };
        let got = scan(frame, ocr.as_deref(), !known)?;
        self.look_got(got, frame, m, names, t);
        Ok(())
    }

    /// The rest of `look` once the screen's been scanned (`got`: scan()'s result).
    pub fn look_got(&self, got: Option<Value>, frame: &Arc<Image>, m: &Value, names: &dyn Names, t: f64) {
        let Some(got) = got else { return };
        let mut st = self.st.lock();
        st.seen_at = t;
        if !got["teams"].as_array().unwrap().iter().any(|x| !x["players"].as_array().unwrap().is_empty()) {
            let e = s(&got["errors"][0]);
            st.status = format!("Scoreboard on screen but not read: {}", e);
            drop(st);
            if let Some(sv) = &self.saver {
                sv.save(frame, None, Some(&e));
            }
            return;
        }
        if st.tally.is_none() {
            st.tally = Some(Tally::new());
        } else {
            let tl = st.tally.as_ref().unwrap();
            if tl.frames >= 2 && tl.agreement(&got) < Self::NEW_GAME {
                // Not the scoreboard voted on: a new one once it's seen twice (else one bad look).
                if st.pending.as_ref().map(|p| p.agreement(&got) >= Self::NEW_GAME).unwrap_or(false) {
                    st.tally = st.pending.take();
                    self.log.info("Post-game stats: a different scoreboard on screen, reading it from scratch");
                } else {
                    let mut p = Tally::new();
                    p.add(&got, Some(frame.clone()));
                    st.pending = Some(p);
                    return;
                }
            }
        }
        st.pending = None;
        let tally = st.tally.as_mut().unwrap();
        tally.add(&got, Some(frame.clone()));
        let (picked, wrong, unsure) = tally.result(&self.log);
        let frames = tally.frames;
        if !wrong.is_empty() {
            st.status = format!("Scoreboard on screen, {} looks, not read yet: {}", frames, wrong[0]);
            drop(st);
            if let Some(sv) = &self.saver {
                if frames == 3 || frames == 10 {
                    sv.save(frame, Some(&picked), Some(&wrong[0]));
                }
            }
            return;
        }
        if frames < Self::SETTLED_LOOKS || (!unsure.is_empty() && frames < Self::UNSURE_LOOKS) {
            st.status = format!("Reading the scoreboard ({} looks)", frames);
            return;
        }
        let live = names.live();
        let sided = assign(&picked, m, &live);
        if let Some(r) = st.result.as_mut() {
            if r.get("stale") != Some(&json!(true)) && ["left", "right"].iter().all(|k| r.get(*k) == sided.get(*k)) {
                r.insert("looks".into(), json!(frames));
                r.insert("unsure".into(), json!(unsure.len()));
                return;
            }
        }
        let tally = st.tally.as_ref().unwrap();
        let save_best = match &tally.best {
            Some(b) if st.saved != tally.id => Some((tally.id, b.1.clone())),
            _ => None,
        };
        if let Some((id, _)) = &save_best {
            st.saved = *id;
        }
        if st.game.map(|g| g.0) != Some(st.tally.as_ref().unwrap().id) {
            st.game = Some((st.tally.as_ref().unwrap().id, now()));
        }
        drop(st);
        if let (Some(sv), Some((_, best))) = (&self.saver, save_best) {
            sv.save(&best, Some(&picked), None);
        }
        self.take(sided, "the game", frames, unsure.len());
    }

    /// `take(sided, source, looks, unsure)`: these are the stats now.
    pub fn take(&self, sided: Map<String, Value>, source: &str, looks: usize, unsure: usize) {
        let n: usize = ["left", "right"].iter().map(|k| sided.get(*k).and_then(|t| t["players"].as_array()).map(|a| a.len()).unwrap_or(0)).sum();
        {
            let mut st = self.st.lock();
            let mut r = Map::new();
            r.insert("at".into(), json!(now()));
            r.insert("from".into(), json!(source));
            r.insert("stale".into(), json!(false));
            r.insert("looks".into(), json!(looks));
            r.insert("unsure".into(), json!(unsure));
            for (k, v) in &sided {
                r.insert(k.clone(), v.clone());
            }
            st.result = Some(r);
            let how = if looks > 1 {
                format!(" ({} looks{})", looks, if unsure > 0 { format!(", {} number(s) not clear", unsure) } else { String::new() })
            } else {
                String::new()
            };
            st.status = format!("Read {} players' stats from {} at {}{}", n, source, scc_core::util::strftime("%H:%M"), how);
        }
        let teams: Vec<String> = ["left", "right"]
            .iter()
            .map(|side| {
                let t = &sided[*side];
                let name = s(get(t, "name"));
                let ps: Vec<String> = t["players"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| {
                        let pn = s(get(p, "name"));
                        format!(
                            "{} {}/{}/{} {}",
                            if pn.is_empty() { "?".to_string() } else { pn },
                            repr_num(get(p, "kills")),
                            repr_num(get(p, "deaths")),
                            repr_num(get(p, "assists")),
                            repr_num(get(p, "damage"))
                        )
                    })
                    .collect();
                format!("{}: {}", if name.is_empty() { side.to_string() } else { name }, ps.join(", "))
            })
            .collect();
        self.log.info(format!("Post-game stats read from {}: {}", source, teams.join("; ")));
        if let Some(f) = self.on_read.lock().as_ref() {
            f();
        }
    }
}

/// `load_picture(data)`: picture bytes (a screenshot) -> a 1920x1080 frame.
pub fn load_picture(data: &[u8]) -> Result<Image, PyErr> {
    let img = image::load_from_memory(data).map_err(|_| PyErr::new("UnidentifiedImageError", "cannot identify image file <_io.BytesIO object>"))?;
    Ok(crate::capture::smooth_reference(&Image::from_dynamic(img)))
}

/// `numbers(got)` (the tests' view): [[(K, D, A, DMG, NTK, STREAK)]].
pub fn numbers(got: &Value) -> Vec<Vec<[Option<i64>; 6]>> {
    got["teams"]
        .as_array()
        .map(|ts| {
            ts.iter()
                .map(|t| {
                    t["players"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|p| ["kills", "deaths", "assists", "damage", "ntk", "streak"].map(|k| p[k].as_i64()))
                        .collect()
                })
                .collect()
        })
        .unwrap_or_default()
}
