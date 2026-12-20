//! Port of apps/codhud/codhud/demo.py: the demo match the app plays
//! (`ScreenshotDemo`): a real screenshot of the CoD caster HUD
//! (web/assets/demo/game.png). Every 40 seconds the HUD goes away for a few
//! seconds (blurred out, as in a killcam), so the overlay's auto hide shows.
//!
//! (`DemoGame`, the drawn stand-in only the Python tests use, isn't ported:
//! its frames are kept as test fixtures.)

use scc_valreader::pil::{Image, Mode};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Pillow's `_gaussian_blur_radius(radius, passes)` (in float32).
fn gaussian_blur_radius(radius: f32, passes: i32) -> f32 {
    let sigma2 = radius * radius / passes as f32;
    let big_l = (12.0f64 * sigma2 as f64 + 1.0).sqrt() as f32;
    let l = ((big_l as f64 - 1.0) / 2.0).floor() as f32;
    let mut a = (2.0 * l + 1.0) * (l * (l + 1.0) - 3.0 * sigma2);
    a /= 6.0 * (sigma2 - (l + 1.0) * (l + 1.0));
    l + a
}

/// Pillow's `ImagingLineBoxBlur32` on one channel of a line.
#[allow(clippy::too_many_arguments)]
fn line_box_blur(out: &mut [u8], inp: &[u8], lastx: usize, radius: usize, edge_a: usize, edge_b: usize, ww: u32, fw: u32) {
    let px = |i: usize| inp[i] as u32;
    let mut acc: u32 = px(0).wrapping_mul(radius as u32 + 1);
    for x in 0..edge_a.saturating_sub(1) {
        acc = acc.wrapping_add(px(x));
    }
    acc = acc.wrapping_add(px(lastx).wrapping_mul((radius as i64 - edge_a as i64 + 1) as u32));
    let mut step = |x: usize, sub: usize, add: usize, left: usize, right: usize, acc: &mut u32| {
        *acc = acc.wrapping_add(px(add)).wrapping_sub(px(sub));
        let bulk = acc.wrapping_mul(ww).wrapping_add((px(left) + px(right)).wrapping_mul(fw));
        out[x] = (bulk.wrapping_add(1 << 23) >> 24) as u8;
    };
    if edge_a <= edge_b {
        for x in 0..edge_a {
            step(x, 0, x + radius, 0, x + radius + 1, &mut acc);
        }
        for x in edge_a..edge_b {
            step(x, x - radius - 1, x + radius, x - radius - 1, x + radius + 1, &mut acc);
        }
        for x in edge_b..=lastx {
            step(x, x - radius - 1, lastx, x - radius - 1, lastx, &mut acc);
        }
    } else {
        for x in 0..edge_b {
            step(x, 0, x + radius, 0, x + radius + 1, &mut acc);
        }
        for x in edge_b..edge_a {
            step(x, 0, lastx, 0, lastx, &mut acc);
        }
        for x in edge_a..=lastx {
            step(x, x - radius - 1, lastx, x - radius - 1, lastx, &mut acc);
        }
    }
}

/// Pillow's `ImagingHorizontalBoxBlur` on planar channels (w x h each).
fn horizontal_box_blur(planes: &mut [Vec<u8>], w: usize, h: usize, float_radius: f32) {
    let radius = float_radius as usize;
    let ww = (16777216.0f32 / (float_radius * 2.0 + 1.0)) as u32;
    let fw = ((1u32 << 24) - (radius as u32 * 2 + 1) * ww) / 2;
    let edge_a = (radius + 1).min(w);
    let edge_b = (w as i64 - radius as i64 - 1).max(0) as usize;
    let mut line = vec![0u8; w];
    for plane in planes.iter_mut() {
        for y in 0..h {
            let row = &mut plane[y * w..(y + 1) * w];
            line_box_blur(&mut line, row, w - 1, radius, edge_a, edge_b, ww, fw);
            row.copy_from_slice(&line);
        }
    }
}

fn transpose(planes: &[Vec<u8>], w: usize, h: usize) -> Vec<Vec<u8>> {
    planes
        .iter()
        .map(|p| {
            let mut t = vec![0u8; w * h];
            for y in 0..h {
                for x in 0..w {
                    t[x * h + y] = p[y * w + x];
                }
            }
            t
        })
        .collect()
}

/// Pillow's `image.filter(ImageFilter.GaussianBlur(radius))` (3 passes of
/// the extended box blur) on an RGB or L picture.
pub fn gaussian_blur(img: &Image, radius: f32) -> Image {
    let (w, h, c) = (img.width, img.height, img.channels());
    if w == 0 || h == 0 {
        return img.clone();
    }
    let r = gaussian_blur_radius(radius, 3);
    let mut planes: Vec<Vec<u8>> = (0..c).map(|k| img.data.iter().skip(k).step_by(c).copied().collect()).collect();
    if r != 0.0 {
        for _ in 0..3 {
            horizontal_box_blur(&mut planes, w, h, r);
        }
        let mut t = transpose(&planes, w, h);
        for _ in 0..3 {
            horizontal_box_blur(&mut t, h, w, r);
        }
        planes = transpose(&t, h, w);
    }
    let mut data = vec![0u8; w * h * c];
    for (k, p) in planes.iter().enumerate() {
        for (i, v) in p.iter().enumerate() {
            data[i * c + k] = *v;
        }
    }
    Image::from_raw(img.mode, w, h, data)
}

/// `ScreenshotDemo`.
pub struct ScreenshotDemo {
    pub path: PathBuf,
    /// (off in the build's HUD window check)
    pub hides: bool,
    t0: Option<f64>,
    frames: Option<(Arc<Image>, Arc<Image>)>,
}

impl ScreenshotDemo {
    pub fn new(web: &Path) -> ScreenshotDemo {
        ScreenshotDemo { path: web.join("assets").join("demo").join("game.png"), hides: true, t0: None, frames: None }
    }

    /// `frames()`: (shown, hidden).
    pub fn frames(&mut self) -> anyhow::Result<(Arc<Image>, Arc<Image>)> {
        if self.frames.is_none() {
            let img = Image::open(&self.path)?.convert(Mode::RGB);
            let mut hidden = img.clone();
            for (x0, y0, x1, y1) in [(0, 0, 1920, 260), (0, 1030, 1920, 1080)] {
                let part = gaussian_blur(&img.crop(x0, y0, x1, y1), 12.0);
                hidden.paste(&part, x0, y0);
            }
            self.frames = Some((Arc::new(img), Arc::new(hidden)));
        }
        Ok(self.frames.clone().unwrap())
    }

    /// `grab(cfg, now)`.
    pub fn grab(&mut self, at: f64) -> anyhow::Result<(Arc<Image>, String)> {
        let t0 = *self.t0.get_or_insert(at);
        let (shown, hidden) = self.frames()?;
        let phase = (at - t0).rem_euclid(40.0);
        let f = if self.hides && (34.0..37.0).contains(&phase) { hidden } else { shown };
        Ok((f, "Demo (a CoD caster HUD screenshot)".into()))
    }
}
