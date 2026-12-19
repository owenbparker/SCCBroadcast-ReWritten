//! Port of apps/valhud/valhud/selectreader.py: agent select off the
//! observer's VALORANT screen.
//!
//! The screen shows DEFENDERS (teal, left) and ATTACKERS (red, right) across
//! the top with the phase timer between them, the map's loading art in the
//! middle, and five cards a side: the agent's bust portrait above a bar with
//! the player's name (white while hovering, the team's colour once locked).
//!
//! A reading is {"active", "map", "timer", "players": [{"team", "slot",
//! "agent", "locked", "name"}], "unread", "locked_count"} with team
//! "defenders" / "attackers".

use crate::np::{channel_means_f32, round_i, std_f32, sum_f32};
use crate::ocr::Ocr;
use crate::pil::{Filter, Image, Mode};
use crate::reader::{fit, ink, label, line, number, player_name, Frame};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

pub const SIDES: [&str; 2] = ["defenders", "attackers"];
pub const ICON: f64 = 220.0;
pub const ICON_Y0: f64 = 154.0;
pub const ROW_STEP: f64 = 160.0;
pub const SHOWN: (f64, f64) = (204.0 - 154.0, 322.0 - 154.0);
pub const NAME_Y: f64 = 339.0;
pub const MAP_BOX: (i64, i64, i64, i64) = (490, 224, 1430, 944);
pub const MAP_TEXT: (i64, i64, i64, i64) = (230, 200, 710, 470);
pub const MAP_K: i64 = 4;
pub const TIMER_BOX: (i64, i64, i64, i64) = (880, 40, 1040, 116);
pub const AGENT_MIN: f64 = 0.52;
pub const AGENT_MARGIN: f64 = 0.1;
pub const MAP_MIN: f32 = 0.6;
pub const MAP_MARGIN: f32 = 0.2;
pub const CONTENT_STD: f32 = 20.0;
pub const SEARCH: i64 = 2;
pub const WIDE: f64 = 96.0;
pub const WIDE_K: usize = 4;
pub const WIDE_SCALES: [f64; 10] = [0.84, 0.88, 0.92, 0.96, 1.0, 1.04, 1.08, 1.12, 1.16, 1.2];
pub const WIDE_MIN: f64 = 0.5;
pub const CALIBRATE_EVERY: f64 = 5.0;
pub const RECHECK: f64 = 2.0;

fn icon_x(side: &str) -> f64 {
    if side == "defenders" {
        50.0
    } else {
        1650.0
    }
}

fn name_x(side: &str) -> (f64, f64) {
    if side == "defenders" {
        (84.0, 392.0)
    } else {
        (1526.0, 1838.0)
    }
}

fn mean3(frame: &Frame, b: (i64, i64, i64, i64)) -> [f32; 3] {
    channel_means_f32(&frame.crop_box(b).rgb_pixels())
}

/// Is this the agent select screen?
pub fn on_screen(frame: &Frame) -> bool {
    let [r1, g1, _] = mean3(frame, (320, 20, 520, 60));
    let [r2, g2, _] = mean3(frame, (1420, 20, 1620, 60));
    let mid = mean3(frame, (890, 45, 1030, 105));
    let mn = mid[0].min(mid[1]).min(mid[2]);
    let mx = mid[0].max(mid[1]).max(mid[2]);
    g1 > 75.0 && g1 - r1 > 20.0 && r2 > 75.0 && r2 - g2 > 25.0 && mn > 140.0 && mx - mn < 25.0
}

/// One side's card column: scale and offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SideLayout {
    pub s: f64,
    pub dx: f64,
    pub dy: f64,
}

/// `Layout`: each side's card column (kept apart: the game doesn't always draw them alike).
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub defenders: SideLayout,
    pub attackers: SideLayout,
    pub searched_at: f64,
    pub wait: f64,
}

impl Default for Layout {
    fn default() -> Layout {
        let one = SideLayout { s: 1.0, dx: 0.0, dy: 0.0 };
        Layout { defenders: one, attackers: one, searched_at: 0.0, wait: CALIBRATE_EVERY }
    }
}

impl Layout {
    pub fn new() -> Layout {
        Layout::default()
    }

    pub fn side(&self, side: &str) -> &SideLayout {
        if side == "defenders" {
            &self.defenders
        } else {
            &self.attackers
        }
    }

    pub fn side_mut(&mut self, side: &str) -> &mut SideLayout {
        if side == "defenders" {
            &mut self.defenders
        } else {
            &mut self.attackers
        }
    }

    /// (s, dx, dy) set for both sides (Python's `layout.s = ...`).
    pub fn set_all(&mut self, s: f64, dx: f64, dy: f64) {
        self.defenders = SideLayout { s, dx, dy };
        self.attackers = SideLayout { s, dx, dy };
    }

    pub fn copy_side(&mut self, other: &Layout, side: &str) {
        *self.side_mut(side) = *other.side(side);
    }

    pub fn point(&self, side: &str, x: f64, y: f64) -> (f64, f64) {
        let d = self.side(side);
        let sign = if side == "defenders" { 1.0 } else { -1.0 };
        (960.0 + (x - 960.0) * d.s + d.dx * sign, 540.0 + (y - 540.0) * d.s + d.dy)
    }

    /// The portrait's box (x0, y0, size) on screen, in 1080p coordinates.
    pub fn icon(&self, side: &str, row: i64) -> (f64, f64, f64) {
        let size = ICON * self.side(side).s;
        if side == "defenders" {
            let (x0, y0) = self.point(side, icon_x(side), ICON_Y0 + ROW_STEP * row as f64);
            (x0, y0, size)
        } else {
            let (x1, y0) = self.point(side, icon_x(side) + ICON, ICON_Y0 + ROW_STEP * row as f64);
            (x1 - size, y0, size)
        }
    }

    /// A card's portrait was found at this box: that side's layout that puts it there.
    pub fn found(&mut self, side: &str, row: i64, x0: f64, y0: f64, size: f64) {
        let s = size / ICON;
        let sign = if side == "defenders" { 1.0 } else { -1.0 };
        let x = if side == "defenders" { icon_x(side) } else { icon_x(side) + ICON };
        let xs = if side == "defenders" { x0 } else { x0 + size };
        *self.side_mut(side) =
            SideLayout { s, dx: (xs - (960.0 + (x - 960.0) * s)) * sign, dy: y0 - (540.0 + (ICON_Y0 + ROW_STEP * row as f64 - 540.0) * s) };
    }
}

/// Every agent's bust as drawn on a side, at 1/k scale (`_bank`'s tuple):
/// each agent's mask (A x n, per pixel: the Python's W is it repeated for
/// the three channels), masked RGB (A x 3n), and per agent the values
/// compared (`n`, 3 a pixel), their sum and their spread (`sr`, `vr`).
/// float32, as the Python's arrays.
pub struct Bank {
    pub names: Vec<String>,
    pub mask: Vec<f32>,
    pub refs: Vec<f32>,
    pub n: Vec<f32>,
    pub sr: Vec<f32>,
    pub vr: Vec<f32>,
    pub h: usize,
    pub w: usize,
}

fn banks() -> &'static Mutex<HashMap<(String, usize), Arc<Bank>>> {
    static C: OnceLock<Mutex<HashMap<(String, usize), Arc<Bank>>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// `_bank(side, k)`.
pub fn bank(side: &str, k: usize) -> Arc<Bank> {
    let key = (side.to_string(), k);
    if let Some(b) = banks().lock().get(&key) {
        return b.clone();
    }
    let size = round_i(ICON / k as f64) as usize;
    let (top, bottom) = (round_i(SHOWN.0 / k as f64) as usize, round_i(SHOWN.1 / k as f64) as usize);
    let folder = crate::refs::web_dir().join("reader_refs").join("select").join("agents");
    let mut files: Vec<String> = std::fs::read_dir(&folder)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    files.sort();
    let (mut names, mut refs, mut mask) = (vec![], vec![], vec![]);
    let (mut ns, mut srs, mut vrs) = (vec![], vec![], vec![]);
    for name in files {
        if !name.ends_with(".png") {
            continue;
        }
        let Ok(img) = Image::open(&folder.join(&name)) else { continue };
        let mut img = img.convert(Mode::RGBA);
        if img.size() != (220, 220) {
            img = img.resize(220, 220, Filter::Lanczos);
        }
        if side == "attackers" {
            img = img.flip_lr();
        }
        let full: usize = (SHOWN.0 as usize..SHOWN.1 as usize).map(|y| (0..220).filter(|&x| img.px(x, y)[3] > 230).count()).sum();
        if full < 500 {
            continue;
        }
        if k != 1 {
            img = img.resize(size, size, Filter::Bilinear);
        }
        let (mut n, mut sr, mut rr) = (0.0f64, 0.0f64, 0.0f64);
        for y in top..bottom {
            for x in 0..size {
                let p = img.px(x, y);
                let m = if p[3] > 230 { 1.0f32 } else { 0.0 };
                mask.push(m);
                for &c in &p[..3] {
                    let v = c as f32 * m;
                    refs.push(v);
                    sr += v as f64;
                    rr += (v as f64) * (v as f64);
                }
                n += 3.0 * m as f64;
            }
        }
        ns.push(n as f32);
        srs.push(sr as f32);
        vrs.push((rr - sr * sr / n) as f32);
        names.push(name[..name.len() - 4].to_string());
    }
    let (h, w) = (bottom - top, size);
    let b = Arc::new(Bank { names, mask, refs, n: ns, sr: srs, vr: vrs, h, w });
    banks().lock().insert(key, b.clone());
    b
}

/// c (m x o) = a (m x k) . b^T (b: o x k), all row-major, float32.
fn sgemm_nt(a: &[f32], b: &[f32], c: &mut [f32], m: usize, k: usize, o: usize) {
    assert!(a.len() >= m * k && b.len() >= o * k && c.len() >= m * o);
    if m == 0 || o == 0 || k == 0 {
        c[..m * o].fill(0.0);
        return;
    }
    // SAFETY: the asserts above: the slices hold m*k, o*k and m*o values,
    // and the strides stay inside them.
    unsafe {
        matrixmultiply::sgemm(m, k, o, 1.0, a.as_ptr(), k as isize, 1, b.as_ptr(), 1, k as isize, 0.0, c.as_mut_ptr(), o as isize, 1);
    }
}

#[derive(Default)]
struct WindowBufs {
    flat: Vec<f32>,
    sum: Vec<f32>,
    sq: Vec<f32>,
}

thread_local! {
    // (reused: a few megabytes a search, not allocated and faulted in each time)
    static BUFS: std::cell::RefCell<WindowBufs> = std::cell::RefCell::new(WindowBufs::default());
}

/// Every h x w window of a region scored against every agent:
/// (scores (A x N) row-major, N, windows a row): `_scores(bank,
/// _windows(region, h, w))`, the same float32 arithmetic (the masked sums
/// of each window's values and squares, per pixel, then the three matrix
/// products).
fn scores(bank: &Bank, region: &Image) -> (Vec<f64>, usize, usize) {
    let (rh, rw) = (region.height, region.width);
    let (h, w) = (bank.h, bank.w);
    let ny = rh + 1 - h.min(rh + 1);
    let nx = rw + 1 - w.min(rw + 1);
    let o = ny * nx;
    let a = bank.names.len();
    if o == 0 || a == 0 {
        return (vec![], o, nx);
    }
    let px = region.rgb_pixels();
    let n = h * w;
    // The region once as per-pixel channel sums and sums of squares.
    let mut psum = vec![0f32; rh * rw];
    let mut psq = vec![0f32; rh * rw];
    for (i, p) in px.chunks_exact(3).enumerate() {
        let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
        psum[i] = r + g + b;
        psq[i] = r * r + g * g + b * b;
    }
    let mut sc = vec![0f32; a * o];
    let mut q = vec![0f32; a * o];
    let mut rc = vec![0f32; a * o];
    BUFS.with(|bufs| {
        let mut bufs = bufs.borrow_mut();
        let WindowBufs { flat, sum, sq } = &mut *bufs;
        flat.resize(o * 3 * n, 0.0);
        sum.resize(o * n, 0.0);
        sq.resize(o * n, 0.0);
        for y in 0..ny {
            for x in 0..nx {
                let wi = y * nx + x;
                for yy in 0..h {
                    let src = (y + yy) * rw + x;
                    let dst = wi * n + yy * w;
                    for (d, s) in flat[3 * dst..3 * (dst + w)].iter_mut().zip(&px[3 * src..3 * (src + w)]) {
                        *d = *s as f32;
                    }
                    sum[dst..dst + w].copy_from_slice(&psum[src..src + w]);
                    sq[dst..dst + w].copy_from_slice(&psq[src..src + w]);
                }
            }
        }
        sgemm_nt(&bank.mask, &sum[..o * n], &mut sc, a, n, o);
        sgemm_nt(&bank.mask, &sq[..o * n], &mut q, a, n, o);
        sgemm_nt(&bank.refs, &flat[..o * 3 * n], &mut rc, a, 3 * n, o);
    });
    let mut out = vec![0f64; a * o];
    for i in 0..a {
        let (nn, sr, vr) = (bank.n[i], bank.sr[i], bank.vr[i]);
        for j in 0..o {
            let k = i * o + j;
            let vc = q[k] - sc[k] * sc[k] / nn;
            let cov = rc[k] - sc[k] * sr / nn;
            let d = (vc.max(1e-6) * vr).sqrt();
            out[k] = (cov / d) as f64;
        }
    }
    (out, o, nx)
}

/// `_best(scores)`: (best score, agent index, window index, runner-up score).
fn best(s: &[f64], a: usize, n: usize) -> (f64, usize, usize, f64) {
    if a == 0 || n == 0 {
        return (f64::NEG_INFINITY, 0, 0, 0.0);
    }
    let mut wi = 0;
    let mut wbest = f64::NEG_INFINITY;
    for j in 0..n {
        let m = (0..a).map(|i| s[i * n + j]).fold(f64::NEG_INFINITY, f64::max);
        if m > wbest {
            wbest = m;
            wi = j;
        }
    }
    let col: Vec<f64> = (0..a).map(|i| s[i * n + wi]).collect();
    let mut order: Vec<usize> = (0..a).collect();
    order.sort_by(|x, y| col[*y].partial_cmp(&col[*x]).unwrap_or(std::cmp::Ordering::Equal));
    (col[order[0]], order[0], wi, if a > 1 { col[order[1]] } else { 0.0 })
}

/// `_match(frame, side, row, layout, search)`: (agent or "", score).
pub fn match_card(frame: &Frame, side: &str, row: i64, layout: &Layout, search: i64) -> (String, f64) {
    let b = bank(side, 1);
    let (h, w) = (b.h, b.w);
    let (x0, y0, size) = layout.icon(side, row);
    let k = size / ICON;
    let m = search as f64;
    let region = frame.crop_f(x0 - m * k, y0 + (SHOWN.0 - m) * k, x0 + (ICON + m) * k, y0 + (SHOWN.1 + m) * k, (w + 2 * search as usize, h + 2 * search as usize));
    let (s, n, _) = scores(&b, &region);
    let (score, a, _, runner_up) = best(&s, b.names.len(), n);
    let agent = if score >= AGENT_MIN && score - runner_up >= AGENT_MARGIN { b.names[a].clone() } else { String::new() };
    (agent, score)
}

pub fn has_portrait(frame: &Frame, side: &str, row: i64, layout: &Layout) -> bool {
    let (x0, y0, size) = layout.icon(side, row);
    let k = size / ICON;
    let crop = frame.crop_f(x0, y0 + SHOWN.0 * k, x0 + size, y0 + SHOWN.1 * k, (220, (SHOWN.1 - SHOWN.0) as usize));
    let g: Vec<f32> = crop.l_pixels().iter().map(|&v| v as f32).collect();
    std_f32(&g) >= CONTENT_STD
}

/// `find_card(frame, side, row, layout)`: where a card's portrait really is
/// (x0, y0, size), or None.
pub fn find_card(frame: &Frame, side: &str, row: i64, layout: &Layout) -> Option<(f64, f64, f64)> {
    let small = bank(side, WIDE_K);
    let (h, w) = (small.h, small.w);
    let (x0, y0, size) = layout.icon(side, row);
    let mut found_best: Option<(f64, f64, f64, f64)> = None;
    for f in WIDE_SCALES {
        let s = size * f / ICON;
        let k = s * WIDE_K as f64;
        let pad = WIDE / k;
        let bx = (x0 - WIDE, y0 + SHOWN.0 * s - WIDE, x0 + ICON * s + WIDE, y0 + SHOWN.1 * s + WIDE);
        let out = (round_i(w as f64 + 2.0 * pad) as usize, round_i(h as f64 + 2.0 * pad) as usize);
        let region = frame.crop_f(bx.0, bx.1, bx.2, bx.3, out);
        let (sc, n, nx) = scores(&small, &region);
        let (score, _, i, _) = best(&sc, small.names.len(), n);
        if found_best.map(|b| score > b.0).unwrap_or(true) {
            let (iy, ix) = (i / nx.max(1), i % nx.max(1));
            let px = bx.0 + ix as f64 * (bx.2 - bx.0) / out.0 as f64;
            let py = bx.1 + iy as f64 * (bx.3 - bx.1) / out.1 as f64 - SHOWN.0 * s;
            found_best = Some((score, px, py, ICON * s));
        }
    }
    let bestv = found_best?;
    if bestv.0 < WIDE_MIN {
        return None;
    }
    let b = bank(side, 1);
    let (hh, ww) = (b.h, b.w);
    let m = 4.0;
    let mut found: Option<(f64, f64, f64, f64)> = None;
    let (cx, cy) = (bestv.1 + bestv.3 / 2.0, bestv.2 + bestv.3 / 2.0);
    for f in [0.97, 0.98, 0.99, 1.0, 1.01, 1.02, 1.03] {
        let sz = bestv.3 * f;
        let (x0, y0, k) = (cx - sz / 2.0, cy - sz / 2.0, sz / ICON);
        let region = frame.crop_f(x0 - m * k, y0 + (SHOWN.0 - m) * k, x0 + (ICON + m) * k, y0 + (SHOWN.1 + m) * k, (ww + 8, hh + 8));
        let (sc, n, nx) = scores(&b, &region);
        let (score, _, i, runner_up) = best(&sc, b.names.len(), n);
        if score >= AGENT_MIN && score - runner_up >= AGENT_MARGIN && found.map(|f| score > f.0).unwrap_or(true) {
            let (iy, ix) = (i / nx.max(1), i % nx.max(1));
            found = Some((score, x0 + (ix as f64 - m) * k, y0 + (iy as f64 - m) * k, sz));
        }
    }
    found.map(|f| (f.1, f.2, f.3))
}

/// `find_layout(frame, layout, unread)`: a new layout from unread cards, or None.
pub fn find_layout(frame: &Frame, layout: &Layout, unread: &[(String, i64)]) -> Option<(Layout, String)> {
    for (side, row) in unread {
        let Some(bx) = find_card(frame, side, *row, layout) else { continue };
        let mut trial = Layout::new();
        for other in SIDES {
            trial.copy_side(layout, other);
        }
        trial.found(side, *row, bx.0, bx.1, bx.2);
        let mut others: Vec<i64> = unread.iter().filter(|(s, r)| s == side && r != row).map(|(_, r)| *r).collect();
        others.sort_by_key(|r| -(r - row).abs());
        if let Some(&other) = others.first() {
            if let Some(b2) = find_card(frame, side, other, &trial) {
                if (b2.2 / bx.2 - 1.0).abs() < 0.05 {
                    let s = (b2.1 - bx.1) / (ROW_STEP * (other - row) as f64);
                    if (s / trial.side(side).s - 1.0).abs() < 0.1 {
                        let size = ICON * s;
                        trial.found(side, *row, bx.0 + (bx.2 - size) / 2.0, bx.1 + (bx.2 - size) / 2.0, size);
                    }
                }
            }
        }
        return Some((trial, side.clone()));
    }
    None
}

/// The agent on a card, or "".
pub fn card_agent(frame: &Frame, side: &str, row: i64, layout: Option<&Layout>) -> String {
    match layout {
        Some(l) => match_card(frame, side, row, l, SEARCH).0,
        None => match_card(frame, side, row, &Layout::new(), SEARCH).0,
    }
}

/// Locked in: the name is in the team's colour (white while hovering).
pub fn card_locked(frame: &Frame, side: &str, row: i64, layout: &Layout) -> bool {
    let (x0, x1) = name_x(side);
    let y = NAME_Y + ROW_STEP * row as f64;
    let (a, b0) = layout.point(side, x0, y - 8.0);
    let (c, b1) = layout.point(side, x1, y + 8.0);
    let img = frame.crop_f(a.min(c), b0, a.max(c), b1, ((x1 - x0) as usize, 16));
    let px = img.rgb_pixels();
    let mut white = 0;
    let mut tinted = 0;
    for p in px.chunks_exact(3) {
        let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
        if r.min(g).min(b) > 170 {
            white += 1;
        }
        let t = if side == "defenders" { g > 130 && b > 100 && g - r > 50 } else { r > 130 && r - g > 50 && r - b > 40 };
        tinted += t as i32;
    }
    tinted >= 6 && tinted > white
}

pub const LOCK_SQUARE_Y: (i64, i64) = (68, 83);

fn lock_squares(side: &str) -> [i64; 5] {
    if side == "defenders" {
        [68, 124, 180, 236, 292]
    } else {
        [1628, 1684, 1740, 1796, 1852]
    }
}

/// `locked_count(frame)`: {side: how many of its players have locked in}.
pub fn locked_count(frame: &Frame) -> Map<String, Value> {
    let (y0, y1) = LOCK_SQUARE_Y;
    let mut out = Map::new();
    for side in SIDES {
        let (mut n, mut ok) = (0, true);
        for x in lock_squares(side) {
            let m = mean3(frame, (x - 7, y0, x + 8, y1));
            let (r, g, b) = (m[0] as f64, m[1] as f64, m[2] as f64);
            let filled = if side == "defenders" { g > 170.0 && g - r > 60.0 && b > 130.0 } else { r > 200.0 && r - g > 100.0 && r - b > 100.0 };
            let (mn, mx) = (r.min(g).min(b), r.max(g).max(b));
            let grey = 110.0 <= mn && mx <= 175.0 && mx - mn <= 30.0;
            if filled {
                n += 1;
            } else if !grey {
                ok = false;
            }
        }
        if ok {
            out.insert(side.into(), json!(n));
        }
    }
    out
}

/// `cams.normalise(text)`: letters and digits only, lower case, ASCII, the
/// look-alike digits as letters.
pub fn normalise(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let ascii: String = text.nfkd().filter(|c| c.is_ascii()).collect();
    ascii
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .map(|c| match c {
            '0' => 'o',
            '1' => 'l',
            '5' => 's',
            '8' => 'b',
            c => c,
        })
        .collect()
}

/// `snap_name(text, known)`: a name read off a card, as it's known to be
/// written, when the read is plainly that name; None when it isn't.
pub fn snap_name(text: &str, known: &[String]) -> Option<String> {
    let r = normalise(text);
    if r.chars().count() < 2 || known.is_empty() {
        return None;
    }
    let mut names: Vec<(String, String)> = vec![];
    for k in known {
        let n = normalise(k);
        if n.chars().count() >= 2 && !names.iter().any(|(m, _)| *m == n) {
            names.push((n, k.split('#').next().unwrap_or("").trim().to_string()));
        }
    }
    if let Some((_, v)) = names.iter().find(|(n, _)| *n == r) {
        return Some(v.clone());
    }
    let starts: Vec<&(String, String)> = names.iter().filter(|(n, _)| r.chars().count() >= 3 && n.starts_with(&r)).collect();
    if starts.len() == 1 {
        return Some(starts[0].1.clone());
    }
    let mut scores: Vec<(f64, &String, &String)> = names.iter().map(|(n, v)| (crate::difflib::ratio(&r, n), n, v)).collect();
    scores.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| b.1.cmp(a.1)));
    if r.chars().count() >= 4 && !scores.is_empty() && scores[0].0 >= 0.84 && (scores.len() == 1 || scores[0].0 - scores[1].0 >= 0.12) {
        return Some(scores[0].2.clone());
    }
    None
}

fn maps() -> &'static Vec<(String, usize, usize, Vec<f32>)> {
    static M: OnceLock<Vec<(String, usize, usize, Vec<f32>)>> = OnceLock::new();
    M.get_or_init(|| {
        let folder = crate::refs::web_dir().join("reader_refs").join("select").join("maps");
        let mut files: Vec<String> = std::fs::read_dir(&folder)
            .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        files.sort();
        files
            .into_iter()
            .filter(|n| n.ends_with(".png"))
            .filter_map(|n| {
                let g = Image::open(&folder.join(&n)).ok()?.convert(Mode::L);
                Some((n[..n.len() - 4].to_string(), g.width, g.height, g.data.iter().map(|&v| v as f32).collect()))
            })
            .collect()
    })
}

/// selectreader `_ncc(a, b)` in float32, as numpy works it out.
fn ncc_f32(a: &[f32], b: &[f32]) -> f32 {
    let ma = crate::np::mean_f32(a);
    let mb = crate::np::mean_f32(b);
    let a: Vec<f32> = a.iter().map(|v| v - ma).collect();
    let b: Vec<f32> = b.iter().map(|v| v - mb).collect();
    let aa: Vec<f32> = a.iter().map(|v| v * v).collect();
    let bb: Vec<f32> = b.iter().map(|v| v * v).collect();
    let d = (sum_f32(&aa) * sum_f32(&bb)).sqrt();
    if d != 0.0 {
        let ab: Vec<f32> = a.iter().zip(&b).map(|(x, y)| x * y).collect();
        sum_f32(&ab) / d
    } else {
        0.0
    }
}

/// `read_map(frame)`: the map in the middle, or "".
pub fn read_map(frame: &Frame) -> String {
    let (x0, y0, x1, y1) = MAP_BOX;
    let size = (((x1 - x0) / MAP_K) as usize, ((y1 - y0) / MAP_K) as usize);
    let art = frame.crop(x0, y0, x1, y1).convert(Mode::L).resize(size.0, size.1, Filter::Bilinear);
    let (tx0, ty0, tx1, ty1) = (MAP_TEXT.0 / MAP_K, MAP_TEXT.1 / MAP_K, MAP_TEXT.2 / MAP_K, MAP_TEXT.3 / MAP_K);
    let keep = |i: usize| {
        let (x, y) = ((i % size.0) as i64, (i / size.0) as i64);
        !(y >= ty0 && y < ty1 && x >= tx0 && x < tx1)
    };
    let a: Vec<f32> = art.data.iter().enumerate().filter(|(i, _)| keep(*i)).map(|(_, &v)| v as f32).collect();
    let mut scores: Vec<(f32, &String)> = maps()
        .iter()
        .filter(|(_, w, h, _)| (*w, *h) == size)
        .map(|(name, _, _, r)| {
            let b: Vec<f32> = r.iter().enumerate().filter(|(i, _)| keep(*i)).map(|(_, &v)| v).collect();
            (ncc_f32(&a, &b), name)
        })
        .collect();
    scores.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| y.1.cmp(x.1)));
    if scores.is_empty() {
        return String::new();
    }
    let (bestv, name) = scores[0];
    let runner_up = if scores.len() > 1 { scores[1].0 } else { 0.0 };
    if bestv >= MAP_MIN && bestv - runner_up >= MAP_MARGIN {
        name.clone()
    } else {
        String::new()
    }
}

/// `_light_text(img, level)`: coloured or white text on a darker bar -> black on white, enlarged.
pub fn light_text(img: &Image, level: u8) -> Image {
    let px = img.rgb_pixels();
    let data: Vec<u8> = px.chunks_exact(3).map(|p| if p[0].max(p[1]).max(p[2]) >= level { 0 } else { 255 }).collect();
    let out = Image::from_raw(Mode::L, img.width, img.height, data);
    out.resize(out.width * 3, out.height * 3, Filter::Lanczos)
}

/// `read_timer(frame, ocr)`: the seconds left, or None.
pub fn read_timer(frame: &Frame, ocr: &dyn Ocr) -> anyhow::Result<Option<i64>> {
    let crop = frame.crop_box(TIMER_BOX);
    let digits = fit(&ink(&crop, 2, 235), 34);
    let l = line(&[label("time", 34), digits], 50, 14);
    let mut words = ocr.words(&l)?;
    words.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let text = words.iter().map(|w| w.0.as_str()).collect::<Vec<_>>().join(" ").to_lowercase();
    let value = text.split_once("time").and_then(|(_, rest)| number(rest));
    Ok(value.filter(|v| (0..=120).contains(v)))
}

/// Stand-ins for [`locked_count`] and [`read_name`] inside [`read`], on
/// this thread (the Python tests mock-patch those functions; these do the
/// same for the ported tests). None: the real one.
#[derive(Default)]
pub struct TestHooks {
    /// Stands in for the whole of [`read`] (the Python tests replace
    /// `selectreader.read`).
    pub read: Option<Box<dyn Fn() -> Option<Value>>>,
    pub locked_count: Option<Box<dyn Fn(&Frame) -> Map<String, Value>>>,
    pub read_name: Option<Box<dyn Fn(&str, i64) -> String>>,
}

thread_local! {
    static HOOKS: std::cell::RefCell<TestHooks> = std::cell::RefCell::new(TestHooks::default());
}

/// Sets this thread's [`TestHooks`] (`TestHooks::default()` to clear them).
pub fn set_test_hooks(hooks: TestHooks) {
    HOOKS.with(|h| *h.borrow_mut() = hooks);
}

fn hooked_locked_count(frame: &Frame) -> Map<String, Value> {
    HOOKS.with(|h| h.borrow().locked_count.as_ref().map(|f| f(frame))).unwrap_or_else(|| locked_count(frame))
}

fn hooked_read_name(frame: &Frame, side: &str, row: i64, ocr: &dyn Ocr, layout: &Layout) -> anyhow::Result<String> {
    match HOOKS.with(|h| h.borrow().read_name.as_ref().map(|f| f(side, row))) {
        Some(text) => Ok(text),
        None => read_name(frame, side, row, ocr, layout),
    }
}

/// `read_name(frame, side, row, ocr, layout)`.
pub fn read_name(frame: &Frame, side: &str, row: i64, ocr: &dyn Ocr, layout: &Layout) -> anyhow::Result<String> {
    let (x0, x1) = name_x(side);
    let y = NAME_Y + ROW_STEP * row as f64;
    let (a, b0) = layout.point(side, x0 - 26.0, y - 12.0);
    let (c, b1) = layout.point(side, x1, y + 12.0);
    let crop = frame.crop_f(a.min(c), b0, a.max(c), b1, ((x1 - x0 + 26.0) as usize, 24));
    let mut words = ocr.words(&light_text(&crop, 150))?;
    words.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    Ok(player_name(&words.iter().map(|w| w.0.as_str()).collect::<Vec<_>>().join(" ")))
}

/// What `read` remembers about the cards' names between frames (Python's
/// `names` dict and its ("checked"/"known"/"longer"/"tries", side, row) keys).
#[derive(Clone, Debug, Default)]
pub struct Names {
    pub name: HashMap<(String, i64), String>,
    pub checked: HashMap<(String, i64), f64>,
    pub known: HashMap<(String, i64), bool>,
    pub longer: HashMap<(String, i64), Vec<String>>,
    pub tries: HashMap<(String, i64), Vec<String>>,
}

impl Names {
    pub fn clear(&mut self) {
        *self = Names::default();
    }
}

fn now() -> f64 {
    crate::now()
}

/// `read(image, ocr, names, layout, known)`: the agent select reading for a
/// frame, or None when it isn't agent select.
pub fn read(frame: &Frame, ocr: Option<&dyn Ocr>, names: &mut Names, layout: Option<&mut Layout>, known: &[String]) -> anyhow::Result<Option<Value>> {
    if let Some(r) = HOOKS.with(|h| h.borrow().read.as_ref().map(|f| f())) {
        return Ok(r);
    }
    if !on_screen(frame) {
        return Ok(None);
    }
    let keep = layout.is_some();
    let mut own = Layout::new();
    let layout: &mut Layout = match layout {
        Some(l) => l,
        None => &mut own,
    };
    let mut reading = Map::new();
    reading.insert("active".into(), json!(true));
    reading.insert("players".into(), json!([]));
    let m = read_map(frame);
    if !m.is_empty() {
        reading.insert("map".into(), json!(m));
    }
    if let Some(ocr) = ocr {
        if let Some(t) = read_timer(frame, ocr)? {
            reading.insert("timer".into(), json!(t));
        }
    }
    let mut cards: Vec<((String, i64), String)> = vec![];
    for side in SIDES {
        for row in 0..5 {
            cards.push(((side.to_string(), row), match_card(frame, side, row, layout, SEARCH).0));
        }
    }
    let card = |cards: &Vec<((String, i64), String)>, side: &str, row: i64| cards.iter().find(|(k, _)| k.0 == side && k.1 == row).unwrap().1.clone();
    if !keep || now() - layout.searched_at >= layout.wait {
        let unread: Vec<(String, i64)> =
            cards.iter().filter(|(k, a)| a.is_empty() && has_portrait(frame, &k.0, k.1, layout)).map(|(k, _)| k.clone()).collect();
        if !unread.is_empty() {
            layout.searched_at = now();
            layout.wait = (layout.wait * 2.0).min(60.0);
            for side in SIDES {
                let mine: Vec<(String, i64)> = unread.iter().filter(|k| k.0 == side).cloned().collect();
                let found = if mine.is_empty() { None } else { find_layout(frame, layout, &mine) };
                let Some((trial, _)) = found else { continue };
                let d = *trial.side(side);
                if !((0.8..=1.25).contains(&d.s) && d.dx.abs() <= 150.0 && d.dy.abs() <= 150.0) {
                    continue;
                }
                let again: Vec<(i64, String)> = (0..5).map(|r| (r, match_card(frame, side, r, &trial, SEARCH).0)).collect();
                let now_read = (0..5).filter(|&r| !card(&cards, side, r).is_empty()).count();
                if again.iter().filter(|(_, a)| !a.is_empty()).count() > now_read {
                    layout.copy_side(&trial, side);
                    layout.wait = CALIBRATE_EVERY;
                    for (r, a) in again {
                        cards.iter_mut().find(|(k, _)| k.0 == side && k.1 == r).unwrap().1 = a;
                    }
                    crate::log().info(format!(
                        "Agent select: {side}' cards found {:.3}x, {}px across, {}px down from the usual place",
                        d.s,
                        signed0(d.dx),
                        signed0(d.dy)
                    ));
                }
            }
        }
    }
    let unread = cards.iter().filter(|(k, a)| a.is_empty() && has_portrait(frame, &k.0, k.1, layout)).count();
    reading.insert("unread".into(), json!(unread));
    reading.insert("locked_count".into(), Value::Object(hooked_locked_count(frame)));
    let mut players = vec![];
    for side in SIDES {
        for row in 0..5 {
            let agent = card(&cards, side, row);
            let locked = !agent.is_empty() && card_locked(frame, side, row, layout);
            let mut p = json!({"team": side, "slot": row + 1, "agent": agent, "locked": locked});
            let key = (side.to_string(), row);
            let have = names.name.get(&key).cloned().unwrap_or_default();
            if let Some(ocr) = ocr {
                if !have.is_empty()
                    && !names.known.get(&key).copied().unwrap_or(false)
                    && now() - names.checked.get(&key).copied().unwrap_or(0.0) >= RECHECK
                {
                    names.checked.insert(key.clone(), now());
                    if let Ok(text) = hooked_read_name(frame, side, row, ocr, layout) {
                        let sure = if known.is_empty() { None } else { snap_name(&text, known).or_else(|| snap_name(&have, known)) };
                        let longer = names.longer.entry(key.clone()).or_default();
                        if let Some(sure) = sure {
                            names.name.insert(key.clone(), sure);
                            names.known.insert(key.clone(), true);
                        } else if !text.is_empty() && text.chars().count() > have.chars().count() && {
                            let hl = have.to_lowercase();
                            let n = 2.max(hl.chars().count().saturating_sub(1));
                            let prefix: String = hl.chars().take(n).collect();
                            text.to_lowercase().starts_with(&prefix)
                        } {
                            longer.push(text.clone());
                            if longer.iter().filter(|t| **t == text).count() >= 2 {
                                names.name.insert(key.clone(), text);
                            }
                        }
                    }
                }
                if names.name.get(&key).map(|n| n.is_empty()).unwrap_or(true) {
                    if let Ok(text) = hooked_read_name(frame, side, row, ocr, layout) {
                        let tries = names.tries.entry(key.clone()).or_default();
                        if !text.is_empty() {
                            tries.push(text.clone());
                        }
                        let sure = if !text.is_empty() && !known.is_empty() { snap_name(&text, known) } else { None };
                        if let Some(sure) = sure {
                            names.name.insert(key.clone(), sure);
                            names.known.insert(key.clone(), true);
                        } else if !text.is_empty() && tries.iter().filter(|t| **t == text).count() >= 2 {
                            names.name.insert(key.clone(), text);
                        } else if tries.len() >= 6 {
                            let tries = tries.clone();
                            names.name.insert(key.clone(), most_common(&tries));
                        }
                    }
                }
            }
            if let Some(n) = names.name.get(&key).filter(|n| !n.is_empty()) {
                p.as_object_mut().unwrap().insert("name".into(), json!(n));
            }
            players.push(p);
        }
    }
    reading.insert("players".into(), Value::Array(players));
    Ok(Some(Value::Object(reading)))
}

/// `max(set(tries), key=lambda t: (tries.count(t), len(t)))` (set order is
/// Python's hash order: of equals, the first seen is taken here).
fn most_common(tries: &[String]) -> String {
    let mut best: Option<(&String, usize, usize)> = None;
    for t in tries {
        let c = tries.iter().filter(|x| *x == t).count();
        let l = t.chars().count();
        if best.map(|b| (c, l) > (b.1, b.2)).unwrap_or(true) {
            best = Some((t, c, l));
        }
    }
    best.map(|b| b.0.clone()).unwrap_or_default()
}

/// Python's `f"{v:+.0f}"`.
fn signed0(v: f64) -> String {
    let r = v.round_ties_even();
    if r >= 0.0 && !(r == 0.0 && v.is_sign_negative()) {
        format!("+{}", r as i64)
    } else {
        format!("-{}", (-r) as i64)
    }
}
