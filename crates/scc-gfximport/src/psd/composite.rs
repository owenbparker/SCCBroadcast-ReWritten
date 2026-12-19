//! Port of what psd-tools' `layer.composite()` does for one layer
//! (composite/composite.py's Compositor, paint.py's fills and gradients,
//! blend.py's blend functions), in the same float32 steps:
//!
//! * the layer's stored pixels (colour + transparency), or its fill (solid
//!   colour / gradient) for a fill or shape layer without pixels, drawn
//!   through its vector mask (exact-coverage, see scanline.rs);
//! * its user mask (and density), the vector mask where psd-tools applies it;
//! * the layers clipped to it, composited onto its colour with their own
//!   blend modes, masks and opacity;
//! * its colour and gradient overlays (layer effects);
//! * opacity and fill opacity; a hidden layer (or one in a hidden group)
//!   gives a transparent picture, as psd-tools does.
//!
//! Not drawn (psd-tools draws them, none of the files this was checked on
//! uses them): drop shadows, strokes (layer effect and vector stroke),
//! pattern overlays/fills, feathered masks (drawn unfeathered), knockout,
//! adjustment layers clipped to a layer, a clipped group. Each is logged.

use super::descriptor::{DVal, Desc};
use super::tree::Tree;
use super::{Psd, Record};

const SCIPY_GRADIENT: &str = "Gradient fills require: scipy\n\nInstall with:\n    pip install 'psd-tools[composite]'\nOr:\n    pip install scipy";

/// A float32 canvas: `w * h` pixels, colour interleaved RGB.
#[derive(Clone)]
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub color: Vec<f32>,
}

type BBox = (i32, i32, i32, i32);

fn intersect(a: BBox, b: BBox) -> BBox {
    let i = (a.0.max(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3));
    if i.0 >= i.2 || i.1 >= i.3 {
        return (0, 0, 0, 0);
    }
    i
}

/// `paste(viewport, bbox, values, background)` for one plane.
fn paste1(vp: BBox, bbox: BBox, values: &[f32], bg: f32) -> Vec<f32> {
    let (w, h) = ((vp.2 - vp.0) as usize, (vp.3 - vp.1) as usize);
    let mut out = vec![bg; w * h];
    let inter = intersect(vp, bbox);
    if inter == (0, 0, 0, 0) {
        return out;
    }
    let bw = (bbox.2 - bbox.0) as usize;
    for y in inter.1..inter.3 {
        for x in inter.0..inter.2 {
            out[(y - vp.1) as usize * w + (x - vp.0) as usize] = values[(y - bbox.1) as usize * bw + (x - bbox.0) as usize];
        }
    }
    out
}

/// `paste` for interleaved RGB.
fn paste3(vp: BBox, bbox: BBox, values: &[f32], bg: f32) -> Vec<f32> {
    let (w, h) = ((vp.2 - vp.0) as usize, (vp.3 - vp.1) as usize);
    let mut out = vec![bg; w * h * 3];
    let inter = intersect(vp, bbox);
    if inter == (0, 0, 0, 0) {
        return out;
    }
    let bw = (bbox.2 - bbox.0) as usize;
    for y in inter.1..inter.3 {
        for x in inter.0..inter.2 {
            let o = ((y - vp.1) as usize * w + (x - vp.0) as usize) * 3;
            let s = ((y - bbox.1) as usize * bw + (x - bbox.0) as usize) * 3;
            out[o..o + 3].copy_from_slice(&values[s..s + 3]);
        }
    }
    out
}

fn union(a: f32, b: f32) -> f32 {
    a + b - a * b
}

fn clip01(x: f32) -> f32 {
    // np.clip passes NaN through; nothing here makes one
    x.clamp(0.0, 1.0)
}

fn divide(a: f32, b: f32, fill: f32) -> f32 {
    if b > 0.0 {
        a / b
    } else {
        fill
    }
}

/// blend.py's blend functions (Cb backdrop, Cs source), on one RGB pixel.
pub fn blend(mode: &str, cb: [f32; 3], cs: [f32; 3]) -> [f32; 3] {
    const EPS: f32 = 1e-6;
    let sep = |f: &dyn Fn(f32, f32) -> f32| [f(cb[0], cs[0]), f(cb[1], cs[1]), f(cb[2], cs[2])];
    let multiply = |b: f32, s: f32| b * s;
    let screen = |b: f32, s: f32| b + s - (b * s);
    let hard_light = |b: f32, s: f32| if s > 0.5 { screen(b, 2.0 * s - 1.0) } else { multiply(b, 2.0 * s) };
    match mode {
        "multiply" => sep(&multiply),
        "screen" => sep(&screen),
        "overlay" => sep(&|b, s| hard_light(s, b)),
        "darken" => sep(&|b: f32, s: f32| b.min(s)),
        "lighten" => sep(&|b: f32, s: f32| b.max(s)),
        "color_dodge" => sep(&|b, s| {
            if b == 0.0 {
                0.0
            } else if s == 1.0 {
                1.0
            } else {
                (b / (1.0 * (1.0 - s + EPS))).min(1.0)
            }
        }),
        "color_burn" => sep(&|b, s| {
            if b == 1.0 {
                1.0
            } else if s == 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - b) / (1.0 * s + EPS)).min(1.0)
            }
        }),
        "linear_dodge" => sep(&|b: f32, s: f32| (b + s).min(1.0)),
        "linear_burn" => sep(&|b: f32, s: f32| (b + s - 1.0).max(0.0)),
        "hard_light" => sep(&hard_light),
        "soft_light" => sep(&|b: f32, s: f32| {
            let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
            if s <= 0.5 {
                b - (1.0 - 2.0 * s) * b * (1.0 - b)
            } else {
                b + (2.0 * s - 1.0) * (d - b)
            }
        }),
        "difference" => sep(&|b: f32, s: f32| (b - s).abs()),
        "exclusion" => sep(&|b, s| b + s - 2.0 * b * s),
        "subtract" => sep(&|b: f32, s: f32| (b - s).max(0.0)),
        "divide" => sep(&|b, s| if s == 0.0 { if b == 0.0 { 0.0 } else { 1.0 } } else { (b / s).min(1.0) }),
        "hue" => set_lum(set_sat(cs, sat(cb)), lum(cb)),
        "saturation" => set_lum(set_sat(cb, sat(cs)), lum(cb)),
        "color" => set_lum(cs, lum(cb)),
        "luminosity" => set_lum(cb, lum(cs)),
        "darker_color" => if lum(cs) < lum(cb) { cs } else { cb },
        "lighter_color" => if lum(cs) > lum(cb) { cs } else { cb },
        _ => cs,
    }
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn clip_color(c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    let mut c = c;
    if n < 0.0 {
        for v in c.iter_mut() {
            *v = l + (*v - l) * l / (l - n + 1e-6);
        }
    }
    if x > 1.0 {
        for v in c.iter_mut() {
            *v = l + (*v - l) * (1.0 - l) / (x - l + 1e-6);
        }
    }
    c
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    clip_color([c[0] + d, c[1] + d, c[2] + d])
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let mx = c[0].max(c[1]).max(c[2]);
    let mn = c[0].min(c[1]).min(c[2]);
    if mx - mn <= 0.0 {
        return [0.0; 3];
    }
    let mut out = [0.0; 3];
    for i in 0..3 {
        out[i] = if c[i] == mx {
            s
        } else if c[i] == mn {
            0.0
        } else {
            (c[i] - mn) * s / (mx - mn)
        };
    }
    out
}

/// One compositor (a canvas being composited onto), as `Compositor`.
struct Comp {
    vp: BBox,
    w: usize,
    h: usize,
    color0: Vec<f32>,
    alpha0: Vec<f32>,
    color: Vec<f32>,
    alpha: Vec<f32>,
    shape_g: Vec<f32>,
    alpha_g: Vec<f32>,
}

impl Comp {
    fn new(vp: BBox, color: Vec<f32>, alpha: Vec<f32>) -> Comp {
        let (w, h) = ((vp.2 - vp.0) as usize, (vp.3 - vp.1) as usize);
        Comp { vp, w, h, color0: color.clone(), alpha0: alpha.clone(), color, alpha, shape_g: vec![0.0; w * h], alpha_g: vec![0.0; w * h] }
    }

    /// `_apply_source` (no knockout, no fill scale).
    fn apply_source(&mut self, color: &[f32], shape: &[f32], alpha: &[f32], mode: &str) {
        for i in 0..self.w * self.h {
            self.shape_g[i] = union(self.shape_g[i], shape[i]);
            self.alpha_g[i] = union(self.alpha_g[i], alpha[i]);
            let alpha_prev = self.alpha[i];
            self.alpha[i] = union(self.alpha0[i], self.alpha_g[i]);
            let alpha_b = alpha_prev;
            let cb = [self.color[i * 3], self.color[i * 3 + 1], self.color[i * 3 + 2]];
            let cs = [color[i * 3], color[i * 3 + 1], color[i * 3 + 2]];
            let blended = blend(mode, cb, cs);
            let (s, a) = (shape[i], alpha[i]);
            for c in 0..3 {
                let color_t = (s - a) * alpha_b * cb[c] + a * ((1.0 - alpha_b) * cs[c] + alpha_b * blended[c]);
                let num = (1.0 - s) * alpha_prev * cb[c] + color_t;
                self.color[i * 3 + c] = clip01(divide(num, self.alpha[i], 1.0));
            }
        }
    }

    /// `result_isolated()`.
    fn result_isolated(&self) -> Vec<f32> {
        let mut out = vec![0f32; self.w * self.h * 3];
        for i in 0..self.w * self.h {
            let k = divide(self.alpha0[i], self.alpha_g[i], 1.0) - self.alpha0[i];
            for c in 0..3 {
                let v = self.color[i * 3 + c];
                out[i * 3 + c] = clip01(v + (v - self.color0[i * 3 + c]) * k);
            }
        }
        out
    }
}

/// What a layer resolves to (`_Source`).
struct Source {
    color: Vec<f32>,
    shape: Vec<f32>,
    alpha: Vec<f32>,
    fill_opacity: f32,
    opacity: f32,
}

/// The renderer for one document.
pub struct Renderer<'a> {
    pub psd: &'a Psd,
    pub tree: &'a Tree,
    /// Things psd-tools would draw that this doesn't (logged once per layer).
    pub gaps: Vec<String>,
}

fn f32_of(v: f64) -> f32 {
    v as f32
}

/// `_get_color(color_mode, desc)` for an RGB document: (r, g, b) 0..1.
pub fn desc_color(d: &Desc) -> Option<[f64; 3]> {
    let c = d.desc("Clr ").unwrap_or(d);
    let cl = |v: f64| v.clamp(0.0, 1.0);
    match c.class_id.as_str() {
        "RGBC" => {
            if c.contains("Rd  ") {
                Some([cl(c.num("Rd  ")? / 255.0), cl(c.num("Grn ")? / 255.0), cl(c.num("Bl  ")? / 255.0)])
            } else {
                Some([cl(c.num("redFloat")?), cl(c.num("greenFloat")?), cl(c.num("blueFloat")?)])
            }
        }
        "HSBC" => {
            let h = c.num("H   ")? / 360.0;
            let s = cl(c.num("Strt")? / 100.0);
            let b = cl(c.num("Brgh")? / 100.0);
            Some(hsv_to_rgb(h, s, b))
        }
        "Grsc" => {
            let g = cl(1.0 - c.num("Gry ")? / 100.0);
            Some([g, g, g])
        }
        "CMYC" => {
            let (cy, m, y, k) = (c.num("Cyn ")? / 100.0, c.num("Mgnt")? / 100.0, c.num("Ylw ")? / 100.0, c.num("Blck")? / 100.0);
            Some([cl((1.0 - cy) * (1.0 - k)), cl((1.0 - m) * (1.0 - k)), cl((1.0 - y) * (1.0 - k))])
        }
        "BkCl" | "LbCl" | _ => None,
    }
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> [f64; 3] {
    // colorsys.hsv_to_rgb
    if s == 0.0 {
        return [v, v, v];
    }
    let h = h.rem_euclid(1.0);
    let i = (h * 6.0).floor();
    let f = h * 6.0 - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    match (i as i64) % 6 {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

/// psd-tools' `_collect_stops` + scipy `interp1d` (linear, clamped ends).
struct Interp {
    x: Vec<f64>,
    y: Vec<Vec<f64>>,
}

impl Interp {
    fn new(stops: Vec<(f64, Vec<f64>)>) -> Option<Interp> {
        let mut x: Vec<f64> = vec![];
        let mut y: Vec<Vec<f64>> = vec![];
        for (loc, v) in stops {
            if x.last() == Some(&loc) {
                x.pop();
                y.pop();
            }
            x.push(loc);
            y.push(v);
        }
        if x.is_empty() {
            return None;
        }
        if x.len() == 1 {
            x = vec![0.0, 1.0];
            y = vec![y[0].clone(), y[0].clone()];
        }
        // interp1d sorts x (assume_sorted=False)
        let mut idx: Vec<usize> = (0..x.len()).collect();
        idx.sort_by(|&a, &b| x[a].partial_cmp(&x[b]).unwrap_or(std::cmp::Ordering::Equal));
        let xs = idx.iter().map(|&i| x[i]).collect();
        let ys = idx.iter().map(|&i| y[i].clone()).collect();
        Some(Interp { x: xs, y: ys })
    }

    fn at(&self, v: f64, out: &mut [f64]) {
        let n = self.x.len();
        if v < self.x[0] {
            out.copy_from_slice(&self.y[0]);
            return;
        }
        if v > self.x[n - 1] {
            out.copy_from_slice(&self.y[n - 1]);
            return;
        }
        let mut hi = self.x.partition_point(|&xv| xv < v);
        hi = hi.clamp(1, n - 1);
        let lo = hi - 1;
        let (x0, x1) = (self.x[lo], self.x[hi]);
        for c in 0..out.len() {
            let (y0, y1) = (self.y[lo][c], self.y[hi][c]);
            let slope = (y1 - y0) / (x1 - x0);
            out[c] = slope * (v - x0) + y0;
        }
    }
}

/// `_make_linear_gradient_color`: (colour interp, alpha interp).
fn gradient_colors(grad: &Desc) -> Option<(Interp, Option<Interp>)> {
    if grad.enum_val("GrdF") != Some("CstS") {
        return None;
    }
    let mut cs = vec![];
    for s in grad.list("Clrs").unwrap_or(&[]) {
        let s = s.as_desc()?;
        let c = desc_color(s)?;
        // np.array(..., float32)
        cs.push((s.num_or("Lctn", 0.0) / 4096.0, c.iter().map(|&v| v as f32 as f64).collect()));
    }
    let g = Interp::new(cs)?;
    let ga = match grad.list("Trns") {
        None => None,
        Some(ts) => {
            let mut v = vec![];
            for s in ts {
                let s = s.as_desc()?;
                v.push((s.num_or("Lctn", 0.0) / 4096.0, vec![s.num_or("Opct", 100.0) / 100.0]));
            }
            Interp::new(v)
        }
    };
    Some((g, ga))
}

impl<'a> Renderer<'a> {
    pub fn new(psd: &'a Psd, tree: &'a Tree) -> Renderer<'a> {
        Renderer { psd, tree, gaps: vec![] }
    }

    fn rec(&self, i: usize) -> &'a Record {
        self.tree.record(self.psd, i)
    }

    fn gap(&mut self, what: String) {
        if !self.gaps.contains(&what) {
            self.gaps.push(what);
        }
    }

    fn has_fill(&self, r: &Record) -> bool {
        r.has_block(b"SoCo") || r.has_block(b"PtFl") || r.has_block(b"GdFl") || r.has_block(b"vscg")
    }

    fn redraws(&self, i: usize) -> bool {
        !self.tree.has_pixels(self.psd, i)
    }

    fn fill_disabled(&self, r: &Record) -> bool {
        match self.psd.desc_block(r, b"vstk") {
            Some(d) => d.boolean("fillEnabled") == Some(false),
            None => false,
        }
    }

    /// `layer.composite()`: the RGBA picture of one layer at its bbox (None
    /// when the box is empty), straight colour.
    ///
    /// Err: what psd-tools raises when a layer needs a part of it that isn't
    /// installed with the app (`pip install psd-tools`, without the
    /// `[composite]` extras scipy and aggdraw): gradient fills and overlays,
    /// strokes, drop shadows and some adjustments. The importer then takes
    /// the layer's own pixels (`topil`), as the Python one does.
    pub fn composite_layer(&mut self, i: usize) -> Result<Option<(usize, usize, Vec<u8>)>, String> {
        let mut vp = self.tree.bbox(self.psd, i);
        if vp == (0, 0, 0, 0) {
            vp = (0, 0, self.psd.width as i32, self.psd.height as i32);
        }
        let (w, h) = ((vp.2 - vp.0).max(0) as usize, (vp.3 - vp.1).max(0) as usize);
        if w == 0 || h == 0 {
            return Ok(None);
        }
        let mut comp = Comp::new(vp, vec![1.0; w * h * 3], vec![0.0; w * h]);
        if let Some(why) = self.needs_extras(&comp, i, false) {
            return Err(why);
        }
        self.apply(&mut comp, i, false);
        let color = comp.result_isolated();
        let mut out = vec![0u8; w * h * 4];
        for p in 0..w * h {
            for c in 0..3 {
                out[p * 4 + c] = (255.0f32 * color[p * 3 + c]).clamp(0.0, 255.0) as u8;
            }
            out[p * 4 + 3] = (255.0f32 * comp.alpha_g[p] + 0.5).floor() as u8;
        }
        Ok(Some((w, h, out)))
    }

    /// Whether compositing layer `i` (with what clips to it) reaches code of
    /// psd-tools that needs scipy or aggdraw: the ImportError it raises then.
    fn needs_extras(&self, comp: &Comp, i: usize, clip: bool) -> Option<String> {
        if !self.accepts(comp, i, clip) {
            return None;
        }
        let r = self.rec(i);
        let kind = self.tree.layers[i].kind;
        if self.is_adjustment(i) {
            return match kind {
                "brightnesscontrast" | "curves" | "huesaturation" if clip => Some(SCIPY_GRADIENT.replace("Gradient fills", "Adjustments")),
                _ => None,
            };
        }
        if self.tree.layers[i].is_group {
            return None;
        }
        if let Some(fx) = self.psd.effects(r) {
            if fx.boolean("masterFXSwitch").unwrap_or(true) {
                let on = |cls: &str| list_effects(&fx, cls).iter().any(|e| e.boolean("enab").unwrap_or(false));
                if on("DrSh") {
                    return Some("Drop shadow effects require: scipy".into());
                }
                if on("GrFl") {
                    return Some(SCIPY_GRADIENT.into());
                }
                if on("FrFX") {
                    return Some("Stroke effects require: scipy".into());
                }
            }
        }
        if self.redraws(i) && self.has_fill(r) && !self.fill_disabled(r) {
            let grad = r.has_block(b"GdFl") && !r.has_block(b"SoCo") && !r.has_block(b"PtFl")
                || (!r.has_block(b"SoCo") && !r.has_block(b"PtFl") && !r.has_block(b"GdFl")
                    && self.psd.desc_block(r, b"vscg").map(|d| !d.contains("Clr ") && d.contains("Grad")).unwrap_or(false));
            if grad {
                return Some(SCIPY_GRADIENT.into());
            }
        }
        if self.redraws(i) && self.tree.vector_mask(self.psd, i).is_some() {
            if let Some(d) = self.psd.desc_block(r, b"vstk") {
                if d.boolean("strokeEnabled") == Some(true) {
                    return Some("Vector strokes require: aggdraw".into());
                }
            }
        }
        if !clip {
            for c in self.tree.clip_layers(self.psd, i) {
                if let Some(why) = self.needs_extras(comp, c, true) {
                    return Some(why);
                }
            }
        }
        None
    }

    /// `layer.topil()`: the layer's own pixels at its record's box, RGBA
    /// (RGB without a transparency channel); None without pixels.
    pub fn topil(&self, i: usize) -> Option<(usize, usize, usize, Vec<u8>)> {
        let r = self.rec(i);
        let (w, h) = (r.rect.width().max(0) as usize, r.rect.height().max(0) as usize);
        let gray = self.psd.color_mode == 1;
        let ids: Vec<i16> = if gray { vec![0] } else { vec![0, 1, 2] };
        let mut planes = vec![];
        for id in ids {
            planes.push(self.psd.channel(r, id).ok().flatten()?);
        }
        let alpha = self.psd.channel(r, super::TRANSPARENCY).ok().flatten();
        let to8 = |v: f32| -> u8 {
            if self.psd.depth == 8 {
                (v * 255.0).round() as u8
            } else {
                (v * 255.0).clamp(0.0, 255.0).round() as u8
            }
        };
        let nc = if gray { 1 } else { 3 };
        let spp = nc + alpha.is_some() as usize;
        let mut out = Vec::with_capacity(w * h * spp);
        for p in 0..w * h {
            for c in 0..nc {
                out.push(to8(planes[c][p]));
            }
            if let Some(a) = &alpha {
                out.push(to8(a[p]));
            }
        }
        Some((w, h, spp, out))
    }

    fn accepts(&self, comp: &Comp, i: usize, clip_compositing: bool) -> bool {
        if !self.tree.is_visible(self.psd, i) {
            return false;
        }
        let l = &self.tree.layers[i];
        if !l.is_group && intersect(comp.vp, self.tree.bbox(self.psd, i)) == (0, 0, 0, 0) {
            return false;
        }
        clip_compositing || !self.tree.clipping(self.psd, i)
    }

    fn is_adjustment(&self, i: usize) -> bool {
        !matches!(self.tree.layers[i].kind, "pixel" | "shape" | "smartobject" | "type" | "group" | "artboard" | "solidcolorfill" | "gradientfill" | "patternfill")
    }

    fn apply(&mut self, comp: &mut Comp, i: usize, clip_compositing: bool) {
        if !self.accepts(comp, i, clip_compositing) {
            return;
        }
        let name = self.psd.name(self.rec(i));
        if self.is_adjustment(i) {
            self.gap(format!("adjustment layer {name:?} not applied"));
            return;
        }
        if self.tree.layers[i].is_group {
            self.gap(format!("group {name:?} composited as a clipping layer: left out"));
            return;
        }
        let r = self.rec(i);
        let effects = self.psd.effects(r);
        let master = effects.as_ref().map(|d| d.boolean("masterFXSwitch").unwrap_or(true)).unwrap_or(false);
        if let Some(d) = effects.as_ref().filter(|_| master) {
            for (cls, what) in [("DrSh", "drop shadow"), ("FrFX", "stroke"), ("patternFill", "pattern overlay")] {
                if list_effects(d, cls).iter().any(|e| e.boolean("enab").unwrap_or(false)) {
                    self.gap(format!("{what} on {name:?} not drawn"));
                }
            }
        }
        let clips: Vec<usize> = self.tree.clip_layers(self.psd, i).into_iter().filter(|&c| self.accepts(comp, c, true)).collect();
        let mut src = self.resolve_source(comp, i, &clips);
        if let Some(d) = effects.as_ref().filter(|_| master) {
            self.compose_effects(comp, i, d, &mut src);
        }
        let mode = super::blend_name(&r.blend);
        let fo = src.fill_opacity;
        let shape: Vec<f32> = src.shape.iter().map(|&s| s * fo).collect();
        let alpha: Vec<f32> = src.alpha.iter().map(|&a| a * fo).collect();
        comp.apply_source(&src.color, &shape, &alpha, mode);
    }

    fn resolve_source(&mut self, comp: &Comp, i: usize, clips: &[usize]) -> Source {
        let (mut color, mut shape) = self.get_object(comp, i);
        let n = comp.w * comp.h;
        if !clips.is_empty() {
            color = self.apply_clip_layers(comp, clips, color);
        }
        let mut alpha = shape.clone();
        let shape_mask = self.get_mask(comp, i);
        let r = self.rec(i);
        let fill_opacity = f32_of(self.psd.byte_block(r, b"iOpa").unwrap_or(255) as f64 / 255.0);
        let opacity = f32_of(r.opacity as f64 / 255.0);
        match &shape_mask {
            None => {
                for a in alpha.iter_mut() {
                    *a *= opacity;
                }
            }
            Some(m) => {
                for p in 0..n {
                    shape[p] *= m[p];
                    alpha[p] *= m[p] * opacity;
                }
            }
        }
        Source { color, shape, alpha, fill_opacity, opacity }
    }

    /// `_read_object` + `_get_object`: colour and coverage on the viewport.
    fn get_object(&mut self, comp: &Comp, i: usize) -> (Vec<f32>, Vec<f32>) {
        let psd = self.psd;
        let r = self.rec(i);
        let bbox = r.rect.bbox();
        let (bw, bh) = (r.rect.width().max(0) as usize, r.rect.height().max(0) as usize);
        let mut color: Option<Vec<f32>> = None;
        let mut shape: Option<Vec<f32>> = None;
        let mut obj_box = bbox;
        let gray = psd.color_mode == 1;
        let chans: Vec<Option<Vec<f32>>> = if gray {
            vec![psd.channel(r, 0).ok().flatten()]
        } else {
            (0..3).map(|c| psd.channel(r, c).ok().flatten()).collect()
        };
        if chans.iter().all(|c| c.is_some()) && bw * bh > 0 {
            let mut v = vec![0f32; bw * bh * 3];
            for p in 0..bw * bh {
                for c in 0..3 {
                    v[p * 3 + c] = chans[if gray { 0 } else { c }].as_ref().unwrap()[p];
                }
            }
            color = Some(v);
        }
        if let Ok(Some(t)) = psd.channel(r, super::TRANSPARENCY) {
            shape = Some(t);
        }
        let redraws = self.redraws(i);
        if redraws && self.has_fill(r) {
            let fb = self.tree.bbox(psd, i);
            obj_box = fb;
            match self.create_fill(i, fb) {
                Some((c, s)) => {
                    let n = ((fb.2 - fb.0).max(0) * (fb.3 - fb.1).max(0)) as usize;
                    color = Some(c);
                    shape = Some(s.unwrap_or_else(|| vec![1.0; n]));
                }
                None => {
                    if self.fill_disabled(r) {
                        color = None;
                        shape = None;
                    } else {
                        let name = psd.name(r);
                        self.gap(format!("fill of {name:?} not drawn"));
                        if color.is_none() {
                            shape = None;
                        }
                    }
                }
            }
        }
        let n = comp.w * comp.h;
        let placed = match (&shape, &color) {
            (Some(s), _) => paste1(comp.vp, obj_box, s, 0.0),
            (None, None) => vec![0.0; n],
            (None, Some(_)) => {
                let mut cov = vec![0f32; n];
                let inter = intersect(comp.vp, obj_box);
                if inter != (0, 0, 0, 0) {
                    for y in inter.1..inter.3 {
                        for x in inter.0..inter.2 {
                            cov[(y - comp.vp.1) as usize * comp.w + (x - comp.vp.0) as usize] = 1.0;
                        }
                    }
                }
                cov
            }
        };
        let col = match &color {
            None => vec![1.0; n * 3],
            Some(c) => paste3(comp.vp, obj_box, c, 1.0),
        };
        let mut placed = placed;
        if self.fill_disabled(r) && redraws {
            placed.iter_mut().for_each(|v| *v = 0.0);
        }
        if redraws && self.tree.vector_mask(psd, i).is_some() {
            if let Some(d) = psd.desc_block(r, b"vstk") {
                if d.boolean("strokeEnabled") == Some(true) {
                    let name = psd.name(r);
                    self.gap(format!("vector stroke of {name:?} not drawn"));
                }
            }
        }
        (col, placed)
    }

    /// `paint.create_fill(layer, viewport)` -> (colour, shape).
    fn create_fill(&mut self, i: usize, vp: BBox) -> Option<(Vec<f32>, Option<Vec<f32>>)> {
        let r = self.rec(i);
        if self.fill_disabled(r) {
            return None;
        }
        let (w, h) = ((vp.2 - vp.0).max(0) as usize, (vp.3 - vp.1).max(0) as usize);
        if let Some(d) = self.psd.desc_block(r, b"SoCo") {
            let c = desc_color(&d)?;
            return Some((solid(w * h, c), None));
        }
        if r.has_block(b"PtFl") {
            return None;
        }
        if let Some(d) = self.psd.desc_block(r, b"GdFl") {
            return draw_gradient_fill(vp, &d, None);
        }
        if let Some(d) = self.psd.desc_block(r, b"vscg") {
            if d.contains("Clr ") {
                let c = desc_color(&d)?;
                return Some((solid(w * h, c), None));
            }
            if d.contains("Grad") {
                return draw_gradient_fill(vp, &d, None);
            }
        }
        None
    }

    fn apply_clip_layers(&mut self, comp: &Comp, clips: &[usize], color: Vec<f32>) -> Vec<f32> {
        let n = comp.w * comp.h;
        let mut child = Comp::new(comp.vp, color, vec![1.0; n]);
        for &c in clips {
            self.apply(&mut child, c, true);
        }
        child.color
    }

    fn mask_repeats_shape(&self, i: usize) -> bool {
        let r = self.rec(i);
        let Some(m) = &r.mask else { return false };
        let kind = self.tree.layers[i].kind;
        if !matches!(kind, "shape" | "solidcolorfill" | "gradientfill" | "patternfill") || self.redraws(i) || m.real_flags.is_some() || m.rect.bbox() != self.tree.bbox(self.psd, i) {
            return false;
        }
        if feathers(m) != (0.0, 0.0) {
            return false;
        }
        if let Some(p) = &m.params {
            if [p.user_density, p.vector_density].iter().any(|d| d.is_some() && *d != Some(255)) {
                return false;
            }
        }
        let stored = self.psd.channel(r, super::USER_MASK).ok().flatten();
        let shape = self.psd.channel(r, super::TRANSPARENCY).ok().flatten();
        matches!((stored, shape), (Some(a), Some(b)) if a == b)
    }

    /// `_get_mask(layer)`: None = 1.0 everywhere.
    fn get_mask(&mut self, comp: &Comp, i: usize) -> Option<Vec<f32>> {
        let r = self.rec(i);
        let n = comp.w * comp.h;
        let mut shape: Option<Vec<f32>> = None;
        if let Some(m) = &r.mask {
            let (uf, vf) = feathers(m);
            if uf != 0.0 || vf != 0.0 {
                let name = self.psd.name(r);
                self.gap(format!("mask feather of {name:?} not drawn"));
            }
            if !m.disabled() && !self.mask_repeats_shape(i) {
                let id = if m.has_real() { super::REAL_USER_MASK } else { super::USER_MASK };
                let mut scalar = 1.0f64;
                if let Ok(Some(mask)) = self.psd.channel(r, id) {
                    shape = Some(paste1(comp.vp, m.bbox(), &mask, f32_of(m.background_color() as f64 / 255.0)));
                }
                if let Some(p) = &m.params {
                    let density = p.user_density.or(p.vector_density).unwrap_or(255);
                    let share = density as f64 / 255.0;
                    match shape.as_mut() {
                        Some(s) => {
                            let sh = f32_of(share);
                            let rest = f32_of(1.0 - share);
                            s.iter_mut().for_each(|v| *v = sh * *v + rest);
                        }
                        None => scalar = share * scalar + (1.0 - share),
                    }
                }
                if shape.is_none() && scalar != 1.0 {
                    shape = Some(vec![f32_of(scalar); n]);
                }
            }
        }
        // _clip_to_vector_path
        let vm = self.tree.vector_mask(self.psd, i);
        if let Some(vm) = vm.filter(|v| !v.disabled) {
            let fill = self.has_fill(r);
            let mask_ok = r.mask.as_ref().map(|m| !m.has_real()).unwrap_or(false);
            if self.redraws(i) || (!fill && mask_ok) {
                let drawn = super::scanline::draw_vector_mask(&vm, (self.psd.width, self.psd.height), comp.vp);
                let mut s = shape.unwrap_or_else(|| vec![1.0; n]);
                for p in 0..n {
                    s[p] *= drawn[p];
                }
                if let Some(d) = r.mask.as_ref().and_then(|m| m.params.as_ref()).and_then(|p| p.vector_density) {
                    let dd = d as f64 / 255.0;
                    let (a, b) = (f32_of(dd), f32_of(1.0 - dd));
                    s.iter_mut().for_each(|v| *v = a * *v + b);
                }
                shape = Some(s);
            }
        }
        shape
    }

    /// `_compose_effects` (the overlays; strokes are noted as gaps).
    fn compose_effects(&mut self, comp: &Comp, i: usize, fx: &Desc, src: &mut Source) {
        let n = comp.w * comp.h;
        let bbox = self.tree.bbox(self.psd, i);
        let (bw, bh) = ((bbox.2 - bbox.0).max(0) as usize, (bbox.3 - bbox.1).max(0) as usize);
        let mut overlays: Vec<(Vec<f32>, Vec<f32>, &'static str, f32)> = vec![];
        for e in list_effects(fx, "SoFi") {
            if !e.boolean("enab").unwrap_or(false) {
                continue;
            }
            let Some(c) = desc_color(e) else { continue };
            let color = paste3(comp.vp, bbox, &solid(bw * bh, c), 1.0);
            let mode = e.enum_val("Md  ").map(super::desc_blend_name).unwrap_or("normal");
            overlays.push((color, vec![1.0; n], mode, f32_of(e.num_or("Opct", 100.0) / 100.0)));
        }
        for e in list_effects(fx, "GrFl") {
            if !e.boolean("enab").unwrap_or(false) {
                continue;
            }
            let drawn = match self.vertical_overlay(i, e) {
                Some(g) => Some(g),
                None => draw_gradient_fill(bbox, e, None),
            };
            let Some((c, s)) = drawn else { continue };
            let color = paste3(comp.vp, bbox, &c, 1.0);
            let shape = match s {
                Some(s) => paste1(comp.vp, bbox, &s, 0.0),
                None => vec![1.0; n],
            };
            let mode = e.enum_val("Md  ").map(super::desc_blend_name).unwrap_or("normal");
            overlays.push((color, shape, mode, f32_of(e.num_or("Opct", 100.0) / 100.0)));
        }
        if overlays.is_empty() {
            return;
        }
        // _EffectCanvas
        let region = src.shape.clone();
        let opacity = src.opacity;
        let k = f32_of(if opacity > 0.0 { src.fill_opacity as f64 / opacity as f64 } else { 0.0 });
        let base = src.color.clone();
        let mut alpha: Vec<f32> = (0..n).map(|p| divide(src.alpha[p], region[p], 0.0) * k).collect();
        let mut pre: Vec<f32> = (0..n * 3).map(|q| alpha[q / 3] * base[q]).collect();
        let mut shp: Vec<f32> = vec![src.fill_opacity; n];
        for (color, coverage, mode, op) in overlays {
            if !coverage.iter().any(|&v| v != 0.0) {
                continue;
            }
            for p in 0..n {
                let a = coverage[p] * op;
                let cs = [color[p * 3], color[p * 3 + 1], color[p * 3 + 2]];
                let under = if mode == "normal" {
                    cs
                } else {
                    [divide(pre[p * 3], alpha[p], cs[0]), divide(pre[p * 3 + 1], alpha[p], cs[1]), divide(pre[p * 3 + 2], alpha[p], cs[2])]
                };
                let b = blend(mode, under, cs);
                for c in 0..3 {
                    pre[p * 3 + c] = (1.0 - a) * pre[p * 3 + c] + a * ((1.0 - alpha[p]) * cs[c] + alpha[p] * b[c]);
                }
                alpha[p] = a + (1.0 - a) * alpha[p];
                shp[p] = union(shp[p], coverage[p]);
            }
        }
        for p in 0..n {
            let a = region[p] * alpha[p] * opacity;
            for c in 0..3 {
                let pm = region[p] * pre[p * 3 + c] * opacity;
                src.color[p * 3 + c] = clip01(divide(pm, a, base[p * 3 + c]));
            }
            src.shape[p] = clip01(region[p] * shp[p]);
            src.alpha[p] = clip01(a);
        }
        src.fill_opacity = 1.0;
    }

    /// `_vertical_overlay_geometry` + its ramp (draw_gradient_overlay).
    fn vertical_overlay(&self, i: usize, d: &Desc) -> Option<(Vec<f32>, Option<Vec<f32>>)> {
        let psd = self.psd;
        let kind = self.tree.layers[i].kind;
        if psd.color_mode != 3 || psd.depth != 8 || !matches!(kind, "pixel" | "shape") || d.enum_val("Type") != Some("Lnr ") {
            return None;
        }
        let gs = d.enum_val("gs99")?;
        if gs != "Gcls" && gs != "Smoo" {
            return None;
        }
        if !d.boolean("Algn").unwrap_or(true) || d.boolean("Dthr").unwrap_or(false) {
            return None;
        }
        let grad = d.desc("Grad")?;
        let smooth = grad.num_or("Intr", 4096.0);
        if grad.enum_val("GrdF") != Some("CstS") || (smooth != 0.0 && smooth != 4096.0) {
            return None;
        }
        for key in ["Clrs", "Trns"] {
            for s in grad.list(key).unwrap_or(&[]) {
                if s.as_desc().map(|s| s.num_or("Mdpn", 50.0)) != Some(50.0) {
                    return None;
                }
            }
        }
        let angle = d.num_or("Angl", 0.0);
        if angle.rem_euclid(180.0) != 90.0 {
            return None;
        }
        let lbox = self.tree.bbox(psd, i);
        let mut bx = lbox;
        if kind == "shape" {
            if let Some(vm) = self.tree.vector_mask(psd, i).filter(|v| !v.disabled && v.paths.iter().any(|p| !p.knots.is_empty())) {
                let b = vector_bbox(&vm);
                let sizes = [psd.width as f64, psd.height as f64, psd.width as f64, psd.height as f64];
                let bounds = [b.0 * sizes[0], b.1 * sizes[1], b.2 * sizes[2], b.3 * sizes[3]];
                for (v, s) in bounds.iter().zip(sizes) {
                    if !v.is_finite() || (v - v.round_ties_even()).abs() > s / (1u64 << 24) as f64 {
                        return None;
                    }
                }
                bx = (bounds[0].round_ties_even() as i32, bounds[1].round_ties_even() as i32, bounds[2].round_ties_even() as i32, bounds[3].round_ties_even() as i32);
            }
        }
        let height = (bx.3 - bx.1) as f64;
        let scale = d.num_or("Scl ", 100.0) / 100.0;
        let ofst = d.desc("Ofst");
        let hz = ofst.map(|o| o.num_or("Hrzn", 0.0)).unwrap_or(0.0);
        let vt = ofst.map(|o| o.num_or("Vrtc", 0.0)).unwrap_or(0.0);
        if (gs != "Gcls" || smooth != 0.0) && (hz != 0.0 || vt != 0.0) {
            return None;
        }
        let length = height * scale;
        let start = height * (1.0 - scale) / 2.0 + height * vt / 100.0;
        if bx.2 <= bx.0 || height <= 0.0 || length <= 0.0 || !hz.is_finite() || start.fract() != 0.0 || (start + length).fract() != 0.0 {
            return None;
        }
        let start = bx.1 as f64 + start;
        let descending = angle.rem_euclid(360.0) == 90.0;
        let (g, ga) = gradient_colors(grad)?;
        let (lw, lh) = ((lbox.2 - lbox.0).max(0) as usize, (lbox.3 - lbox.1).max(0) as usize);
        let reverse = d.boolean("Rvrs").unwrap_or(false);
        let mut color = vec![0f32; lw * lh * 3];
        let mut alpha = ga.as_ref().map(|_| vec![0f32; lw * lh]);
        let mut cv = [0f64; 3];
        let mut av = [0f64; 1];
        for y in 0..lh {
            let coord = (lbox.1 + y as i32) as f64;
            let mut ramp = ((coord - start) / length).clamp(0.0, 1.0);
            if descending != reverse {
                ramp = 1.0 - ramp;
            }
            g.at(ramp, &mut cv);
            if let Some(ga) = &ga {
                ga.at(ramp, &mut av);
            }
            for x in 0..lw {
                let p = y * lw + x;
                for c in 0..3 {
                    color[p * 3 + c] = cv[c] as f32;
                }
                if let Some(a) = alpha.as_mut() {
                    a[p] = av[0] as f32;
                }
            }
        }
        Some((color, alpha))
    }
}

fn solid(n: usize, c: [f64; 3]) -> Vec<f32> {
    let c = [c[0] as f32, c[1] as f32, c[2] as f32];
    let mut v = Vec::with_capacity(n * 3);
    for _ in 0..n {
        v.extend_from_slice(&c);
    }
    v
}

/// `masks.feathers(layer, forced=False)`.
fn feathers(m: &super::MaskData) -> (f64, f64) {
    if m.disabled() || m.has_real() {
        return (0.0, 0.0);
    }
    let Some(p) = &m.params else { return (0.0, 0.0) };
    let mut user = p.user_feather.unwrap_or(0.0).max(0.0);
    let vector = p.vector_feather.unwrap_or(0.0).max(0.0);
    if m.from_render() {
        user = 0.0;
    }
    (user, vector)
}

/// The effects of one class in the fx descriptor (a multi list replaces the single one).
fn list_effects<'d>(fx: &'d Desc, cls: &str) -> Vec<&'d Desc> {
    let multi = match cls {
        "DrSh" => Some("dropShadowMulti"),
        "IrSh" => Some("innerShadowMulti"),
        "SoFi" => Some("solidFillMulti"),
        "GrFl" => Some("gradientFillMulti"),
        "FrFX" => Some("frameFXMulti"),
        _ => None,
    };
    let mut out = vec![];
    let superseded = multi.map(|m| matches!(fx.get(m), Some(DVal::List(_)))).unwrap_or(false);
    for (k, v) in &fx.items {
        if superseded && k == cls {
            continue;
        }
        let items: Vec<&DVal> = match v {
            DVal::List(l) => l.iter().collect(),
            other => vec![other],
        };
        for it in items {
            if let DVal::Desc(d) = it {
                let present = d.boolean("present").unwrap_or(false) || d.boolean("enab").unwrap_or(false);
                if present && d.class_id == cls {
                    out.push(d);
                }
            }
        }
    }
    out
}

/// `VectorMask.bbox` (with the curves' extremes), as fractions.
pub fn vector_bbox(vm: &super::VectorMask) -> (f64, f64, f64, f64) {
    fn extrema(p0: f64, p1: f64, p2: f64, p3: f64) -> Vec<f64> {
        let a = -p0 + 3.0 * p1 - 3.0 * p2 + p3;
        let b = 2.0 * (p0 - 2.0 * p1 + p2);
        let c = p1 - p0;
        let mut ts = vec![];
        if a.abs() < 1e-12 {
            if b.abs() > 1e-12 {
                let t = -c / b;
                if 0.0 < t && t < 1.0 {
                    ts.push(t);
                }
            }
        } else {
            let disc = b * b - 4.0 * a * c;
            if disc >= -1e-12 {
                let sq = disc.max(0.0).sqrt();
                for t in [(-b + sq) / (2.0 * a), (-b - sq) / (2.0 * a)] {
                    if 0.0 < t && t < 1.0 {
                        ts.push(t);
                    }
                }
            }
        }
        ts
    }
    fn eval(p0: f64, p1: f64, p2: f64, p3: f64, t: f64) -> f64 {
        let u = 1.0 - t;
        u.powi(3) * p0 + 3.0 * u.powi(2) * t * p1 + 3.0 * u * t.powi(2) * p2 + t.powi(3) * p3
    }
    let (mut xs, mut ys) = (vec![], vec![]);
    for p in &vm.paths {
        let k = &p.knots;
        if k.is_empty() {
            continue;
        }
        if k.len() == 1 && !p.closed {
            xs.push(k[0][1].0);
            ys.push(k[0][1].1);
            continue;
        }
        let n = k.len();
        let pairs: Vec<(usize, usize)> = if p.closed { (0..n).map(|i| (i, (i + 1) % n)).collect() } else { (0..n - 1).map(|i| (i, i + 1)).collect() };
        for (a, b) in pairs {
            let (x0, y0) = k[a][1];
            let (x1, y1) = k[a][2];
            let (x2, y2) = k[b][0];
            let (x3, y3) = k[b][1];
            xs.extend([x0, x3]);
            ys.extend([y0, y3]);
            for t in extrema(x0, x1, x2, x3) {
                xs.push(eval(x0, x1, x2, x3, t));
            }
            for t in extrema(y0, y1, y2, y3) {
                ys.push(eval(y0, y1, y2, y3, t));
            }
        }
    }
    if xs.is_empty() {
        return (0.0, 0.0, 1.0, 1.0);
    }
    let mn = |v: &[f64]| v.iter().cloned().fold(f64::INFINITY, f64::min);
    let mx = |v: &[f64]| v.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    (mn(&xs), mn(&ys), mx(&xs), mx(&ys))
}

/// `draw_gradient_fill(viewport, color_mode, desc, anchor)`.
pub fn draw_gradient_fill(vp: BBox, d: &Desc, anchor: Option<BBox>) -> Option<(Vec<f32>, Option<Vec<f32>>)> {
    let (w, h) = ((vp.2 - vp.0).max(0) as usize, (vp.3 - vp.1).max(0) as usize);
    let bx = anchor.unwrap_or(vp);
    let (bh, bw) = ((bx.3 - bx.1).max(1) as f64, (bx.2 - bx.0).max(1) as f64);
    let angle = d.num_or("Angl", 0.0);
    let mut scale = d.num_or("Scl ", 100.0) / 100.0;
    let ratio = angle.rem_euclid(90.0);
    scale *= (90.0 - ratio) / 90.0 * bw + (ratio / 90.0) * bh;
    let axis = |start: i32, count: usize, extent: f64| -> Vec<f32> {
        let step = if extent > 1.0 { 2.0 * extent / scale / (extent - 1.0) } else { 0.0 };
        (0..count).map(|k| (-extent / scale + (start as f64 + k as f64) * step) as f32).collect()
    };
    let xs = axis(vp.0 - bx.0, w, bw);
    let ys = axis(vp.1 - bx.1, h, bh);
    let kind = d.enum_val("Type")?;
    let theta = angle.rem_euclid(360.0).to_radians();
    let (ct, st) = (theta.cos(), theta.sin());
    let reverse = d.boolean("Rvrs").unwrap_or(false);
    let (g, ga) = gradient_colors(d.desc("Grad")?)?;
    let mut color = vec![0f32; w * h * 3];
    let mut alpha = ga.as_ref().map(|_| vec![0f32; w * h]);
    let mut cv = [0f64; 3];
    let mut av = [0f64; 1];
    for y in 0..h {
        for x in 0..w {
            let (xv, yv) = (xs[x] as f64, ys[y] as f64);
            let z = match kind {
                "Lnr " => 0.5 * (ct * xv - st * yv + 1.0),
                "Rdl " => {
                    let (xf, yf) = (xs[x], ys[y]);
                    (xf.powi(2) + yf.powi(2)).sqrt() as f64
                }
                "Angl" => ((180.0 * yv.atan2(xv) / std::f64::consts::PI) + angle).rem_euclid(360.0) / 360.0,
                "Rflc" => (ct * xv - st * yv).abs(),
                "Dmnd" => (ct * xv - st * yv).abs() + (st * xv + ct * yv).abs(),
                _ => 0.5,
            };
            let mut z = z.clamp(0.0, 1.0);
            if reverse {
                z = 1.0 - z;
            }
            g.at(z, &mut cv);
            let p = y * w + x;
            for c in 0..3 {
                color[p * 3 + c] = cv[c] as f32;
            }
            if let (Some(a), Some(ga)) = (alpha.as_mut(), ga.as_ref()) {
                ga.at(z, &mut av);
                a[p] = av[0] as f32;
            }
        }
    }
    Some((color, alpha))
}
