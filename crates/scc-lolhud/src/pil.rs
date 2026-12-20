//! The Pillow operations the HUD's screen reading uses (ocr.py, sidebar.py,
//! dragons.py, cooldowns.py), on 8-bit pictures of 1 ("L") or 3 ("RGB")
//! bands, ported from Pillow's C code so the pictures (and what's read off
//! them) come out the same: crop, resize (bicubic, Lanczos: Resample.c),
//! convert to L, point / lighter / subtract, autocontrast, invert, expand,
//! MaxFilter, composite, getbbox.

/// A picture: `bands` bytes a pixel, rows `w * bands` bytes long.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Img {
    pub w: usize,
    pub h: usize,
    pub bands: usize,
    pub px: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Bicubic,
    Lanczos,
}

impl Filter {
    fn support(self) -> f64 {
        match self {
            Filter::Bicubic => 2.0,
            Filter::Lanczos => 3.0,
        }
    }
    fn f(self, x: f64) -> f64 {
        match self {
            Filter::Bicubic => {
                // (a = -0.5)
                let a = -0.5;
                let x = x.abs();
                if x < 1.0 {
                    ((a + 2.0) * x - (a + 3.0)) * x * x + 1.0
                } else if x < 2.0 {
                    (((x - 5.0) * x + 8.0) * x - 4.0) * a
                } else {
                    0.0
                }
            }
            Filter::Lanczos => {
                if (-3.0..3.0).contains(&x) {
                    sinc(x) * sinc(x / 3.0)
                } else {
                    0.0
                }
            }
        }
    }
}

fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        return 1.0;
    }
    let x = x * std::f64::consts::PI;
    x.sin() / x
}

const PRECISION_BITS: i32 = 32 - 8 - 2;

fn clip8(v: i32) -> u8 {
    (v >> PRECISION_BITS).clamp(0, 255) as u8
}

type Coeffs = (usize, Vec<(usize, usize)>, Vec<i32>);

/// `precompute_coeffs` + `normalize_coeffs_8bpc`.
fn coeffs(filter: Filter, in_size: usize, in0: f64, in1: f64, out_size: usize) -> Coeffs {
    let scale = (in1 - in0) / out_size as f64;
    let filterscale = if scale < 1.0 { 1.0 } else { scale };
    let support = filter.support() * filterscale;
    let ksize = support.ceil() as usize * 2 + 1;
    let mut kk = vec![0f64; out_size * ksize];
    let mut bounds = Vec::with_capacity(out_size);
    let inv = 1.0 / filterscale;
    for xx in 0..out_size {
        let center = in0 + (xx as f64 + 0.5) * scale;
        let mut ww = 0.0;
        let xmin = ((center - support + 0.5) as i32).max(0) as usize;
        let xmax = ((center + support + 0.5) as i32).min(in_size as i32);
        let xmax = (xmax - xmin as i32).max(0) as usize;
        let k = &mut kk[xx * ksize..(xx + 1) * ksize];
        for (x, kx) in k.iter_mut().enumerate().take(xmax) {
            let w = filter.f((x as f64 + xmin as f64 - center + 0.5) * inv);
            *kx = w;
            ww += w;
        }
        if ww != 0.0 {
            for kx in k.iter_mut().take(xmax) {
                *kx /= ww;
            }
        }
        bounds.push((xmin, xmax));
    }
    let one = (1i64 << PRECISION_BITS) as f64;
    let fixed = kk.iter().map(|&v| if v < 0.0 { (-0.5 + v * one) as i32 } else { (0.5 + v * one) as i32 }).collect();
    (ksize, bounds, fixed)
}

impl Img {
    pub fn new(w: usize, h: usize, bands: usize, fill: u8) -> Img {
        Img { w, h, bands, px: vec![fill; w * h * bands] }
    }

    /// An RGB picture from packed RGB bytes.
    pub fn rgb(w: usize, h: usize, px: Vec<u8>) -> Img {
        Img { w, h, bands: 3, px }
    }

    /// Opens a PNG / JPEG as RGB (`Image.open(..).convert("RGB")`).
    pub fn open_rgb(data: &[u8]) -> Result<Img, String> {
        let im = image::load_from_memory(data).map_err(|e| e.to_string())?;
        let rgba = im.to_rgba8();
        let (w, h) = (rgba.width() as usize, rgba.height() as usize);
        let mut px = Vec::with_capacity(w * h * 3);
        for p in rgba.pixels() {
            px.extend_from_slice(&p.0[..3]);
        }
        Ok(Img::rgb(w, h, px))
    }

    pub fn open_rgb_file(path: &std::path::Path) -> Result<Img, String> {
        Img::open_rgb(&std::fs::read(path).map_err(|e| e.to_string())?)
    }

    /// `px[x, y]` of an RGB picture (negative indexes count from the end,
    /// as Pillow's pixel access does); None outside.
    pub fn at(&self, x: i64, y: i64) -> Option<[u8; 3]> {
        let x = if x < 0 { x + self.w as i64 } else { x };
        let y = if y < 0 { y + self.h as i64 } else { y };
        if x < 0 || y < 0 || x >= self.w as i64 || y >= self.h as i64 {
            return None;
        }
        let i = (y as usize * self.w + x as usize) * self.bands;
        Some(match self.bands {
            1 => [self.px[i]; 3],
            _ => [self.px[i], self.px[i + 1], self.px[i + 2]],
        })
    }

    pub fn get(&self, x: usize, y: usize) -> &[u8] {
        let i = (y * self.w + x) * self.bands;
        &self.px[i..i + self.bands]
    }

    /// `crop((x0, y0, x1, y1))`: outside the picture is black.
    pub fn crop(&self, x0: i64, y0: i64, x1: i64, y1: i64) -> Img {
        let w = (x1 - x0).max(0) as usize;
        let h = (y1 - y0).max(0) as usize;
        let mut out = Img::new(w, h, self.bands, 0);
        for y in 0..h {
            let sy = y0 + y as i64;
            if sy < 0 || sy >= self.h as i64 {
                continue;
            }
            for x in 0..w {
                let sx = x0 + x as i64;
                if sx < 0 || sx >= self.w as i64 {
                    continue;
                }
                let s = (sy as usize * self.w + sx as usize) * self.bands;
                let d = (y * w + x) * self.bands;
                out.px[d..d + self.bands].copy_from_slice(&self.px[s..s + self.bands]);
            }
        }
        out
    }

    fn pass_h(&self, rows: std::ops::Range<usize>, out_w: usize, c: &Coeffs) -> Img {
        let (ksize, bounds, k) = c;
        let b = self.bands;
        let h = rows.len();
        let mut px = vec![0u8; out_w * h * b];
        for (yy, y) in rows.enumerate() {
            let line = &self.px[y * self.w * b..(y + 1) * self.w * b];
            for xx in 0..out_w {
                let (xmin, xmax) = bounds[xx];
                let kx = &k[xx * ksize..];
                let mut ss = [1i32 << (PRECISION_BITS - 1); 4];
                for x in 0..xmax {
                    let p = &line[(x + xmin) * b..(x + xmin) * b + b];
                    for c in 0..b {
                        ss[c] = ss[c].wrapping_add(p[c] as i32 * kx[x]);
                    }
                }
                let o = (yy * out_w + xx) * b;
                for c in 0..b {
                    px[o + c] = clip8(ss[c]);
                }
            }
        }
        Img { w: out_w, h, bands: b, px }
    }

    fn pass_v(&self, out_h: usize, c: &Coeffs) -> Img {
        let (ksize, bounds, k) = c;
        let (w, b) = (self.w, self.bands);
        let mut px = vec![0u8; w * out_h * b];
        for yy in 0..out_h {
            let (ymin, ymax) = bounds[yy];
            let ky = &k[yy * ksize..];
            for xx in 0..w {
                let mut ss = [1i32 << (PRECISION_BITS - 1); 4];
                for y in 0..ymax {
                    let o = ((y + ymin) * w + xx) * b;
                    for c in 0..b {
                        ss[c] = ss[c].wrapping_add(self.px[o + c] as i32 * ky[y]);
                    }
                }
                let o = (yy * w + xx) * b;
                for c in 0..b {
                    px[o + c] = clip8(ss[c]);
                }
            }
        }
        Img { w, h: out_h, bands: b, px }
    }

    /// `resize((w, h), filter)` (`ImagingResampleInner`).
    pub fn resize(&self, xsize: usize, ysize: usize, filter: Filter) -> Img {
        if xsize == self.w && ysize == self.h {
            return self.clone();
        }
        if self.w == 0 || self.h == 0 || xsize == 0 || ysize == 0 {
            return Img::new(xsize, ysize, self.bands, 0);
        }
        let need_h = xsize != self.w;
        let need_v = ysize != self.h;
        let horizontal_first =
            !((self.h as i64 - ysize as i64) > 0 && (self.h as i64 - ysize as i64) > (self.w as i64 - xsize as i64) * 2);
        let mut vert = None;
        if (need_h && horizontal_first) || need_v {
            vert = Some(coeffs(filter, self.h, 0.0, self.h as f64, ysize));
        }
        let mut cur: Option<Img> = None;
        if horizontal_first {
            if need_h {
                let v = vert.as_mut().unwrap();
                let first = v.1[0].0;
                let last = v.1[ysize - 1].0 + v.1[ysize - 1].1;
                if first != 0 {
                    for b in v.1.iter_mut() {
                        b.0 -= first;
                    }
                }
                let ch = coeffs(filter, self.w, 0.0, self.w as f64, xsize);
                cur = Some(self.pass_h(first..last, xsize, &ch));
            }
            if need_v {
                let src = cur.as_ref().unwrap_or(self);
                cur = Some(src.pass_v(ysize, vert.as_ref().unwrap()));
            }
        } else {
            if need_v {
                cur = Some(self.pass_v(ysize, vert.as_ref().unwrap()));
            }
            if need_h {
                let ch = coeffs(filter, self.w, 0.0, self.w as f64, xsize);
                let src = cur.as_ref().unwrap_or(self);
                cur = Some(src.pass_h(0..src.h, xsize, &ch));
            }
        }
        cur.unwrap_or_else(|| self.clone())
    }

    /// `convert("L")` (ITU-R 601-2 luma, Pillow's rounding).
    pub fn to_l(&self) -> Img {
        if self.bands == 1 {
            return self.clone();
        }
        let mut px = Vec::with_capacity(self.w * self.h);
        for p in self.px.chunks_exact(self.bands) {
            px.push(((p[0] as u32 * 19595 + p[1] as u32 * 38470 + p[2] as u32 * 7471 + 0x8000) >> 16) as u8);
        }
        Img { w: self.w, h: self.h, bands: 1, px }
    }

    /// One band of an RGB picture (`split()[i]`).
    pub fn band(&self, i: usize) -> Img {
        Img { w: self.w, h: self.h, bands: 1, px: self.px.iter().skip(i).step_by(self.bands).copied().collect() }
    }

    /// `point(lut)` on every band.
    pub fn point(&self, f: impl Fn(u8) -> u8) -> Img {
        let lut: Vec<u8> = (0..=255u8).map(&f).collect();
        Img { w: self.w, h: self.h, bands: self.bands, px: self.px.iter().map(|&v| lut[v as usize]).collect() }
    }

    /// `ImageChops.lighter(self, other)`.
    pub fn lighter(&self, o: &Img) -> Img {
        Img { w: self.w, h: self.h, bands: self.bands, px: self.px.iter().zip(&o.px).map(|(a, b)| *a.max(b)).collect() }
    }

    /// `ImageChops.subtract(self, other)` (scale 1, offset 0).
    pub fn subtract(&self, o: &Img) -> Img {
        Img {
            w: self.w,
            h: self.h,
            bands: self.bands,
            px: self.px.iter().zip(&o.px).map(|(a, b)| a.saturating_sub(*b)).collect(),
        }
    }

    /// `ImageOps.invert`.
    pub fn invert(&self) -> Img {
        self.point(|v| 255 - v)
    }

    /// `ImageOps.autocontrast(self, cutoff)` of an L picture.
    pub fn autocontrast(&self, cutoff: u64) -> Img {
        let mut h = [0u64; 256];
        for &v in &self.px {
            h[v as usize] += 1;
        }
        if cutoff > 0 {
            let n: u64 = h.iter().sum();
            let mut cut = n * cutoff / 100;
            for lo in 0..256 {
                if cut > h[lo] {
                    cut -= h[lo];
                    h[lo] = 0;
                } else {
                    h[lo] -= cut;
                    cut = 0;
                }
                if cut == 0 {
                    break;
                }
            }
            let mut cut = n * cutoff / 100;
            for hi in (0..256).rev() {
                if cut > h[hi] {
                    cut -= h[hi];
                    h[hi] = 0;
                } else {
                    h[hi] -= cut;
                    cut = 0;
                }
                if cut == 0 {
                    break;
                }
            }
        }
        let lo = (0..256).find(|&i| h[i] != 0).unwrap_or(255);
        let hi = (0..256).rev().find(|&i| h[i] != 0).unwrap_or(0);
        if hi <= lo {
            return self.clone();
        }
        let scale = 255.0 / (hi - lo) as f64;
        let offset = -(lo as f64) * scale;
        let lut: Vec<u8> = (0..256).map(|ix| ((ix as f64 * scale + offset) as i64).clamp(0, 255) as u8).collect();
        self.point(|v| lut[v as usize])
    }

    /// `ImageOps.expand(self, border, fill)`.
    pub fn expand(&self, border: usize, fill: u8) -> Img {
        let mut out = Img::new(self.w + 2 * border, self.h + 2 * border, self.bands, fill);
        out.paste(self, border as i64, border as i64);
        out
    }

    /// `paste(other, (x, y))` (same bands).
    pub fn paste(&mut self, o: &Img, x: i64, y: i64) {
        for yy in 0..o.h {
            let dy = y + yy as i64;
            if dy < 0 || dy >= self.h as i64 {
                continue;
            }
            for xx in 0..o.w {
                let dx = x + xx as i64;
                if dx < 0 || dx >= self.w as i64 {
                    continue;
                }
                let s = (yy * o.w + xx) * o.bands;
                let d = (dy as usize * self.w + dx as usize) * self.bands;
                if o.bands == self.bands {
                    self.px[d..d + self.bands].copy_from_slice(&o.px[s..s + o.bands]);
                } else if o.bands == 1 {
                    for c in 0..self.bands {
                        self.px[d + c] = o.px[s];
                    }
                } else {
                    let p = &o.px[s..s + 3];
                    self.px[d] = ((p[0] as u32 * 19595 + p[1] as u32 * 38470 + p[2] as u32 * 7471 + 0x8000) >> 16) as u8;
                }
            }
        }
    }

    /// `filter(ImageFilter.MaxFilter(3))` (edges repeated, as Pillow expands).
    pub fn max_filter3(&self) -> Img {
        let mut out = self.clone();
        let (w, h, b) = (self.w as i64, self.h as i64, self.bands);
        for y in 0..h {
            for x in 0..w {
                for c in 0..b {
                    let mut m = 0u8;
                    for dy in -1..=1 {
                        for dx in -1..=1 {
                            let sx = (x + dx).clamp(0, w - 1) as usize;
                            let sy = (y + dy).clamp(0, h - 1) as usize;
                            m = m.max(self.px[(sy * self.w + sx) * b + c]);
                        }
                    }
                    out.px[(y as usize * self.w + x as usize) * b + c] = m;
                }
            }
        }
        out
    }

    /// `Image.composite(self, other, mask)` with an L mask.
    pub fn composite(&self, other: &Img, mask: &Img) -> Img {
        let mut out = other.clone();
        let b = self.bands;
        for i in 0..self.w * self.h {
            let m = mask.px[i] as u32;
            for c in 0..b {
                let a = self.px[i * b + c] as u32;
                let o = other.px[i * b + c] as u32;
                // (Pillow's paste blend: tmp = in * m + out * (255 - m) + 128; (tmp + (tmp >> 8)) >> 8)
                let tmp = a * m + o * (255 - m) + 128;
                out.px[i * b + c] = ((tmp + (tmp >> 8)) >> 8) as u8;
            }
        }
        out
    }

    /// `getbbox()`: the box of the non-zero pixels, or None.
    pub fn getbbox(&self) -> Option<(usize, usize, usize, usize)> {
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        for y in 0..self.h {
            for x in 0..self.w {
                if self.get(x, y).iter().any(|&v| v != 0) {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x + 1);
                    y1 = y1.max(y + 1);
                }
            }
        }
        if x0 == usize::MAX {
            None
        } else {
            Some((x0, y0, x1, y1))
        }
    }

    /// `getextrema()` of an L picture.
    pub fn extrema(&self) -> (u8, u8) {
        (self.px.iter().copied().min().unwrap_or(0), self.px.iter().copied().max().unwrap_or(0))
    }

    /// The picture as a PNG.
    pub fn png(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let color = match self.bands {
            1 => image::ExtendedColorType::L8,
            4 => image::ExtendedColorType::Rgba8,
            _ => image::ExtendedColorType::Rgb8,
        };
        let enc = image::codecs::png::PngEncoder::new(&mut out);
        use image::ImageEncoder;
        let _ = enc.write_image(&self.px, self.w as u32, self.h as u32, color);
        out
    }

    /// `convert("RGB")`.
    pub fn to_rgb(&self) -> Img {
        match self.bands {
            3 => self.clone(),
            1 => Img { w: self.w, h: self.h, bands: 3, px: self.px.iter().flat_map(|&v| [v, v, v]).collect() },
            b => Img { w: self.w, h: self.h, bands: 3, px: self.px.chunks(b).flat_map(|c| [c[0], c[1], c[2]]).collect() },
        }
    }

    fn put(&mut self, x: i64, y: i64, c: [u8; 3]) {
        if x < 0 || y < 0 || x >= self.w as i64 || y >= self.h as i64 || self.bands < 3 {
            return;
        }
        let i = (y as usize * self.w + x as usize) * self.bands;
        self.px[i..i + 3].copy_from_slice(&c);
    }

    /// `ImageDraw.rectangle([x0, y0, x1, y1], outline=c, width=w)`.
    pub fn rectangle(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, c: [u8; 3], width: i64) {
        let (x0, y0, x1, y1) = (x0.round() as i64, y0.round() as i64, x1.round() as i64, y1.round() as i64);
        for y in y0..=y1 {
            for x in x0..=x1 {
                if x - x0 < width || x1 - x < width || y - y0 < width || y1 - y < width {
                    self.put(x, y, c);
                }
            }
        }
    }

    /// `ImageDraw.ellipse([x0, y0, x1, y1], outline=c, width=w)`.
    pub fn ellipse(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, c: [u8; 3], width: i64) {
        let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        let (rx, ry) = ((x1 - x0) / 2.0, (y1 - y0) / 2.0);
        if rx <= 0.0 || ry <= 0.0 {
            return;
        }
        let w = width as f64;
        for y in y0.floor() as i64..=y1.ceil() as i64 {
            for x in x0.floor() as i64..=x1.ceil() as i64 {
                let (dx, dy) = (x as f64 + 0.5 - cx, y as f64 + 0.5 - cy);
                let outer = (dx / rx).powi(2) + (dy / ry).powi(2);
                let (irx, iry) = ((rx - w).max(0.0), (ry - w).max(0.0));
                let inner = if irx > 0.0 && iry > 0.0 { (dx / irx).powi(2) + (dy / iry).powi(2) } else { f64::INFINITY };
                if outer <= 1.0 && inner > 1.0 {
                    self.put(x, y, c);
                }
            }
        }
    }

    /// The picture as a JPEG (quality 0-100).
    pub fn jpeg(&self, quality: u8) -> Vec<u8> {
        let mut out = Vec::new();
        let rgb = if self.bands == 1 {
            Img { w: self.w, h: self.h, bands: 3, px: self.px.iter().flat_map(|&v| [v, v, v]).collect() }
        } else {
            self.clone()
        };
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
        let _ = enc.encode(&rgb.px, rgb.w as u32, rgb.h as u32, image::ExtendedColorType::Rgb8);
        out
    }

    /// `thumbnail((w, h))`: shrunk to fit, aspect kept (never enlarged).
    pub fn thumbnail(&self, w: usize, h: usize) -> Img {
        if self.w <= w && self.h <= h {
            return self.clone();
        }
        let aspect = self.w as f64 / self.h as f64;
        let (mut nw, mut nh) = (w, h);
        // (Pillow's round_aspect: floor or ceil, whichever keeps the aspect best)
        let pick = |n: f64, key: &dyn Fn(f64) -> f64| -> usize {
            let (a, b) = (n.floor(), n.ceil());
            (if key(b) < key(a) { b } else { a }).max(1.0) as usize
        };
        if w as f64 / h as f64 >= aspect {
            let y = h as f64;
            nw = pick(y * aspect, &|n| (aspect - n / y).abs());
        } else {
            let x = w as f64;
            nh = pick(x / aspect, &|n| if n == 0.0 { 0.0 } else { (aspect - x / n).abs() });
        }
        self.resize(nw, nh, Filter::Bicubic)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basics() {
        let im = Img::rgb(2, 1, vec![255, 0, 0, 0, 0, 255]);
        assert_eq!(im.to_l().px, vec![76, 29]);
        assert_eq!(im.crop(-1, 0, 2, 1).px[..3], [0, 0, 0]);
        let g = Img::new(4, 4, 1, 10);
        assert_eq!(g.resize(2, 2, Filter::Lanczos).px, vec![10; 4]);
        assert_eq!(g.resize(8, 8, Filter::Bicubic).px, vec![10; 64]);
        let mut d = Img::new(3, 3, 1, 0);
        d.px[4] = 200;
        assert_eq!(d.max_filter3().px, vec![200; 9]);
        assert_eq!(d.getbbox(), Some((1, 1, 2, 2)));
    }
}
