//! Port of apps/valhud/valhud/glyphbank.py: digits by shape, learned from the
//! text recognition.
//!
//! When the text recognition reads a number the same way twice running at
//! one place, and the cell holds exactly as many pieces of ink as the number
//! has digits, each piece is kept as that digit's shape (per kind of cell:
//! the top bar's "score", the scoreboard's "kda"). Once every digit in a cell
//! matches a known shape closely (and no other digit comes near), the bank
//! reads the cell itself. Kept in glyphs.json (the same file as Python's).

use crate::np::sum_f32;
use crate::pil::{Filter, Image, Mode};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;

pub const W: usize = 12;
pub const H: usize = 18;
pub const KEEP: usize = 6;
pub const SAME: f64 = 0.06;
pub const MATCH: f64 = 0.16;
pub const MARGIN: f64 = 0.05;
pub const CLASH: f64 = 0.12;

/// A digit's shape: (W x H ink 0..1, aspect, height share).
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub ink: Vec<f32>,
    pub aspect: f64,
    pub tall: f64,
}

/// `pieces(cell, level)`: the pieces of light ink in a cell, left to right.
pub fn pieces(cell: &Image, level: u8) -> Vec<Shape> {
    let g8 = cell.l_pixels();
    let (w, h) = (cell.width, cell.height);
    let ink = |x: usize, y: usize| g8[y * w + x] as f32 >= level as f32;
    let cols: Vec<bool> = (0..w).map(|x| (0..h).any(|y| ink(x, y))).collect();
    let mut runs = vec![];
    let mut start: Option<usize> = None;
    for x in 0..=w {
        let c = x < w && cols[x];
        if c && start.is_none() {
            start = Some(x);
        } else if !c {
            if let Some(s) = start.take() {
                runs.push((s, x));
            }
        }
    }
    let mut boxes = vec![];
    for (x0, x1) in runs {
        let ys: Vec<usize> = (0..h).filter(|&y| (x0..x1).any(|x| ink(x, y))).collect();
        let total: usize = (0..h).map(|y| (x0..x1).filter(|&x| ink(x, y)).count()).sum();
        if total >= 4 && !ys.is_empty() {
            boxes.push((x0, x1, ys[0], ys[ys.len() - 1] + 1));
        }
    }
    if boxes.is_empty() {
        return vec![];
    }
    let tallest = boxes.iter().map(|b| b.3 - b.2).max().unwrap();
    let mut out = vec![];
    for (x0, x1, y0, y1) in boxes {
        if ((y1 - y0) as f64) < tallest as f64 * 0.45 {
            continue;
        }
        let mut piece = Vec::with_capacity((x1 - x0) * (y1 - y0));
        for y in y0..y1 {
            for x in x0..x1 {
                piece.push(g8[y * w + x] as f32);
            }
        }
        out.push(Shape {
            ink: shape(&piece, x1 - x0, y1 - y0, level),
            aspect: (x1 - x0) as f64 / (y1 - y0).max(1) as f64,
            tall: (y1 - y0) as f64 / tallest.max(1) as f64,
        });
    }
    out
}

fn shape(piece: &[f32], w: usize, h: usize, level: u8) -> Vec<f32> {
    let lo = (level as f64 * 0.6) as f32;
    let div = 1.0f64.max(255.0 - level as f64 * 0.6) as f32;
    let data: Vec<u8> = piece.iter().map(|&v| (((v - lo) / div).clamp(0.0, 1.0) * 255.0) as u8).collect();
    let img = Image::from_raw(Mode::L, w, h, data).resize(W, H, Filter::Bilinear);
    img.data.iter().map(|&v| v as f32 / 255.0).collect()
}

fn distance(a: &Shape, b: &Shape) -> f64 {
    let d: Vec<f32> = a.ink.iter().zip(&b.ink).map(|(x, y)| (x - y).abs()).collect();
    (sum_f32(&d) / d.len() as f32) as f64 + (a.aspect - b.aspect).abs() * 0.3 + (a.tall - b.tall).abs() * 0.5
}

/// kind -> [(digit, shapes)], in the order learned.
type Shapes = Vec<(String, Vec<(String, Vec<Shape>)>)>;

#[derive(Default)]
struct Inner {
    shapes: Shapes,
    seen: HashMap<(String, String), String>,
    changed: bool,
    learned: u64,
    clashes: u64,
}

fn kind_of<'a>(shapes: &'a Shapes, kind: &str) -> Option<&'a Vec<(String, Vec<Shape>)>> {
    shapes.iter().find(|(k, _)| k == kind).map(|(_, v)| v)
}

/// `GlyphBank`.
#[derive(Default)]
pub struct GlyphBank {
    pub path: Option<PathBuf>,
    inner: Mutex<Inner>,
}

impl GlyphBank {
    pub fn new(path: Option<PathBuf>) -> GlyphBank {
        let bank = GlyphBank { path, inner: Mutex::new(Inner::default()) };
        if bank.path.is_some() {
            bank.load();
        }
        bank
    }

    pub fn changed(&self) -> bool {
        self.inner.lock().changed
    }
    pub fn learned(&self) -> u64 {
        self.inner.lock().learned
    }
    pub fn clashes(&self) -> u64 {
        self.inner.lock().clashes
    }

    /// The number in a cell by its digits' shapes, or None.
    pub fn read(&self, kind: &str, cell: &Image, level: u8) -> Option<i64> {
        let found = pieces(cell, level);
        if found.is_empty() {
            return None;
        }
        let inner = self.inner.lock();
        let empty = vec![];
        let bank = kind_of(&inner.shapes, kind).unwrap_or(&empty);
        let mut text = String::new();
        for p in &found {
            let mut scores: Vec<(f64, &str)> = bank
                .iter()
                .filter(|(_, s)| !s.is_empty())
                .map(|(d, shapes)| (shapes.iter().map(|s| distance(p, s)).fold(f64::INFINITY, f64::min), d.as_str()))
                .collect();
            scores.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.1.cmp(b.1)));
            if scores.is_empty() || scores[0].0 > MATCH || (scores.len() > 1 && scores[1].0 - scores[0].0 < MARGIN) {
                return None;
            }
            text.push_str(scores[0].1);
        }
        if !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) && text.chars().count() <= 4 {
            text.parse().ok()
        } else {
            None
        }
    }

    /// The text recognition read `value` in this cell (at place `key`):
    /// learned from when it read the same there last time too.
    pub fn offer(&self, kind: &str, key: &str, cell: &Image, value: Option<i64>, level: u8) -> bool {
        let Some(value) = value else { return false };
        let text = value.to_string();
        let last = self.inner.lock().seen.insert((kind.to_string(), key.to_string()), text.clone());
        if last.as_deref() != Some(text.as_str()) {
            return false;
        }
        self.learn(kind, cell, &text, level)
    }

    pub fn learn(&self, kind: &str, cell: &Image, text: &str, level: u8) -> bool {
        let found = pieces(cell, level);
        if found.len() != text.chars().count() || text.is_empty() || !text.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        let mut inner = self.inner.lock();
        if kind_of(&inner.shapes, kind).is_none() {
            inner.shapes.push((kind.to_string(), vec![]));
        }
        let ki = inner.shapes.iter().position(|(k, _)| k == kind).unwrap();
        for (p, d) in found.iter().zip(text.chars()) {
            let d = d.to_string();
            let bank = &inner.shapes[ki].1;
            let others: Vec<&Shape> = bank.iter().filter(|(o, _)| *o != d).flat_map(|(_, s)| s.iter()).collect();
            if !others.is_empty() && others.iter().map(|s| distance(p, s)).fold(f64::INFINITY, f64::min) < CLASH {
                inner.clashes += 1;
                return false;
            }
        }
        let mut added = false;
        for (p, d) in found.into_iter().zip(text.chars()) {
            let d = d.to_string();
            let bank = &mut inner.shapes[ki].1;
            if !bank.iter().any(|(k, _)| *k == d) {
                bank.push((d.clone(), vec![]));
            }
            let mine = &mut bank.iter_mut().find(|(k, _)| *k == d).unwrap().1;
            if !mine.is_empty() && mine.iter().map(|s| distance(&p, s)).fold(f64::INFINITY, f64::min) < SAME {
                continue;
            }
            mine.push(p);
            if mine.len() > KEEP {
                let cut = mine.len() - KEEP;
                mine.drain(..cut);
            }
            added = true;
        }
        if added {
            inner.learned += 1;
            inner.changed = true;
        }
        added
    }

    /// The digits known for a kind, sorted.
    pub fn known(&self, kind: &str) -> Vec<String> {
        let inner = self.inner.lock();
        let mut out: Vec<String> =
            kind_of(&inner.shapes, kind).map(|b| b.iter().filter(|(_, s)| !s.is_empty()).map(|(d, _)| d.clone()).collect()).unwrap_or_default();
        out.sort();
        out
    }

    pub fn load(&self) {
        let Some(path) = &self.path else { return };
        let Ok(text) = std::fs::read_to_string(path) else { return };
        let Ok(raw) = scc_core::pyjson::loads(&text) else { return };
        let mut inner = self.inner.lock();
        let Some(kinds) = raw.get("shapes").and_then(Value::as_object) else { return };
        for (kind, digits) in kinds {
            let Some(digits) = digits.as_object() else { continue };
            for (d, shapes) in digits {
                let Some(shapes) = shapes.as_array() else { continue };
                for s in shapes {
                    let Some(parsed) = parse_shape(s) else { continue };
                    if kind_of(&inner.shapes, kind).is_none() {
                        inner.shapes.push((kind.clone(), vec![]));
                    }
                    let bank = &mut inner.shapes.iter_mut().find(|(k, _)| k == kind).unwrap().1;
                    if !bank.iter().any(|(k, _)| k == d) {
                        bank.push((d.clone(), vec![]));
                    }
                    bank.iter_mut().find(|(k, _)| k == d).unwrap().1.push(parsed);
                }
            }
        }
    }

    /// The bank as glyphs.json holds it.
    pub fn to_json(&self) -> Value {
        let inner = self.inner.lock();
        json_of(&inner.shapes)
    }

    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        let raw = {
            let mut inner = self.inner.lock();
            if !inner.changed {
                return;
            }
            inner.changed = false;
            json_of(&inner.shapes)
        };
        let tmp = PathBuf::from(format!("{}.tmp", path.display()));
        let ok = std::fs::write(&tmp, scc_core::pyjson::dumps(&raw)).and_then(|_| std::fs::rename(&tmp, path));
        if ok.is_err() {
            self.inner.lock().changed = true;
        }
    }
}

fn parse_shape(s: &Value) -> Option<Shape> {
    let ink: Vec<f32> = match s.get("ink")? {
        Value::String(t) => t.chars().map(|c| c.to_digit(10).map(|v| (v as f64 / 9.0) as f32)).collect::<Option<Vec<_>>>()?,
        Value::Array(a) => a.iter().map(|c| c.as_i64().map(|v| (v as f64 / 9.0) as f32)).collect::<Option<Vec<_>>>()?,
        _ => return None,
    };
    if ink.len() != W * H {
        return None;
    }
    let num = |v: &Value| v.as_f64().or_else(|| v.as_str().and_then(|t| t.trim().parse().ok()));
    Some(Shape { ink, aspect: num(s.get("aspect")?)?, tall: num(s.get("tall")?)? })
}

fn json_of(shapes: &Shapes) -> Value {
    let mut kinds = Map::new();
    for (kind, digits) in shapes {
        let mut ds = Map::new();
        for (d, list) in digits {
            let arr: Vec<Value> = list
                .iter()
                .map(|s| {
                    let ink: String = s.ink.iter().map(|&v| (((v * 9.0).round_ties_even() as i64).min(9)).to_string()).collect();
                    json!({"ink": ink, "aspect": crate::np::round_nd(s.aspect, 3), "tall": crate::np::round_nd(s.tall, 3)})
                })
                .collect();
            ds.insert(d.clone(), Value::Array(arr));
        }
        kinds.insert(kind.clone(), Value::Object(ds));
    }
    json!({"version": 1, "size": [W, H], "shapes": kinds})
}
