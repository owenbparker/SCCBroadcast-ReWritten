//! Port of scc_shared/ocrtable.py: reading a table of players off a picture
//! of a game's scoreboard with Windows' built-in text recognition
//! (Windows.Media.Ocr through scc-ocr). Shared by the Overwatch HUD and the
//! R6 HUD; each game's own layout is worked out there.
//!
//! The text recognition finds the players' rows by their names, but it
//! skips short numbers standing on their own ("0", "5"), so each row's
//! numbers are then cut out of the picture one by one and read again in a
//! made-up line of words ("max 5 max"), where they're read well.
//!
//! Pictures are grey ([`GrayImage`], Pillow's "L": [`to_gray`]); a word is
//! `(text, x, y, width, height)` in the picture's pixels. Text recognition
//! is Windows only: elsewhere [`ocr_words`] and friends return an error.

use image::{GrayImage, Luma};
use parking_lot::{Mutex, RwLock};
use regex::Regex;
use std::path::PathBuf;
use std::sync::OnceLock;

/// A word: (text, x, y, width, height).
pub type W = (String, f64, f64, f64, f64);

/// The most Windows' text recognition takes.
pub const MAX_SIDE: f64 = 2600.0;
/// Letters the recognition doesn't take for digits.
pub const LABEL: &str = "max";
/// A lone digit is written 3 times: "5" -> "555", read like any number.
pub const TIMES: usize = 3;
/// Ways to write a number for the recognition, tried in turn until one
/// reads: (written TIMES times?, height, letters thickened?).
pub const VARIANTS: [(bool, u32, bool); 5] = [(false, 48, false), (true, 48, false), (true, 34, false), (true, 48, true), (true, 64, false)];

fn font_slot() -> &'static RwLock<Option<PathBuf>> {
    static F: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
    F.get_or_init(|| RwLock::new(None))
}

/// The font the made-up lines are written in (`ocrtable.FONT`: a part sets
/// its Inter.ttf). Without one, the first apps/<part>/web/fonts/Inter.ttf
/// in the resources (Python: Pillow's own default font).
pub fn set_font(path: Option<PathBuf>) {
    *font_slot().write() = path;
}

fn font() -> Option<&'static ab_glyph::FontVec> {
    static CACHE: OnceLock<Mutex<Vec<(PathBuf, &'static ab_glyph::FontVec)>>> = OnceLock::new();
    let path = font_slot().read().clone().or_else(|| {
        let apps = scc_core::paths::resource_root().join("apps");
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(&apps).ok()?.filter_map(|e| e.ok().map(|e| e.path())).collect();
        dirs.sort();
        dirs.into_iter().map(|d| d.join("web").join("fonts").join("Inter.ttf")).find(|p| p.is_file())
    })?;
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    let mut c = cache.lock();
    if let Some((_, f)) = c.iter().find(|(p, _)| *p == path) {
        return Some(f);
    }
    let data = std::fs::read(&path).ok()?;
    let f: &'static ab_glyph::FontVec = Box::leak(Box::new(ab_glyph::FontVec::try_from_vec(data).ok()?));
    c.push((path, f));
    Some(f)
}

fn debug_list() -> &'static Mutex<Vec<String>> {
    static D: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    D.get_or_init(|| Mutex::new(Vec::new()))
}

/// What the last screenshots' numbers were read as (`ocrtable.debug`), taken.
pub fn debug_take() -> Vec<String> {
    std::mem::take(&mut *debug_list().lock())
}

/// Python's `repr(text)` (the debug lines are Python's f-strings with `!r`).
pub fn py_repr(text: &str) -> String {
    let q = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(q);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

/// A line for `debug_take()` (`ocrtable.debug.append`).
pub fn debug(s: String) {
    let mut d = debug_list().lock();
    d.push(s);
    if d.len() > 5000 {
        d.drain(..1000);
    }
}

// --- pictures (Pillow's operations) ---------------------------------------------------

/// Pillow's `convert("L")` of packed RGB.
pub fn to_gray(rgb: &[u8], width: u32, height: u32) -> GrayImage {
    let mut out = GrayImage::new(width, height);
    for (i, p) in out.pixels_mut().enumerate() {
        let (r, g, b) = (rgb[i * 3] as u32, rgb[i * 3 + 1] as u32, rgb[i * 3 + 2] as u32);
        p.0[0] = ((r * 19595 + g * 38470 + b * 7471 + 0x8000) >> 16) as u8;
    }
    out
}

/// `image.crop((x0, y0, x1, y1))`: outside the picture is black.
pub fn crop(img: &GrayImage, x0: i64, y0: i64, x1: i64, y1: i64) -> GrayImage {
    let w = (x1 - x0).max(0) as u32;
    let h = (y1 - y0).max(0) as u32;
    let mut out = GrayImage::new(w, h);
    for y in 0..h {
        let sy = y0 + y as i64;
        if sy < 0 || sy >= img.height() as i64 {
            continue;
        }
        for x in 0..w {
            let sx = x0 + x as i64;
            if sx >= 0 && sx < img.width() as i64 {
                out.put_pixel(x, y, *img.get_pixel(sx as u32, sy as u32));
            }
        }
    }
    out
}

/// `image.resize((w, h))` (bicubic, Pillow's default).
pub fn resize(img: &GrayImage, w: u32, h: u32) -> GrayImage {
    if img.width() == 0 || img.height() == 0 {
        return GrayImage::new(w.max(1), h.max(1));
    }
    image::imageops::resize(img, w.max(1), h.max(1), image::imageops::FilterType::CatmullRom)
}

/// `ImageOps.invert`.
pub fn invert(img: &GrayImage) -> GrayImage {
    let mut o = img.clone();
    for p in o.pixels_mut() {
        p.0[0] = 255 - p.0[0];
    }
    o
}

/// `ImageOps.autocontrast` (no cutoff).
pub fn autocontrast(img: &GrayImage) -> GrayImage {
    let (lo, hi) = img.pixels().fold((255u8, 0u8), |(lo, hi), p| (lo.min(p.0[0]), hi.max(p.0[0])));
    if hi <= lo {
        return img.clone();
    }
    let scale = 255.0 / (hi - lo) as f64;
    let offset = -(lo as f64) * scale;
    let mut o = img.clone();
    for p in o.pixels_mut() {
        p.0[0] = ((p.0[0] as f64 * scale + offset) as i64).clamp(0, 255) as u8;
    }
    o
}

/// `ImageFilter.MinFilter(3)`.
pub fn min_filter3(img: &GrayImage) -> GrayImage {
    let (w, h) = img.dimensions();
    let mut o = img.clone();
    for y in 0..h {
        for x in 0..w {
            let mut m = 255u8;
            for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    let (sx, sy) = ((x as i64 + dx).clamp(0, w as i64 - 1), (y as i64 + dy).clamp(0, h as i64 - 1));
                    m = m.min(img.get_pixel(sx as u32, sy as u32).0[0]);
                }
            }
            o.put_pixel(x, y, Luma([m]));
        }
    }
    o
}

/// `getbbox()`: (left, top, right, bottom) of the non-zero pixels.
pub fn bbox(img: &GrayImage) -> Option<(u32, u32, u32, u32)> {
    let mut b: Option<(u32, u32, u32, u32)> = None;
    for (x, y, p) in img.enumerate_pixels() {
        if p.0[0] != 0 {
            b = Some(match b {
                None => (x, y, x + 1, y + 1),
                Some((l, t, r, bo)) => (l.min(x), t.min(y), r.max(x + 1), bo.max(y + 1)),
            });
        }
    }
    b
}

fn paste(dst: &mut GrayImage, src: &GrayImage, x0: i64, y0: i64) {
    for (x, y, p) in src.enumerate_pixels() {
        let (dx, dy) = (x0 + x as i64, y0 + y as i64);
        if dx >= 0 && dy >= 0 && (dx as u32) < dst.width() && (dy as u32) < dst.height() {
            dst.put_pixel(dx as u32, dy as u32, *p);
        }
    }
}

// --- the text recognition -----------------------------------------------------------

/// What reads a picture instead of Windows' text recognition (tests and
/// parity harnesses: answers kept from the Python side).
pub type Recogniser = std::sync::Arc<dyn Fn(&GrayImage) -> Result<Vec<W>, String> + Send + Sync>;

fn recogniser() -> &'static RwLock<Option<Recogniser>> {
    static R: OnceLock<RwLock<Option<Recogniser>>> = OnceLock::new();
    R.get_or_init(|| RwLock::new(None))
}

/// Every picture read by `f` from now on (None: Windows' text recognition again).
pub fn set_recogniser(f: Option<Recogniser>) {
    *recogniser().write() = f;
}

/// One picture's words (`_ocr.words(image)`): (text, x, y, width, height).
pub fn ocr(img: &GrayImage) -> Result<Vec<W>, String> {
    if let Some(f) = recogniser().read().clone() {
        return f(img);
    }
    scc_ocr::word_boxes(img.as_raw(), img.width() as usize, img.height() as usize, 1, img.width() as usize).map_err(|e| e.to_string())
}

/// The screenshot's words in its own pixels. It's read twice (as it is, and
/// as dark text on white, enlarged as far as Windows allows); the reading
/// with more player rows is kept.
pub fn ocr_words(image: &GrayImage) -> Result<Vec<W>, String> {
    let scale = 2.0f64.min(MAX_SIDE / image.width().max(image.height()).max(1) as f64);
    let big = resize(image, (image.width() as f64 * scale) as u32, (image.height() as f64 * scale) as u32);
    let mut best: Vec<W> = Vec::new();
    for v in [big.clone(), invert(&autocontrast(&big))] {
        let words: Vec<W> = ocr(&v)?.into_iter().map(|(t, x, y, w, h)| (t, x / scale, y / scale, w / scale, h / scale)).collect();
        if candidates(&words, false).len() > candidates(&best, false).len() {
            best = words;
        }
    }
    Ok(best)
}

/// One quick reading of the whole picture: enough to tell whether a
/// scoreboard is on it.
pub fn quick_words(image: &GrayImage, width: f64) -> Result<Vec<W>, String> {
    let scale = 1.0f64.min(width / image.width().max(1) as f64);
    let small = if scale < 1.0 {
        resize(image, (image.width() as f64 * scale) as u32, (image.height() as f64 * scale) as u32)
    } else {
        image.clone()
    };
    Ok(ocr(&small)?.into_iter().map(|(t, x, y, w, h)| (t, x / scale, y / scale, w / scale, h / scale)).collect())
}

// --- lines, rows, names --------------------------------------------------------------

/// `statistics.median`.
pub fn median(v: impl IntoIterator<Item = f64>) -> f64 {
    let mut v: Vec<f64> = v.into_iter().collect();
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

fn digits_map(c: char) -> char {
    match c {
        'O' | 'o' | 'Q' => '0',
        'l' | 'I' | '|' | 'i' => '1',
        'S' => '5',
        'B' => '8',
        'Z' | 'z' => '2',
        'g' => '9',
        c => c,
    }
}

fn translate(t: &str) -> String {
    t.chars().map(digits_map).collect()
}

/// "12,345" -> 12345; None if it isn't a number.
pub fn number(text: &str) -> Option<i64> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[0-9][0-9,.' ]*$").unwrap());
    let t = translate(text.trim());
    if !re.is_match(&t) {
        return None;
    }
    t.chars().filter(|c| c.is_ascii_digit()).collect::<String>().parse().ok()
}

/// A line of words: its middle (y) and its words left to right.
#[derive(Clone, Debug)]
pub struct Line {
    pub y: f64,
    pub words: Vec<W>,
}

/// Words in lines, top to bottom, each left to right.
pub fn lines(words: &[W]) -> Vec<Line> {
    if words.is_empty() {
        return vec![];
    }
    let tall = {
        let m = median(words.iter().map(|w| w.4));
        if m == 0.0 {
            1.0
        } else {
            m
        }
    };
    let mut sorted: Vec<&W> = words.iter().collect();
    sorted.sort_by(|a, b| (a.2 + a.4 / 2.0).partial_cmp(&(b.2 + b.4 / 2.0)).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<Line> = Vec::new();
    for w in sorted {
        let yc = w.2 + w.4 / 2.0;
        match out.iter_mut().find(|l| (l.y - yc).abs() < tall * 0.6) {
            Some(l) => l.words.push(w.clone()),
            None => out.push(Line { y: yc, words: vec![w.clone()] }),
        }
    }
    for l in &mut out {
        l.words.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    }
    out
}

/// A line can be two tables' rows side by side: split it at a big gap before
/// a name (words that aren't numbers after numbers).
pub fn split_rows(line: &Line, tall: f64) -> Vec<Vec<W>> {
    let mut parts = Vec::new();
    let mut cur: Vec<W> = Vec::new();
    for w in &line.words {
        if let Some(last) = cur.last() {
            if number(&w.0).is_none() && number(&last.0).is_some() && w.1 - (last.1 + last.3) > tall * 3.0 {
                parts.push(std::mem::take(&mut cur));
            }
        }
        cur.push(w.clone());
    }
    parts.push(cur);
    parts
}

/// The line's words with numbers split by the recognition joined up again ("12" ",345").
pub fn tokens(words: &[W]) -> Vec<W> {
    let mut out: Vec<W> = Vec::new();
    for w in words {
        let t = &w.0;
        if let Some(p) = out.last() {
            if number(t).is_some()
                && number(&p.0).is_some()
                && (p.0.ends_with(',') || p.0.ends_with('.') || t.starts_with(',') || t.starts_with('.'))
            {
                let p = out.pop().unwrap();
                out.push((format!("{}{}", p.0, t), p.1, p.2, w.1 + w.3 - p.1, p.4.max(w.4)));
                continue;
            }
        }
        out.push(w.clone());
    }
    out
}

/// Not part of a name: a number (the ultimate charge), or one or two stray
/// letters (the recognition reading an icon; BattleTags have 3+).
pub fn junk(t: &W) -> bool {
    number(&t.0).is_some() || t.0.trim().chars().count() <= 2
}

fn tall_of(words: &[W]) -> f64 {
    let m = median(words.iter().map(|w| w.4));
    if m == 0.0 {
        1.0
    } else {
        m
    }
}

/// How many lines look like a player's row on a scoreboard: a name and at
/// least `numbers` numbers after it.
pub fn board_rows(words: &[W], numbers: usize) -> usize {
    if words.is_empty() {
        return 0;
    }
    let tall = tall_of(words);
    let mut n = 0;
    for line in lines(words) {
        for part in split_rows(&line, tall) {
            let toks = tokens(&part);
            let start = toks.iter().position(|t| !junk(t)).unwrap_or(toks.len());
            let toks = &toks[start..];
            let first = toks.iter().position(|t| number(&t.0).is_some());
            if let Some(f) = first.filter(|f| *f > 0) {
                if toks[f..].iter().filter(|t| number(&t.0).is_some()).count() >= numbers {
                    n += 1;
                }
            }
        }
    }
    n
}

/// A line that could be a player's.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub name: String,
    pub y: f64,
    pub h: f64,
    pub x: f64,
    pub name_end: f64,
    pub numbers: bool,
    pub numbers_only: bool,
}

/// The lines that could be a player's: a name, then at least one number
/// (`any_line`: or no number read at all). `numbers_only`: a line of numbers
/// whose name wasn't read with them.
pub fn candidates(words: &[W], any_line: bool) -> Vec<Candidate> {
    let mut out = Vec::new();
    if words.is_empty() {
        return out;
    }
    let tall = tall_of(words);
    for line in lines(words) {
        for part in split_rows(&line, tall) {
            let all_toks = tokens(&part);
            let start = all_toks.iter().position(|t| !junk(t)).unwrap_or(all_toks.len());
            let toks = &all_toks[start..];
            let first = toks.iter().position(|t| number(&t.0).is_some());
            let pool: &[W] = match first {
                None if any_line => toks,
                None => &[],
                Some(f) => &toks[..f],
            };
            let name: Vec<&W> = pool.iter().filter(|t| !t.0.ends_with('%')).collect();
            if !name.is_empty() {
                let last = name[name.len() - 1];
                out.push(Candidate {
                    name: name.iter().map(|t| t.0.as_str()).collect::<Vec<_>>().join(" "),
                    y: line.y,
                    h: median(name.iter().map(|t| t.4)),
                    x: name[0].1,
                    name_end: last.1 + last.3,
                    numbers: first.is_some(),
                    numbers_only: false,
                });
            } else if any_line && all_toks.iter().filter(|t| number(&t.0).is_some()).count() >= 2 {
                let nums: Vec<&W> = all_toks.iter().filter(|t| number(&t.0).is_some()).collect();
                out.push(Candidate {
                    name: String::new(),
                    y: line.y,
                    h: median(nums.iter().map(|t| t.4)),
                    x: nums[0].1,
                    name_end: 0.0,
                    numbers: true,
                    numbers_only: true,
                });
            }
        }
    }
    out
}

// --- each row's numbers, cut out and read again ------------------------------

/// The strip's commonest brightness (its median).
pub fn background(strip: &GrayImage) -> u8 {
    let mut hist = [0u64; 256];
    for p in strip.pixels() {
        hist[p.0[0] as usize] += 1;
    }
    let half = hist.iter().sum::<u64>() as f64 / 2.0;
    let mut acc = 0u64;
    for (v, n) in hist.iter().enumerate() {
        acc += n;
        if acc as f64 >= half {
            return v as u8;
        }
    }
    0
}

/// The strip's text as a mask (255 = text): whatever differs a lot from the
/// strip's background, lighter or darker.
pub fn ink(strip: &GrayImage) -> GrayImage {
    let bg = background(strip) as i32;
    let mut o = strip.clone();
    for p in o.pixels_mut() {
        p.0[0] = if (p.0[0] as i32 - bg).abs() > 70 { 255 } else { 0 };
    }
    o
}

/// The strip's separate words (numbers): [(x0, x1)], left to right.
pub fn blobs(strip: &GrayImage, tall: f64) -> Vec<(u32, u32)> {
    let mask = ink(strip);
    let (w, h) = mask.dimensions();
    let cols: Vec<u64> = (0..w).map(|x| (0..h).filter(|y| mask.get_pixel(x, *y).0[0] != 0).count() as u64).collect();
    let join = 3.0f64.max(tall * 0.45);
    let mut out = Vec::new();
    let (mut start, mut end, mut gap): (Option<usize>, usize, usize) = (None, 0, 0);
    let total = cols.len() + (join + 2.0) as usize;
    for x in 0..total {
        let c = cols.get(x).copied().unwrap_or(0);
        if c > 0 {
            if start.is_none() {
                start = Some(x);
            }
            gap = 0;
            end = x;
        } else if let Some(s) = start {
            gap += 1;
            if gap as f64 > join {
                let ink_sum: u64 = cols[s..=end].iter().sum();
                // (text, not a block of another colour: not too wide, not solid)
                if ink_sum >= 6 && 2 <= end - s && (end - s) as f64 <= tall * 8.0 && (ink_sum as f64) < 0.7 * h as f64 * (end + 1 - s) as f64 {
                    out.push((s as u32, end as u32 + 1));
                }
                start = None;
            }
        }
    }
    out
}

/// Each number cut out of the strip: black on white, 48 pixels high.
pub fn pieces(strip: &GrayImage, spans: &[(u32, u32)]) -> Vec<GrayImage> {
    let mask = ink(strip);
    let bg = background(strip) as i32;
    let mut contrast = strip.clone();
    for p in contrast.pixels_mut() {
        p.0[0] = (((p.0[0] as i32 - bg).abs() * 255) / 110).min(255) as u8;
    }
    let h = mask.height() as i64;
    spans
        .iter()
        .map(|&(x0, x1)| {
            let b = bbox(&crop(&mask, x0 as i64, 0, x1 as i64, h)).unwrap_or((0, 0, x1 - x0, h as u32));
            let c = crop(&contrast, x0 as i64, (b.1 as i64 - 2).max(0), x1 as i64, (b.3 as i64 + 2).min(h));
            let scale = 48.0 / c.height().max(1) as f64;
            invert(&resize(&c, ((c.width() as f64 * scale) as u32).max(1), 48))
        })
        .collect()
}

/// A lone digit (narrower than ~3/4 of its height).
pub fn single(piece: &GrayImage) -> bool {
    (piece.width() as f64) < piece.height() as f64 * 0.75
}

/// The piece as VARIANTS[n] writes it, and whether it's repeated.
pub fn variant(piece: &GrayImage, n: usize) -> (GrayImage, bool) {
    let (repeat, height, thick) = VARIANTS[n];
    let repeat = repeat || single(piece);
    let mut p = piece.clone();
    if height != p.height() {
        p = resize(&p, (p.width() * height / p.height().max(1)).max(1), height);
    }
    if thick {
        p = min_filter3(&p);
    }
    (p, repeat)
}

fn draw_text(img: &mut GrayImage, x: f64, baseline: f64, size: f64, text: &str) -> f64 {
    use ab_glyph::{Font, ScaleFont};
    let Some(f) = font() else { return 0.0 };
    let scale = ab_glyph::PxScale::from(size as f32 * f.height_unscaled() / f.units_per_em().unwrap_or(1000.0));
    let sf = f.as_scaled(scale);
    let mut caret = x as f32;
    let mut last: Option<ab_glyph::GlyphId> = None;
    for ch in text.chars() {
        let id = f.glyph_id(ch);
        if let Some(l) = last {
            caret += sf.kern(l, id);
        }
        let g = id.with_scale_and_position(scale, ab_glyph::point(caret, baseline as f32));
        if let Some(o) = f.outline_glyph(g) {
            let bb = o.px_bounds();
            o.draw(|gx, gy, cov| {
                let (px, py) = (bb.min.x as i64 + gx as i64, bb.min.y as i64 + gy as i64);
                if px >= 0 && py >= 0 && (px as u32) < img.width() && (py as u32) < img.height() {
                    let old = img.get_pixel(px as u32, py as u32).0[0] as f32;
                    let v = old * (1.0 - cov.clamp(0.0, 1.0));
                    img.put_pixel(px as u32, py as u32, Luma([v.round() as u8]));
                }
            });
        }
        caret += sf.h_advance(id);
        last = Some(id);
    }
    caret as f64 - x
}

fn text_length(size: f64, text: &str) -> f64 {
    let mut scratch = GrayImage::new(1, 1);
    draw_text(&mut scratch, 0.0, -1000.0, size, text)
}

/// One number between two label words ("max 5 max"), so it's read as part
/// of a line; a single digit is written TIMES times.
pub fn compose(piece: &GrayImage, repeat: Option<bool>) -> GrayImage {
    let hh = piece.height();
    let mut piece = piece.clone();
    if repeat.unwrap_or_else(|| single(&piece)) {
        let step = piece.width() + 2.max(hh / 10);
        let mut many = GrayImage::from_pixel(step * (TIMES as u32 - 1) + piece.width(), hh, Luma([255]));
        for i in 0..TIMES as u32 {
            paste(&mut many, &piece, (i * step) as i64, 0);
        }
        piece = many;
    }
    let size = (hh as f64 * 0.72).floor();
    let lw = text_length(size, LABEL) as u32;
    let gap = (hh as f64 * 0.6) as u32;
    let width = 40 + lw + gap + piece.width() + gap + lw + 40;
    let mut img = GrayImage::from_pixel(width, hh + 60, Luma([255]));
    draw_text(&mut img, 40.0, 30.0 + hh as f64, size, LABEL);
    paste(&mut img, &piece, (40 + lw + gap) as i64, 30);
    draw_text(&mut img, (40 + lw + gap + piece.width() + gap) as f64, 30.0 + hh as f64, size, LABEL);
    img
}

/// The number in a composed line's words (None: not read). `repeated`: it
/// was written TIMES times; all the copies have to agree.
pub fn read_number(words: &[W], repeated: bool) -> Option<i64> {
    static TRIM: OnceLock<Regex> = OnceLock::new();
    let trim = TRIM.get_or_init(|| Regex::new(r"^[^\dOoQlI|SBZzg]+|[^\dOoQlI|SBZzg,.]+$").unwrap());
    let mut kept: Vec<&W> = words.iter().filter(|w| w.0 == LABEL || translate(&w.0).chars().any(|c| c.is_ascii_digit())).collect();
    kept.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let joined: String = kept.iter().map(|w| w.0.as_str()).collect();
    let text = joined.replace(LABEL, " ").trim().to_string();
    let mut text = trim.replace_all(&text, "").replace(' ', "");
    if repeated {
        let digits: String = translate(&text).chars().filter(|c| c.is_ascii_digit()).collect();
        let n = digits.len() / TIMES;
        if n == 0 || digits.len() % TIMES != 0 || digits != digits[..n].repeat(TIMES) {
            return None;
        }
        text = digits[..n].to_string();
    }
    number(&text)
}

/// A name the first reading missed: its part of the row read on its own, enlarged.
fn read_name(image: &GrayImage, x0: f64, x1: f64, y: f64, h: f64) -> Result<String, String> {
    let c = crop(image, x0.max(0.0) as i64, (y - h * 1.3).max(0.0) as i64, x1 as i64, (image.height() as f64).min(y + h * 0.6) as i64);
    let c = resize(&c, c.width() * 2, c.height() * 2);
    let words: Vec<W> = ocr(&c)?.into_iter().filter(|w| !junk(w)).collect();
    let ls = lines(&words);
    Ok(ls.first().map(|l| l.words.iter().map(|w| w.0.as_str()).collect::<Vec<_>>().join(" ")).unwrap_or_default())
}

/// A player's row read from the picture: its name, where, and its numbers
/// (each with its x centre).
#[derive(Clone, Debug)]
pub struct Row {
    pub name: String,
    pub y: f64,
    pub x: f64,
    pub nums: Vec<(Option<i64>, f64)>,
}

/// The players' rows, read from the picture.
pub fn image_rows(image: &GrayImage, words: &[W]) -> Result<Vec<Row>, String> {
    let mut rows = Vec::new();
    let mut used: Vec<(f64, f64)> = Vec::new();
    let cands = candidates(words, true);
    let named: Vec<&Candidate> = cands.iter().filter(|c| !c.name.is_empty()).collect();
    let name_x = median(named.iter().map(|c| c.x));
    let name_end = median(named.iter().map(|c| c.name_end));
    let name_h = median(named.iter().map(|c| c.h));
    let mut order = cands.clone();
    order.sort_by(|a, b| {
        (a.numbers_only, !a.numbers).cmp(&(b.numbers_only, !b.numbers)).then(a.y.partial_cmp(&b.y).unwrap_or(std::cmp::Ordering::Equal))
    });
    for c in order {
        if used.iter().any(|(y, x)| ((x - c.x).abs() < 400.0 || c.numbers_only) && (c.y - y).abs() < c.h * 1.2) {
            debug(format!("skip {}@{:.0}: a row already read there", py_repr(&c.name), c.y));
            continue;
        }
        let mut c = c;
        if c.numbers_only {
            if named.is_empty() || c.x < name_end {
                debug(format!("skip numbers@{:.0}: x {:.0} < names' end {:.0}", c.y, c.x, name_end));
                continue;
            }
            let h = c.h.max(name_h);
            let name = read_name(image, name_x - 4.0, c.x - h, c.y, h)?;
            c = Candidate { x: name_x, name_end, h, name, ..c };
        }
        let top = (c.y - c.h * 0.9) as i64;
        let bottom = (c.y + c.h * 0.9) as i64;
        let left = (c.name_end + c.h * 0.3) as i64;
        let strip = crop(image, left, top.max(0), image.width() as i64, bottom.min(image.height() as i64));
        let mut spans = blobs(&strip, c.h);
        // (the row ends at a gap far wider than between its columns: another table)
        for i in 1..spans.len() {
            if (spans[i].0 as f64 - spans[i - 1].1 as f64) > c.h * 9.0 {
                spans.truncate(i);
                break;
            }
        }
        if spans.len() < 4 {
            debug(format!("skip {}@{:.0}: {} pieces", py_repr(&c.name), c.y, spans.len()));
            continue;
        }
        let mut values = Vec::new();
        for piece in pieces(&strip, &spans) {
            let mut value = None;
            for n in 0..VARIANTS.len() {
                let (p, repeat) = variant(&piece, n);
                if n > 0 && repeat && VARIANTS[n - 1].1 == VARIANTS[n].1 && VARIANTS[n - 1].2 == VARIANTS[n].2 && single(&piece) {
                    continue; // (the same as the last try)
                }
                let ws = ocr(&compose(&p, Some(repeat)))?;
                value = read_number(&ws, repeat);
                debug(format!("{}: {} -> {}", c.name, py_repr(&ws.iter().map(|w| w.0.as_str()).collect::<Vec<_>>().join(" ")), value.map_or("None".to_string(), |v| v.to_string())));
                if value.is_some() {
                    break;
                }
            }
            values.push(value);
        }
        if values.iter().filter(|v| v.is_some()).count() < 4 {
            continue; // (not a player's row)
        }
        used.push((c.y, c.x));
        let nums = values.iter().zip(&spans).map(|(v, (a, b))| (*v, left as f64 + (*a as f64 + *b as f64) / 2.0)).collect();
        rows.push(Row { name: c.name.clone(), y: c.y, x: c.x, nums });
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(t: &str, x: f64, y: f64) -> W {
        (t.into(), x, y, 10.0 * t.len() as f64, 20.0)
    }

    #[test]
    fn numbers_and_rows() {
        assert_eq!(number("12,345"), Some(12345));
        assert_eq!(number("O5"), Some(5));
        assert_eq!(number("abc"), None);
        let words = vec![
            w("Player1", 0.0, 0.0),
            w("12", 200.0, 2.0),
            w("5", 260.0, 1.0),
            w("1,", 300.0, 0.0),
            w("234", 320.0, 0.0),
            w("Another", 0.0, 50.0),
            w("3", 200.0, 50.0),
            w("ab", 0.0, 100.0),
        ];
        assert_eq!(board_rows(&words, 2), 1);
        let c = candidates(&words, false);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].name, "Player1");
        assert_eq!(tokens(&lines(&words)[0].words).iter().map(|t| t.0.clone()).collect::<Vec<_>>(), vec!["Player1", "12", "5", "1,234"]);
        assert_eq!(median([1.0, 2.0, 3.0, 4.0]), 2.5);
    }

    #[test]
    fn reading_a_composed_line() {
        let ws = |t: &[&str]| t.iter().enumerate().map(|(i, s)| (s.to_string(), i as f64 * 50.0, 0.0, 40.0, 20.0)).collect::<Vec<W>>();
        assert_eq!(read_number(&ws(&["max", "11,234", "max"]), false), Some(11234));
        assert_eq!(read_number(&ws(&["max", "555", "max"]), true), Some(5));
        assert_eq!(read_number(&ws(&["max", "556", "max"]), true), None);
        assert_eq!(read_number(&ws(&["max", "SSS", "max"]), true), Some(5));
    }

    #[test]
    fn cutting_numbers_out() {
        // dark strip, three light "numbers"
        let mut strip = GrayImage::from_pixel(200, 30, Luma([20]));
        for (x0, x1) in [(10u32, 20u32), (60, 75), (120, 128)] {
            for x in x0..x1 {
                for y in 8..22 {
                    if (x + y) % 3 != 0 {
                        strip.put_pixel(x, y, Luma([230]));
                    }
                }
            }
        }
        let spans = blobs(&strip, 20.0);
        assert_eq!(spans.len(), 3);
        let p = pieces(&strip, &spans);
        assert!(p.iter().all(|p| p.height() == 48));
        assert!(single(&p[2]));
        let (v, rep) = variant(&p[0], 2);
        assert_eq!(v.height(), 34);
        assert!(rep);
        let img = compose(&p[2], None);
        assert_eq!(img.height(), 48 + 60);
        // ("max" written each side, in the shell's Inter)
        let lw = text_length(34.0, LABEL);
        assert!(lw > 30.0 && lw < 90.0, "{}", lw);
        let dark_left = (0..60u32).flat_map(|x| (0..108u32).map(move |y| (x, y))).filter(|(x, y)| img.get_pixel(*x, *y).0[0] < 100).count();
        assert!(dark_left > 50, "{}", dark_left);
        assert_eq!(autocontrast(&strip).pixels().map(|p| p.0[0]).max(), Some(255));
    }
}
