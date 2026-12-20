//! Port of apps/smashhud/smashhud/stocks.py: counting a player's stock
//! icons on the game screen.
//!
//! Smash Ultimate shows each player's stocks as a row of small, identical
//! icons of their character under their damage percent. The operator draws
//! a box around each crew's row once, while the player has full stocks (3
//! icons for 3-stock games): the box is cut into that many slots, one icon
//! each.
//!
//! The icons are learnt from the screen itself, so any character, colour and
//! stage works: when two slots look the same as each other (and aren't flat
//! colour), that's the player's icon. After that, the stocks are the places
//! along the row that still look like that icon. A new character (the
//! crew's next player) is a new icon, learnt the same way at the start of
//! their game.
//!
//! The arithmetic is numpy's, step for step, in float32 (Pillow's bilinear
//! resize, numpy's pairwise sums for whole-array sums and standard
//! deviations, its running sums along an axis), so the readings are the
//! Python's.

use scc_capture::RgbImage;
use scc_valreader::np::sum_f32;
use scc_valreader::pil::{resample, Filter};

/// each slot is compared at this size (pixels)
pub const SLOT: usize = 24;
/// a slot with less detail than this (std of its edges) is empty
pub const TEXTURE: f64 = 9.0;
/// slots whose average colours differ more than this aren't the same icon
pub const COLOUR: f64 = 45.0;
/// two slots this alike (correlation) show the same icon
pub const SAME: f64 = 0.80;
/// a slot this like the icon holds a stock
pub const HOLDS: f64 = 0.62;
/// a learnt icon this unlike the last one is another character
pub const NEW_CHARACTER: f64 = 0.55;

/// A float32 picture (height x width x 3), as numpy holds it.
#[derive(Clone, Debug, PartialEq)]
pub struct Arr {
    pub h: usize,
    pub w: usize,
    pub d: Vec<f32>,
}

impl Arr {
    pub fn zeros(h: usize, w: usize) -> Arr {
        Arr { h, w, d: vec![0.0; h * w * 3] }
    }

    #[inline]
    fn at(&self, y: usize, x: usize, c: usize) -> f32 {
        self.d[(y * self.w + x) * 3 + c]
    }

    /// `a[:, x0:x0 + w]` (a copy).
    pub fn cols(&self, x0: usize, w: usize) -> Arr {
        let mut d = Vec::with_capacity(self.h * w * 3);
        for y in 0..self.h {
            let s = (y * self.w + x0) * 3;
            d.extend_from_slice(&self.d[s..s + w * 3]);
        }
        Arr { h: self.h, w, d }
    }

    /// `a.mean((0, 1))`: each channel's mean, added up pixel after pixel
    /// (numpy's order when the kept axis is the innermost), in float32.
    pub fn channel_means(&self) -> [f32; 3] {
        channel_means_at(self, 0, self.w)
    }

    /// `a.mean()` (numpy's pairwise sum).
    pub fn mean(&self) -> f32 {
        sum_f32(&self.d) / self.d.len() as f32
    }
}

/// `a[:, x0:x0 + w].mean((0, 1))`.
fn channel_means_at(a: &Arr, x0: usize, w: usize) -> [f32; 3] {
    let mut s = [0f32; 3];
    for y in 0..a.h {
        let row = &a.d[(y * a.w + x0) * 3..(y * a.w + x0 + w) * 3];
        for p in row.chunks_exact(3) {
            s[0] += p[0];
            s[1] += p[1];
            s[2] += p[2];
        }
    }
    let n = (a.h * w) as f32;
    [s[0] / n, s[1] / n, s[2] / n]
}

/// Python's `int(round(x))` (half to even).
fn py_round(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// `strip(image, box, count)`: the box (fractions of the frame: [x0, y0,
/// x1, y1]) of an RGB frame, scaled to `count` slots side by side, each
/// SLOT x SLOT, or None if it's too small.
pub fn strip(image: &RgbImage, bx: &[f64; 4], count: usize) -> Option<Arr> {
    let (h, w) = (image.height as i64, image.width as i64);
    let x0 = py_round(bx[0] * w as f64);
    let y0 = py_round(bx[1] * h as f64);
    let x1 = py_round(bx[2] * w as f64);
    let y1 = py_round(bx[3] * h as f64);
    let (a, b) = (0.max((w - 1).min(x0)), 1.max(w.min(x1)));
    let (x0, x1) = (a.min(b), a.max(b));
    let (a, b) = (0.max((h - 1).min(y0)), 1.max(h.min(y1)));
    let (y0, y1) = (a.min(b), a.max(b));
    if x1 - x0 < count as i64 * 2 || y1 - y0 < 2 {
        return None;
    }
    let (cw, ch) = ((x1 - x0) as usize, (y1 - y0) as usize);
    let mut crop = Vec::with_capacity(cw * ch * 3);
    for y in y0 as usize..y1 as usize {
        let s = (y * image.width + x0 as usize) * 3;
        crop.extend_from_slice(&image.rgb[s..s + cw * 3]);
    }
    let (ow, oh) = (SLOT * count, SLOT);
    let px = if (cw, ch) == (ow, oh) { crop } else { resample(&crop, cw, ch, 3, ow, oh, Filter::Bilinear) };
    Some(Arr { h: oh, w: ow, d: px.into_iter().map(f32::from).collect() })
}

/// `slots(row, count)`.
pub fn slots(row: &Arr, count: usize) -> Vec<Arr> {
    (0..count).map(|i| row.cols(i * SLOT, SLOT)).collect()
}

/// `_blur(img)`: a 5x5 box blur (edges repeated): running sums down and
/// across (float32, one after another as numpy's cumsum adds them), then
/// each 5x5 box's sum / 25.
pub fn blur(img: &Arr) -> Arr {
    let (h, w) = (img.h, img.w);
    let (ph, pw) = (h + 4, w + 4);
    // c: the padded picture's running sums, with a row and column of zeros in front
    let cw = pw + 1;
    let mut c = vec![0f32; (ph + 1) * cw * 3];
    for py in 0..ph {
        let sy = py.saturating_sub(2).min(h - 1);
        for px in 0..pw {
            let sx = px.saturating_sub(2).min(w - 1);
            for ch in 0..3 {
                let v = img.at(sy, sx, ch);
                let up = c[(py * cw + px + 1) * 3 + ch];
                c[((py + 1) * cw + px + 1) * 3 + ch] = up + v;
            }
        }
    }
    for py in 1..=ph {
        for px in 2..=pw {
            for ch in 0..3 {
                let left = c[(py * cw + px - 1) * 3 + ch];
                c[(py * cw + px) * 3 + ch] += left;
            }
        }
    }
    let at = |y: usize, x: usize, ch: usize| c[(y * cw + x) * 3 + ch];
    let mut out = Arr::zeros(h, w);
    for y in 0..h {
        for x in 0..w {
            for ch in 0..3 {
                let v = at(5 + y, 5 + x, ch) - at(y, 5 + x, ch) - at(5 + y, x, ch) + at(y, x, ch);
                out.d[(y * w + x) * 3 + ch] = v / 25.0f32;
            }
        }
    }
    out
}

/// `detail(img)`: the picture's fine detail (edges, outlines) without its
/// broad shading: a stage's smooth gradients don't look like icons.
pub fn detail(img: &Arr) -> Arr {
    let b = blur(img);
    Arr { h: img.h, w: img.w, d: img.d.iter().zip(&b.d).map(|(a, b)| a - b).collect() }
}

/// numpy's float32 `a.std()` of a whole (contiguous) array.
fn std32(a: &[f32], scratch: &mut Vec<f32>) -> f32 {
    let n = a.len() as f32;
    let mean = sum_f32(a) / n;
    scratch.clear();
    scratch.extend(a.iter().map(|&v| {
        let d = v - mean;
        d * d
    }));
    (sum_f32(scratch) / n).sqrt()
}

/// `texture(slot)`.
pub fn texture(slot: &Arr) -> f64 {
    std32(&detail(slot).d, &mut Vec::new()) as f64
}

fn colours_differ(a: [f32; 3], b: [f32; 3]) -> f64 {
    let mut m = 0f32;
    for c in 0..3 {
        m = m.max((a[c] - b[c]).abs());
    }
    m as f64
}

/// `x - x.mean()` of a whole array.
fn centred(mut x: Vec<f32>) -> Vec<f32> {
    let m = sum_f32(&x) / x.len() as f32;
    for v in &mut x {
        *v -= m;
    }
    x
}

fn sq_sum(x: &[f32], scratch: &mut Vec<f32>) -> f32 {
    scratch.clear();
    scratch.extend(x.iter().map(|v| v * v));
    sum_f32(scratch)
}

/// `alike(a, b)`: how alike two slots are (-1..1): the correlation of their
/// detail, and nothing if their colours differ a lot.
pub fn alike(a: &Arr, b: &Arr) -> f64 {
    if colours_differ(a.channel_means(), b.channel_means()) > COLOUR {
        return 0.0;
    }
    let a = centred(detail(a).d);
    let b = centred(detail(b).d);
    let mut s = Vec::with_capacity(a.len());
    let d = (sq_sum(&a, &mut s) * sq_sum(&b, &mut s)).sqrt();
    if d == 0.0 {
        return 0.0;
    }
    s.clear();
    s.extend(a.iter().zip(&b).map(|(x, y)| x * y));
    (sum_f32(&s) / d) as f64
}

/// `matches(row, icon)`: where the icon is in the row: the left edges of
/// the places it matches, a whole icon apart (so the count is right however
/// the game lines the icons up as stocks go).
pub fn matches(row: &Arr, icon: &Arr) -> Vec<usize> {
    let d = detail(row);
    let positions = row.w + 1 - SLOT;
    let icon_colour = icon.channel_means();
    let r = centred(detail(icon).d);
    let mut scratch = Vec::with_capacity(SLOT * SLOT * 3);
    let rr = sq_sum(&r, &mut scratch);
    let mut part = Vec::with_capacity(SLOT * SLOT * 3);
    let mut score = Vec::with_capacity(positions);
    for p in 0..positions {
        part.clear();
        for y in 0..SLOT {
            let s = (y * d.w + p) * 3;
            part.extend_from_slice(&d.d[s..s + SLOT * 3]);
        }
        let spread = std32(&part, &mut scratch);
        let colour = channel_means_at(row, p, SLOT);
        let m = sum_f32(&part) / part.len() as f32;
        for v in &mut part {
            *v -= m;
        }
        let norm = (sq_sum(&part, &mut scratch) * rr).sqrt();
        // (`parts @ ref`: a BLAS dot product; added up exactly, then float32)
        let dot = part.iter().zip(&r).map(|(&a, &b)| a as f64 * b as f64).sum::<f64>() as f32;
        let s = if norm > 0.0 { dot / norm.max(1e-6f32) } else { 0.0 };
        let same_colour = colours_differ(colour, icon_colour) <= COLOUR;
        score.push(if spread as f64 >= TEXTURE && same_colour { s } else { -1.0 });
    }
    let mut order: Vec<usize> = (0..positions).collect();
    order.sort_by(|&a, &b| score[b].total_cmp(&score[a]));
    let mut picked: Vec<usize> = Vec::new();
    for x in order {
        if (score[x] as f64) < HOLDS {
            break;
        }
        if picked.iter().all(|&p| (x as f64 - p as f64).abs() >= SLOT as f64 * 0.7) {
            picked.push(x);
        }
    }
    picked.sort_unstable();
    picked
}

/// `np.mean(same, axis=0)`: the slots added up one after another, / their number.
fn mean_of(same: &[&Arr]) -> Arr {
    let mut out = same[0].clone();
    for s in &same[1..] {
        for (o, v) in out.d.iter_mut().zip(&s.d) {
            *o += v;
        }
    }
    let n = same.len() as f32;
    for o in &mut out.d {
        *o /= n;
    }
    out
}

/// `StockRow`: one crew's row of stock icons: read() -> how many stocks it
/// shows now (0 while there's none), or None until the player's icon has
/// been seen.
#[derive(Clone, Debug)]
pub struct StockRow {
    pub count: usize,
    pub icon: Option<Arr>,
    /// goes up each time another character's icon is learnt
    pub character: i64,
}

impl StockRow {
    pub fn new(count: usize) -> StockRow {
        StockRow { count, icon: None, character: 0 }
    }

    /// `learn(cut)`: the player's icon, if two slots show the same thing: their average.
    pub fn learn(&self, cut: &[Arr]) -> Option<Arr> {
        let busy: Vec<&Arr> = cut.iter().filter(|s| texture(s) >= TEXTURE).collect();
        for i in 0..busy.len() {
            let mut same = vec![busy[i]];
            same.extend(busy[i + 1..].iter().copied().filter(|b| alike(busy[i], b) >= SAME));
            if same.len() >= 2 {
                return Some(mean_of(&same));
            }
        }
        None
    }

    /// `read(image, box)`.
    pub fn read(&mut self, image: &RgbImage, bx: Option<&[f64; 4]>) -> Option<usize> {
        let bx = bx?;
        let row = strip(image, bx, self.count)?;
        let icon = self.learn(&slots(&row, self.count));
        if let Some(icon) = icon {
            if self.icon.as_ref().map_or(true, |old| alike(&icon, old) < NEW_CHARACTER) {
                self.character += 1;
                self.icon = Some(icon);
            }
        }
        let icon = self.icon.as_ref()?;
        Some(self.count.min(matches(&row, icon).len()))
    }

    /// `forget()`.
    pub fn forget(&mut self) {
        self.icon = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_of_a_flat_picture_is_flat() {
        let a = Arr { h: 3, w: 4, d: vec![7.0; 36] };
        assert!(blur(&a).d.iter().all(|&v| v == 7.0));
        assert!(detail(&a).d.iter().all(|&v| v == 0.0));
        assert_eq!(texture(&a), 0.0);
    }

    #[test]
    fn strip_too_small_is_none() {
        let img = RgbImage::black(100, 100);
        assert!(strip(&img, &[0.1, 0.1, 0.12, 0.5], 3).is_none());
        assert!(strip(&img, &[0.1, 0.1, 0.5, 0.11], 3).is_none());
        let s = strip(&img, &[0.1, 0.1, 0.5, 0.5], 3).unwrap();
        assert_eq!((s.h, s.w), (SLOT, SLOT * 3));
    }
}
