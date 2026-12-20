//! Port of apps/codhud/codhud/names.py: the players' in-game names, read off
//! the CoD caster HUD with Windows' own text recognition (Windows.Media.Ocr,
//! crates/scc-ocr through `scc_valreader::ocr`): each scoreboard row's name,
//! and the name on the spectated player's card at the bottom right.
//!
//! The text can be light on dark (most rows), dark on a light highlight (the
//! spectated player's row) or coloured (the player card), so each cell is
//! turned into black text on white by how far each pixel is from the cell's
//! own background colour, then enlarged: what Windows reads best.
//!
//! A row's name only changes after the same new name is read twice in a
//! row, so one misread doesn't flicker it.

use crate::detect::crop_box;
use crate::py::PyErr;
use parking_lot::Mutex;
use scc_core::log::Log;
use scc_core::pyjson::truthy;
use scc_core::util::now;
use scc_valreader::ocr::{Ocr, Word};
use scc_valreader::pil::{Filter, Image, Mode};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

/// Names in the demo screenshot (web/assets/demo/game.png), for a PC without
/// text recognition.
pub const DEMO_NAMES: [&str; 8] = ["Zett7abyte", "Last__Stand", "Fri_9thalix", "BigR3aL", "LuckyrunnerX", "ChronoK", "Psych9delic", "Jumping66"];
/// Seconds between reads of the names.
pub const READ_EVERY: f64 = 0.5;

/// What the readers use for text recognition.
pub type OcrRef = Arc<dyn Ocr>;

/// `ink(cell, scale, level)`: a cell of the picture as black text on white,
/// enlarged: a pixel is ink when it's far (any channel by `level` or more)
/// from the cell's background (its most common colour, roughly).
pub fn ink(cell: &Image, scale: usize, level: f64) -> Image {
    let rgb = cell.rgb_pixels();
    let n = cell.width * cell.height;
    // np.unique of the 16-level colour keys, the most common (the smallest key of a tie)
    let mut counts: HashMap<u32, u32> = HashMap::new();
    let key = |p: &[u8]| (p[0] as u32 / 16) * 256 + (p[1] as u32 / 16) * 16 + p[2] as u32 / 16;
    for p in rgb.chunks_exact(3) {
        *counts.entry(key(p)).or_insert(0) += 1;
    }
    let mut best = (0u32, u32::MAX);
    for (&k, &c) in &counts {
        if c > best.0 || (c == best.0 && k < best.1) {
            best = (c, k);
        }
    }
    let k = best.1;
    let mut sum = [0i64; 3];
    let mut cnt = 0i64;
    for p in rgb.chunks_exact(3) {
        if key(p) == k {
            for c in 0..3 {
                sum[c] += p[c] as i64;
            }
            cnt += 1;
        }
    }
    let bg = [sum[0] as f64 / cnt as f64, sum[1] as f64 / cnt as f64, sum[2] as f64 / cnt as f64];
    let mut px = Vec::with_capacity(n);
    for p in rgb.chunks_exact(3) {
        let far = (0..3).any(|c| (p[c] as f64 - bg[c]).abs() >= level);
        px.push(if far { 0u8 } else { 255u8 });
    }
    let img = Image::from_raw(Mode::L, cell.width, cell.height, px);
    // (a margin round the text helps the recognition)
    let mut out = Image::new(Mode::L, img.width + 16, img.height + 16, 255);
    out.paste(&img, 8, 8);
    out.resize(out.width * scale, out.height * scale, Filter::Lanczos)
}

/// `ink(cell)` with the defaults (scale 3, level 90).
pub fn ink3(cell: &Image) -> Image {
    ink(cell, 3, 90.0)
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `clean_name(text)`: what was read -> an in-game name: no row number in
/// front, nothing but the characters names have.
pub fn clean_name(text: &str) -> String {
    let t: String = text.nfkc().collect();
    let t = t.trim();
    // re.sub(r"^\d{1,2}\s+(?=\S)", "", text): the row number ("6 SHOTZZY")
    let re = regex::Regex::new(r"^\d{1,2}\s+").unwrap();
    let t = match re.find(t) {
        Some(m) if m.end() < t.len() => &t[m.end()..],
        _ => t,
    };
    let kept: String = t.chars().filter(|&c| is_word_char(c) || ".-[]#|".contains(c)).collect();
    kept.chars().take(24).collect()
}

/// The words of a picture, left to right, joined (`" ".join(t for t, _, _ in
/// sorted(ocr.words(img), key=lambda w: w[1]))`).
pub fn joined(mut words: Vec<Word>) -> String {
    words.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    words.iter().map(|w| w.0.as_str()).collect::<Vec<_>>().join(" ")
}

/// `read_cell(frame, box, ocr)`: one cell's name.
pub fn read_cell(frame: &Image, b: &Value, ocr: &dyn Ocr) -> Result<String, PyErr> {
    if !b.get("enabled").map(truthy).unwrap_or(true) {
        return Ok(String::new());
    }
    let cell = crop_box(frame, b)?;
    let words = ocr.words(&ink3(&cell)).map_err(|e| PyErr::new("OSError", e.to_string()))?;
    Ok(clean_name(&joined(words)))
}

/// `key(name)`: a name as it's compared: case, accents and look-alike
/// characters aside.
pub fn key(name: &str) -> String {
    let ascii: String = name.nfkd().filter(|c| c.is_ascii()).collect();
    ascii
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .map(|c| match c {
            '0' => 'o',
            '1' | 'i' => 'l',
            '5' => 's',
            '8' => 'b',
            o => o,
        })
        .collect()
}

/// `difflib.SequenceMatcher(None, a, b).ratio()`.
pub fn ratio(a: &str, b: &str) -> f64 {
    scc_valreader::difflib::ratio(a, b)
}

/// `same_player(a, b)`: is name a the player named b? Names are read off the
/// screen, so a misread letter in longer names is allowed, and a clan tag
/// in front.
pub fn same_player(a: &str, b: &str) -> bool {
    let (a, b) = (key(a), key(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let (la, lb) = (a.chars().count() as i64, b.chars().count() as i64);
    if a == b || (la >= 3 && (b.ends_with(&a) || a.ends_with(&b)) && (lb - la).abs() <= 5) {
        return true;
    }
    la.min(lb) >= 5 && ratio(&a, &b) >= 0.8
}

/// `best_match(name, names)`: the index in names of the one that's name
/// (best match), or None.
pub fn best_match(name: &str, names: &[String]) -> Option<usize> {
    let kn = key(name);
    if kn.is_empty() {
        return None;
    }
    let (mut best, mut score) = (None, 0.0);
    for (i, n) in names.iter().enumerate() {
        if n.is_empty() {
            continue;
        }
        if key(n) == kn {
            return Some(i);
        }
        if same_player(name, n) {
            let s = ratio(&kn, &key(n));
            if s > score {
                best = Some(i);
                score = s;
            }
        }
    }
    best
}

struct Inner {
    names: Vec<String>,
    card: String,
    status: String,
    read_at: f64,
    pending: Vec<Option<String>>,
}

/// `NameReader`: reads the names in a thread of its own, from the scanner's
/// latest picture, while the CoD caster HUD is up. Its text recognition is
/// shared with the post-game and game flow readers (`names._ocr`).
pub struct NameReader {
    inner: Mutex<Inner>,
    ocr: Mutex<(bool, Option<OcrRef>)>,
    log: Arc<Log>,
}

impl NameReader {
    pub fn new(log: Arc<Log>) -> NameReader {
        NameReader {
            inner: Mutex::new(Inner { names: vec![String::new(); 8], card: String::new(), status: "Starting".into(), read_at: 0.0, pending: vec![None; 8] }),
            ocr: Mutex::new((false, None)),
            log,
        }
    }

    /// A reader with this text recognition (tests, the parity harness).
    pub fn with_ocr(log: Arc<Log>, ocr: Option<OcrRef>) -> NameReader {
        let r = NameReader::new(log);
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
                    self.log.warn(format!("Player names can't be read on this PC ({})", e));
                }
            }
        }
        o.1.is_some()
    }

    /// `names._ocr if names.available() else None`.
    pub fn ocr(&self) -> Option<OcrRef> {
        if self.available() {
            self.ocr.lock().1.clone()
        } else {
            None
        }
    }

    pub fn clear(&self) {
        {
            let mut i = self.inner.lock();
            i.names = vec![String::new(); 8];
            i.pending = vec![None; 8];
            i.card.clear();
        }
        self.log.info("Player names cleared: they're read again from the scoreboards");
    }

    /// The names now (`info()["names"]`) and the card's.
    pub fn names(&self) -> (Vec<String>, String) {
        let i = self.inner.lock();
        (i.names.clone(), i.card.clone())
    }

    pub fn info(&self) -> Value {
        let i = self.inner.lock();
        let age = if i.read_at != 0.0 { json!(crate::py_round1(now() - i.read_at)) } else { Value::Null };
        json!({"names": i.names, "card": i.card, "status": i.status, "age": age})
    }

    pub fn set_status(&self, s: impl Into<String>) {
        self.inner.lock().status = s.into();
    }

    /// The demo's names (no text recognition on this PC).
    pub fn set_demo(&self) {
        let mut i = self.inner.lock();
        i.names = DEMO_NAMES.iter().map(|s| s.to_string()).collect();
        i.card = DEMO_NAMES[3].into();
        i.status = "Demo names (no text recognition on this PC)".into();
    }

    /// `read(frame, cfg)`: every row's name and the card's, read now.
    pub fn read(&self, frame: &Image, cfg: &Value, ocr: &dyn Ocr) -> Result<(), PyErr> {
        let n = crate::py::item(cfg, "names")?;
        let rows = crate::py::item(n, "rows")?;
        let mut got = Vec::new();
        for b in rows.as_array().map(|a| a.as_slice()).unwrap_or(&[]).iter().take(8) {
            got.push(read_cell(frame, b, ocr)?);
        }
        let card = read_cell(frame, crate::py::item(n, "card")?, ocr)?;
        self.take(&got, card);
        Ok(())
    }

    /// The settling part of `read`: a row's name changes once the same new
    /// name is read twice in a row.
    pub fn take(&self, got: &[String], card: String) {
        let mut i = self.inner.lock();
        for (k, name) in got.iter().enumerate() {
            if name.is_empty() || *name == i.names[k] {
                i.pending[k] = None;
            } else if i.names[k].is_empty() || i.pending[k].as_deref() == Some(name.as_str()) {
                if i.names[k] != *name {
                    self.log.info(format!("{} player {}: {}", if k < 4 { "Left" } else { "Right" }, k % 4 + 1, name));
                }
                i.names[k] = name.clone();
                i.pending[k] = None;
            } else {
                i.pending[k] = Some(name.clone());
            }
        }
        i.card = card;
        i.status = "Reading".into();
        i.read_at = now();
    }
}

/// Windows' text recognition (en-US, else the user's languages); the error
/// the Python app gives where there is none.
pub fn make_ocr() -> Result<OcrRef, String> {
    #[cfg(windows)]
    {
        scc_valreader::ocr::WindowsOcr::new().map(|o| Arc::new(o) as OcrRef).map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        // (what `from winrt...` says on a PC without the winrt packages)
        Err("No module named 'winrt'".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(clean_name("6 SHOTZZY"), "SHOTZZY");
        assert_eq!(clean_name(" Last__Stand "), "Last__Stand");
        assert_eq!(clean_name("12"), "12");
        assert!(same_player("Psych9delic", "Psych9de1ic"));
        assert!(same_player("OpTic Shotzzy", "Shotzzy"));
        assert!(!same_player("HUKE", "Dashy"));
        let names: Vec<String> = ["Zett7abyte", "Last__Stand", "Fri_9thalix", "BigR3aL"].iter().map(|s| s.to_string()).collect();
        assert_eq!(best_match("BigR3al", &names), Some(3));
        assert_eq!(best_match("Nobody", &["Zett7abyte".to_string(), String::new()]), None);
    }

    #[test]
    fn reader_settles() {
        let r = NameReader::with_ocr(Arc::new(Log::new("t")), None);
        let mut seen = vec![];
        for got in ["A", "B", "A", "B", "B", ""] {
            r.take(&vec![got.to_string(); 8], "card".into());
            seen.push(r.names().0[0].clone());
        }
        assert_eq!(seen, ["A", "A", "A", "A", "B", "B"]);
    }
}
