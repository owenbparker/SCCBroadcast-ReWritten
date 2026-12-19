//! The Pillow operations the Figma importers use on pictures, ported from
//! Pillow 13's C code so the pictures come out pixel-equal:
//!
//! * `Image.open(..).convert("RGBA")` ([`open_rgba`]): PNG decoded exactly
//!   as Pillow does (8-bit, 16-bit taken by its high byte, low bit depths
//!   scaled, palette / tRNS transparency, 16-bit grey clipped as Pillow's
//!   I;16 -> L does). JPEG, GIF, WebP and BMP go through the `image` crate:
//!   JPEG pixels can differ from libjpeg-turbo's by a level or two (IDCT and
//!   chroma upsampling rounding), see the crate docs.
//! * `Image.resize(size, LANCZOS, box)` (libImaging/Resample.c, on the
//!   premultiplied "RGBa" picture as Image.resize does for RGBA), and
//!   `ImageOps.fit`;
//! * `Image.transform(size, AFFINE, data, BICUBIC, fillcolor=(0,0,0,0))`
//!   (libImaging/Geometry.c), `rotate` by quarter turns, `ImageOps.mirror`,
//!   `paste`, `putalpha(getchannel("A").point(..))`;
//! * `ImageDraw.ellipse` and `ImageDraw.rounded_rectangle` filled on an "L"
//!   mask (libImaging/Draw.c's ellipse, pie slice and rectangle).

/// An 8-bit RGBA picture (Pillow mode "RGBA", or "RGBa" while premultiplied).
#[derive(Clone, Debug, PartialEq)]
pub struct Rgba {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

/// An 8-bit one-band picture (Pillow mode "L").
#[derive(Clone, Debug, PartialEq)]
pub struct Mask {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

/// `Image.open(io.BytesIO(data)); image.load(); image.convert("RGBA")`.
pub fn open_rgba(data: &[u8]) -> Result<Rgba, String> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return open_png(data);
    }
    let img = image::load_from_memory(data).map_err(|_| "cannot identify image file".to_string())?;
    let rgba = img.to_rgba8();
    Ok(Rgba { w: rgba.width() as usize, h: rgba.height() as usize, px: rgba.into_raw() })
}

fn open_png(data: &[u8]) -> Result<Rgba, String> {
    let mut probe = png::Decoder::new(std::io::Cursor::new(data));
    probe.set_transformations(png::Transformations::IDENTITY);
    let info = probe.read_info().map_err(|e| format!("cannot identify image file ({e})"))?;
    let (ct, depth) = (info.info().color_type, info.info().bit_depth);
    drop(info);
    // Pillow opens 16-bit grey as "I;16" and converts it to 8 bits by clipping.
    let grey16 = ct == png::ColorType::Grayscale && depth == png::BitDepth::Sixteen;
    let mut dec = png::Decoder::new(std::io::Cursor::new(data));
    dec.set_transformations(if grey16 { png::Transformations::IDENTITY } else { png::Transformations::EXPAND | png::Transformations::STRIP_16 });
    let mut r = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; r.output_buffer_size().ok_or("picture too large")?];
    let fr = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let (w, h) = (fr.width as usize, fr.height as usize);
    let line = fr.line_size;
    let (oct, _) = r.output_color_type();
    let mut px = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let row = &buf[y * line..];
        for x in 0..w {
            match (grey16, oct) {
                (true, _) => {
                    let v = u16::from_be_bytes([row[x * 2], row[x * 2 + 1]]);
                    let l = v.min(255) as u8;
                    px.extend_from_slice(&[l, l, l, 255]);
                }
                (_, png::ColorType::Grayscale) => {
                    let l = row[x];
                    px.extend_from_slice(&[l, l, l, 255]);
                }
                (_, png::ColorType::GrayscaleAlpha) => {
                    let l = row[x * 2];
                    px.extend_from_slice(&[l, l, l, row[x * 2 + 1]]);
                }
                (_, png::ColorType::Rgb) => {
                    px.extend_from_slice(&row[x * 3..x * 3 + 3]);
                    px.push(255);
                }
                (_, png::ColorType::Rgba) => px.extend_from_slice(&row[x * 4..x * 4 + 4]),
                _ => return Err("unsupported PNG".into()),
            }
        }
    }
    Ok(Rgba { w, h, px })
}

// --- Resample.c ---------------------------------------------------------------------------------
const PRECISION_BITS: i32 = 32 - 8 - 2;

fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        return 1.0;
    }
    let x = x * std::f64::consts::PI;
    x.sin() / x
}

fn lanczos(x: f64) -> f64 {
    if (-3.0..3.0).contains(&x) {
        sinc(x) * sinc(x / 3.0)
    } else {
        0.0
    }
}

fn clip8(v: i32) -> u8 {
    (v >> PRECISION_BITS).clamp(0, 255) as u8
}

/// `precompute_coeffs` + `normalize_coeffs_8bpc`: (ksize, bounds, fixed-point coefficients).
fn coeffs(in_size: usize, in0: f32, in1: f32, out_size: usize) -> (usize, Vec<(usize, usize)>, Vec<i32>) {
    let scale = (in1 - in0) as f64 / out_size as f64;
    let filterscale = if scale < 1.0 { 1.0 } else { scale };
    let support = 3.0 * filterscale;
    let ksize = support.ceil() as usize * 2 + 1;
    let mut kk = vec![0f64; out_size * ksize];
    let mut bounds = Vec::with_capacity(out_size);
    let inv = 1.0 / filterscale;
    for xx in 0..out_size {
        let center = in0 as f64 + (xx as f64 + 0.5) * scale;
        let mut ww = 0.0;
        let xmin = ((center - support + 0.5) as i32).max(0) as usize;
        let xmax = ((center + support + 0.5) as i32).min(in_size as i32);
        let xmax = (xmax - xmin as i32).max(0) as usize;
        let k = &mut kk[xx * ksize..(xx + 1) * ksize];
        for (x, kx) in k.iter_mut().enumerate().take(xmax) {
            let w = lanczos((x as f64 + xmin as f64 - center + 0.5) * inv);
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
    let fixed = kk
        .iter()
        .map(|&v| if v < 0.0 { (-0.5 + v * (1 << PRECISION_BITS) as f64) as i32 } else { (0.5 + v * (1 << PRECISION_BITS) as f64) as i32 })
        .collect();
    (ksize, bounds, fixed)
}

fn pass_h(src: &Rgba, rows: std::ops::Range<usize>, out_w: usize, ksize: usize, bounds: &[(usize, usize)], k: &[i32]) -> Rgba {
    let h = rows.len();
    let mut px = vec![0u8; out_w * h * 4];
    for (yy, y) in rows.enumerate() {
        let line = &src.px[y * src.w * 4..(y + 1) * src.w * 4];
        for xx in 0..out_w {
            let (xmin, xmax) = bounds[xx];
            let kx = &k[xx * ksize..];
            let mut ss = [1i32 << (PRECISION_BITS - 1); 4];
            for x in 0..xmax {
                let p = &line[(x + xmin) * 4..(x + xmin) * 4 + 4];
                for b in 0..4 {
                    ss[b] = ss[b].wrapping_add(p[b] as i32 * kx[x]);
                }
            }
            let o = (yy * out_w + xx) * 4;
            for b in 0..4 {
                px[o + b] = clip8(ss[b]);
            }
        }
    }
    Rgba { w: out_w, h, px }
}

fn pass_v(src: &Rgba, out_h: usize, ksize: usize, bounds: &[(usize, usize)], k: &[i32]) -> Rgba {
    let w = src.w;
    let mut px = vec![0u8; w * out_h * 4];
    for yy in 0..out_h {
        let (ymin, ymax) = bounds[yy];
        let ky = &k[yy * ksize..];
        for xx in 0..w {
            let mut ss = [1i32 << (PRECISION_BITS - 1); 4];
            for y in 0..ymax {
                let p = &src.px[((y + ymin) * w + xx) * 4..((y + ymin) * w + xx) * 4 + 4];
                for b in 0..4 {
                    ss[b] = ss[b].wrapping_add(p[b] as i32 * ky[y]);
                }
            }
            let o = (yy * w + xx) * 4;
            for b in 0..4 {
                px[o + b] = clip8(ss[b]);
            }
        }
    }
    Rgba { w, h: out_h, px }
}

/// `ImagingResampleInner` with the Lanczos filter (any 4-band 8-bit picture).
fn resample(im: &Rgba, xsize: usize, ysize: usize, bx: [f32; 4]) -> Rgba {
    let need_h = xsize != im.w || bx[0] != 0.0 || bx[2] != xsize as f32;
    let need_v = ysize != im.h || bx[1] != 0.0 || bx[3] != ysize as f32;
    let horizontal_first = !((im.h as i64 - ysize as i64) > 0 && (im.h as i64 - ysize as i64) > (im.w as i64 - xsize as i64) * 2);
    let mut vert = None;
    if (need_h && horizontal_first) || need_v {
        vert = Some(coeffs(im.h, bx[1], bx[3], ysize));
    }
    let mut cur: Option<Rgba> = None;
    if horizontal_first {
        if need_h {
            let (kv, bv, _) = vert.as_mut().unwrap();
            let _ = kv;
            let first = bv[0].0;
            let last = bv[ysize - 1].0 + bv[ysize - 1].1;
            if first != 0 {
                for b in bv.iter_mut() {
                    b.0 -= first;
                }
            }
            let (kh, bh, ch) = coeffs(im.w, bx[0], bx[2], xsize);
            cur = Some(pass_h(im, first..last, xsize, kh, &bh, &ch));
        }
        if need_v {
            let (kv, bv, cv) = vert.as_ref().unwrap();
            let src = cur.as_ref().unwrap_or(im);
            cur = Some(pass_v(src, ysize, *kv, bv, cv));
        }
    } else {
        if need_v {
            let (kv, bv, cv) = vert.as_ref().unwrap();
            cur = Some(pass_v(im, ysize, *kv, bv, cv));
        }
        if need_h {
            let (kh, bh, ch) = coeffs(im.w, bx[0], bx[2], xsize);
            let src = cur.as_ref().unwrap_or(im);
            let h = src.h;
            cur = Some(pass_h(src, 0..h, xsize, kh, &bh, &ch));
        }
    }
    cur.unwrap_or_else(|| im.clone())
}

impl Rgba {
    /// `Image.new("RGBA", (w, h), (0, 0, 0, 0))`.
    pub fn new(w: usize, h: usize) -> Rgba {
        Rgba { w, h, px: vec![0; w * h * 4] }
    }

    /// RGBA -> RGBa (`rgbA2rgba`).
    fn premultiply(&self) -> Rgba {
        let mut px = self.px.clone();
        for p in px.chunks_exact_mut(4) {
            let a = p[3] as u32;
            for c in &mut p[..3] {
                let t = *c as u32 * a + 128;
                *c = (((t >> 8) + t) >> 8) as u8;
            }
        }
        Rgba { w: self.w, h: self.h, px }
    }

    /// RGBa -> RGBA (`rgba2rgbA`).
    fn unpremultiply(mut self) -> Rgba {
        for p in self.px.chunks_exact_mut(4) {
            let a = p[3] as u32;
            if a != 255 && a != 0 {
                for c in &mut p[..3] {
                    *c = ((255 * *c as u32) / a).min(255) as u8;
                }
            }
        }
        self
    }

    fn crop(&self, x0: usize, y0: usize, w: usize, h: usize) -> Rgba {
        let mut out = Rgba::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let (sx, sy) = (x0 + x, y0 + y);
                if sx < self.w && sy < self.h {
                    let s = (sy * self.w + sx) * 4;
                    out.px[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&self.px[s..s + 4]);
                }
            }
        }
        out
    }

    /// `image.resize((w, h), Image.LANCZOS, box=box)` (box as Python floats).
    pub fn resize(&self, w: usize, h: usize, bx: Option<[f64; 4]>) -> Result<Rgba, String> {
        let bx = bx.unwrap_or([0.0, 0.0, self.w as f64, self.h as f64]);
        if self.w == w && self.h == h && bx == [0.0, 0.0, self.w as f64, self.h as f64] {
            return Ok(self.clone());
        }
        let b = [bx[0] as f32, bx[1] as f32, bx[2] as f32, bx[3] as f32];
        if w < 1 || h < 1 {
            return Err("height and width must be > 0".into());
        }
        if b[0] < 0.0 || b[1] < 0.0 {
            return Err("box offset can't be negative".into());
        }
        if b[2] > self.w as f32 || b[3] > self.h as f32 {
            return Err("box can't exceed original image size".into());
        }
        if b[2] - b[0] < 0.0 || b[3] - b[1] < 0.0 {
            return Err("box can't be empty".into());
        }
        let pre = self.premultiply();
        let out = if b[0] - (b[0] as i32) as f32 == 0.0 && b[2] - b[0] == w as f32 && b[1] - (b[1] as i32) as f32 == 0.0 && b[3] - b[1] == h as f32 {
            pre.crop(b[0] as usize, b[1] as usize, w, h)
        } else {
            resample(&pre, w, h, b)
        };
        Ok(out.unpremultiply())
    }

    /// `ImageOps.fit(image, (w, h), Image.LANCZOS)` (centred, no bleed).
    pub fn fit(&self, w: usize, h: usize) -> Result<Rgba, String> {
        if w == 0 || h == 0 {
            return Ok(Rgba::new(w, h));
        }
        let live = (self.w as f64, self.h as f64);
        if live.1 == 0.0 {
            return Ok(Rgba::new(w, h));
        }
        let live_ratio = live.0 / live.1;
        let out_ratio = w as f64 / h as f64;
        let (cw, ch) = if live_ratio == out_ratio {
            live
        } else if live_ratio >= out_ratio {
            (out_ratio * live.1, live.1)
        } else {
            (live.0, live.0 / out_ratio)
        };
        let left = (live.0 - cw) * 0.5;
        let top = (live.1 - ch) * 0.5;
        self.resize(w, h, Some([left, top, left + cw, top + ch]))
    }

    /// `image.rotate(-90 * rot, expand=True)` for rot in 1..=3 (clockwise quarter turns).
    pub fn rotate_cw(&self, rot: u32) -> Rgba {
        let (w, h) = (self.w, self.h);
        match rot % 4 {
            0 => self.clone(),
            2 => {
                let mut out = Rgba::new(w, h);
                for y in 0..h {
                    for x in 0..w {
                        let s = ((h - 1 - y) * w + (w - 1 - x)) * 4;
                        out.px[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&self.px[s..s + 4]);
                    }
                }
                out
            }
            r => {
                let mut out = Rgba::new(h, w);
                for y in 0..w {
                    for x in 0..h {
                        // ROTATE_270 (clockwise) for one turn, ROTATE_90 for three
                        let (sx, sy) = if r == 1 { (y, h - 1 - x) } else { (w - 1 - y, x) };
                        let s = (sy * w + sx) * 4;
                        out.px[(y * h + x) * 4..(y * h + x) * 4 + 4].copy_from_slice(&self.px[s..s + 4]);
                    }
                }
                out
            }
        }
    }

    /// `ImageOps.mirror`.
    pub fn mirror(&self) -> Rgba {
        let mut out = self.clone();
        for y in 0..self.h {
            for x in 0..self.w {
                let s = (y * self.w + (self.w - 1 - x)) * 4;
                out.px[(y * self.w + x) * 4..(y * self.w + x) * 4 + 4].copy_from_slice(&self.px[s..s + 4]);
            }
        }
        out
    }

    /// `canvas.paste(other, (x, y))` (no mask: the pixels are copied).
    pub fn paste(&mut self, other: &Rgba, x: i64, y: i64) {
        for sy in 0..other.h {
            let dy = y + sy as i64;
            if dy < 0 || dy >= self.h as i64 {
                continue;
            }
            for sx in 0..other.w {
                let dx = x + sx as i64;
                if dx < 0 || dx >= self.w as i64 {
                    continue;
                }
                let d = (dy as usize * self.w + dx as usize) * 4;
                let s = (sy * other.w + sx) * 4;
                self.px[d..d + 4].copy_from_slice(&other.px[s..s + 4]);
            }
        }
    }

    /// `canvas.putalpha(canvas.getchannel("A").point(lambda v: round(v * op)))`.
    pub fn scale_alpha(&mut self, op: f64) {
        let lut: Vec<u8> = (0..256).map(|v| ((v as f64 * op).round_ties_even() as i64).clamp(0, 255) as u8).collect();
        for p in self.px.chunks_exact_mut(4) {
            p[3] = lut[p[3] as usize];
        }
    }

    /// `cut = Image.new("L", size, 0); cut.paste(alpha, mask=mask); putalpha(cut)`
    /// with a 0/255 mask.
    pub fn cut_alpha(&mut self, mask: &Mask) {
        for (p, &m) in self.px.chunks_exact_mut(4).zip(mask.px.iter()) {
            let t = p[3] as u32 * m as u32 + 128;
            p[3] = (((t >> 8) + t) >> 8) as u8;
        }
    }

    /// `image.transform((w, h), Image.AFFINE, a, resample=Image.BICUBIC,
    /// fillcolor=(0, 0, 0, 0))`.
    pub fn transform_affine_bicubic(&self, w: usize, h: usize, a: [f64; 6]) -> Rgba {
        let src = self.premultiply();
        let mut out = Rgba::new(w, h);
        let (xsize, ysize) = (src.w as i64, src.h as i64);
        let xclip = |x: i64| x.clamp(0, xsize - 1) as usize;
        let at = |x: usize, y: usize, b: usize| src.px[(y * src.w + x) * 4 + b] as f64;
        fn cubic(v1: f64, v2: f64, v3: f64, v4: f64, d: f64) -> f64 {
            let p1 = v2;
            let p2 = -v1 + v3;
            let p3 = 2.0 * (v1 - v2) + v3 - v4;
            let p4 = -v1 + v2 - v3 + v4;
            p1 + d * (p2 + d * (p3 + d * p4))
        }
        fn floor(v: f64) -> i64 {
            if v < 0.0 {
                v.floor() as i64
            } else {
                v as i64
            }
        }
        for y in 0..h {
            for x in 0..w {
                let (xi, yi) = (x as f64 + 0.5, y as f64 + 0.5);
                let mut xin = a[0] * xi + a[1] * yi + a[2];
                let mut yin = a[3] * xi + a[4] * yi + a[5];
                if xin < 0.0 || xin >= xsize as f64 || yin < 0.0 || yin >= ysize as f64 {
                    continue;
                }
                xin -= 0.5;
                yin -= 0.5;
                let (mut xf, mut yf) = (floor(xin), floor(yin));
                let dx = xin - xf as f64;
                let dy = yin - yf as f64;
                xf -= 1;
                yf -= 1;
                let xs = [xclip(xf), xclip(xf + 1), xclip(xf + 2), xclip(xf + 3)];
                for b in 0..4 {
                    let row = |yy: usize| cubic(at(xs[0], yy, b), at(xs[1], yy, b), at(xs[2], yy, b), at(xs[3], yy, b), dx);
                    let v1 = row(yf.clamp(0, ysize - 1) as usize);
                    let v2 = if yf + 1 >= 0 && yf + 1 < ysize { row((yf + 1) as usize) } else { v1 };
                    let v3 = if yf + 2 >= 0 && yf + 2 < ysize { row((yf + 2) as usize) } else { v2 };
                    let v4 = if yf + 3 >= 0 && yf + 3 < ysize { row((yf + 3) as usize) } else { v3 };
                    let v = cubic(v1, v2, v3, v4, dy);
                    out.px[(y * w + x) * 4 + b] = if v <= 0.0 {
                        0
                    } else if v >= 255.0 {
                        255
                    } else {
                        v as u8
                    };
                }
            }
        }
        out.unpremultiply()
    }

    /// PNG bytes (`image.save(buf, "PNG", optimize=True)`: same pixels).
    pub fn png(&self) -> Vec<u8> {
        crate::png_out::encode_rgba(self.w, self.h, &self.px)
    }
}

// --- Draw.c -------------------------------------------------------------------------------------
struct Quarter {
    cx: i32,
    cy: i32,
    ex: i32,
    ey: i32,
    a2: i64,
    b2: i64,
    a2b2: i64,
    finished: bool,
}

impl Quarter {
    fn new(a: i32, b: i32) -> Quarter {
        if a < 0 || b < 0 {
            return Quarter { cx: 0, cy: 0, ex: 0, ey: 0, a2: 0, b2: 0, a2b2: 0, finished: true };
        }
        let (a2, b2) = (a as i64 * a as i64, b as i64 * b as i64);
        Quarter { cx: a, cy: b % 2, ex: a % 2, ey: b, a2, b2, a2b2: a2 * b2, finished: false }
    }
    fn delta(&self, x: i64, y: i64) -> i64 {
        (self.a2 * y * y + self.b2 * x * x - self.a2b2).abs()
    }
    fn next(&mut self) -> Option<(i32, i32)> {
        if self.finished {
            return None;
        }
        let ret = (self.cx, self.cy);
        if self.cx == self.ex && self.cy == self.ey {
            self.finished = true;
        } else {
            let mut nx = self.cx;
            let mut ny = self.cy + 2;
            let mut nd = self.delta(nx as i64, ny as i64);
            if nx > 1 {
                let d = self.delta(self.cx as i64 - 2, self.cy as i64 + 2);
                if nd > d {
                    nx = self.cx - 2;
                    ny = self.cy + 2;
                    nd = d;
                }
                let d = self.delta(self.cx as i64 - 2, self.cy as i64);
                if nd > d {
                    nx = self.cx - 2;
                    ny = self.cy;
                }
            }
            self.cx = nx;
            self.cy = ny;
        }
        Some(ret)
    }
}

struct Ellipse {
    o: Quarter,
    i: Quarter,
    py: i32,
    pl: i32,
    pr: i32,
    buf: Vec<(i32, i32, i32)>,
    finished: bool,
    leftmost: i32,
}

impl Ellipse {
    fn new(a: i32, b: i32, w: i32) -> Ellipse {
        let mut o = Quarter::new(a, b);
        let leftmost = a % 2;
        let first = if w < 1 { None } else { o.next() };
        match first {
            None => Ellipse { o, i: Quarter::new(-1, -1), py: 0, pl: 0, pr: 0, buf: vec![], finished: true, leftmost },
            Some((pr, py)) => Ellipse { o, i: Quarter::new(a - 2 * (w - 1), b - 2 * (w - 1)), py, pl: leftmost, pr, buf: vec![], finished: false, leftmost },
        }
    }
    fn next(&mut self) -> Option<(i32, i32, i32)> {
        if self.buf.is_empty() {
            if self.finished {
                return None;
            }
            let y = self.py;
            let mut l = self.pl;
            let r = self.pr;
            let got = loop {
                match self.o.next() {
                    Some((_, cy)) if cy <= y => continue,
                    other => break other,
                }
            };
            match got {
                None => self.finished = true,
                Some((cx, cy)) => {
                    self.pr = cx;
                    self.py = cy;
                }
            }
            let inner = loop {
                match self.i.next() {
                    Some((cx, cy)) if cy <= y => l = cx,
                    other => break other,
                }
            };
            self.pl = match inner {
                None => self.leftmost,
                Some((cx, _)) => cx,
            };
            if (l > 0 || l < r) && y > 0 {
                self.buf.push((if l == 0 { 2 } else { l }, y, r));
            }
            if y > 0 {
                self.buf.push((-r, y, -l));
            }
            if l > 0 || l < r {
                self.buf.push((if l == 0 { 2 } else { l }, -y, r));
            }
            self.buf.push((-r, -y, -l));
        }
        self.buf.pop()
    }
}

#[derive(Clone)]
enum Clip {
    And(Box<Clip>, Box<Clip>),
    Or(Box<Clip>, Box<Clip>),
    Half(f64, f64, f64),
}

fn do_clip(root: &Clip, x0: i32, y: i32, x1: i32) -> Vec<(i32, i8)> {
    match root {
        Clip::Half(a, b, c) => {
            let (mut x0, mut x1) = (x0, x1);
            let eps = 1e-9;
            if a.abs() < eps {
                if b * y as f64 + c < -eps {
                    x0 = 1;
                    x1 = 0;
                }
            } else {
                let ix = -(b * y as f64 + c) / a;
                if a * x0 as f64 + b * y as f64 + c < eps {
                    x0 = (x0 as f64).max(ix).round() as i32;
                }
                if a * x1 as f64 + b * y as f64 + c < eps {
                    x1 = (x1 as f64).min(ix).round() as i32;
                }
            }
            if x0 <= x1 {
                vec![(x0, 1), (x1, -1)]
            } else {
                vec![]
            }
        }
        Clip::And(l, r) | Clip::Or(l, r) => {
            let is_or = matches!(root, Clip::Or(..));
            let l1 = do_clip(l, x0, y, x1);
            let l2 = do_clip(r, x0, y, x1);
            let (mut i, mut j) = (0, 0);
            let (mut k1, mut k2) = (0i32, 0i32);
            let mut out: Vec<(i32, i8)> = vec![];
            while i < l1.len() || j < l2.len() {
                let t;
                if j >= l2.len() || (i < l1.len() && (l1[i].0 < l2[j].0 || (l1[i].0 == l2[j].0 && l1[i].1 > l2[j].1))) {
                    t = l1[i];
                    k1 += t.1 as i32;
                    i += 1;
                } else {
                    t = l2[j];
                    k2 += t.1 as i32;
                    j += 1;
                }
                let tail = out.last().map(|e| e.1);
                let keep = if is_or {
                    (t.1 == 1 && (tail.is_none() || tail == Some(-1))) || (t.1 == -1 && k1 == 0 && k2 == 0)
                } else {
                    (t.1 == 1 && (tail.is_none() || tail == Some(-1)) && k1 > 0 && k2 > 0) || (t.1 == -1 && tail == Some(1) && (k1 == 0 || k2 == 0))
                };
                if keep {
                    out.push(t);
                }
            }
            out
        }
    }
}

fn normalize_angles(al: f32, ar: f32) -> (f32, f32) {
    if ar - al >= 360.0 {
        (0.0, 360.0)
    } else {
        let alf = al as f64;
        let al2 = ((if alf < 0.0 { 360.0 - ((-al) as f64 % 360.0) } else { alf }) % 360.0) as f32;
        let ar2 = (al2 as f64 + (if ar < al2 { 360.0 - (al2 - ar) as f64 % 360.0 } else { (ar - al2) as f64 }) % 360.0) as f32;
        (al2, ar2)
    }
}

impl Mask {
    /// `Image.new("L", (w, h), 0)`.
    pub fn new(w: usize, h: usize) -> Mask {
        Mask { w, h, px: vec![0; w * h] }
    }

    fn hline(&mut self, x0: i32, y0: i32, x1: i32) {
        if y0 < 0 || y0 >= self.h as i32 {
            return;
        }
        let mut x0 = x0;
        let mut x1 = x1;
        if x0 < 0 {
            x0 = 0;
        } else if x0 >= self.w as i32 {
            return;
        }
        if x1 < 0 {
            return;
        } else if x1 >= self.w as i32 {
            x1 = self.w as i32 - 1;
        }
        if x0 <= x1 {
            let row = y0 as usize * self.w;
            self.px[row + x0 as usize..=row + x1 as usize].fill(255);
        }
    }

    /// `ImagingDrawEllipse(.., fill=1)` (ellipseNew).
    fn ellipse_i(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        let (a, b) = (x1 - x0, y1 - y0);
        if a < 0 || b < 0 {
            return;
        }
        let mut st = Ellipse::new(a, b, a + b);
        while let Some((lx, y, rx)) = st.next() {
            self.hline(x0 + (lx + a) / 2, y0 + (y + b) / 2, x0 + (rx + a) / 2);
        }
    }

    /// `ImagingDrawPieslice(.., fill=1)`.
    fn pieslice_i(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, start: f32, end: f32) {
        let (start, end) = normalize_angles(start, end);
        if start + 360.0 == end {
            self.ellipse_i(x0, y0, x1, y1);
            return;
        }
        if start == end {
            return;
        }
        let (a, b) = (x1 - x0, y1 - y0);
        if a < 0 || b < 0 {
            return;
        }
        let w = x1 + y1 - x0 - y0;
        // pie_init
        let mut st = Ellipse::new(a, b, w);
        let (al, ar) = (start as f64, end as f64);
        let pi = std::f64::consts::PI;
        let (xl, xr) = (a as f64 * (al * pi / 180.0).cos(), a as f64 * (ar * pi / 180.0).cos());
        let (yl, yr) = (b as f64 * (al * pi / 180.0).sin(), b as f64 * (ar * pi / 180.0).sin());
        let lc = Box::new(Clip::Half(-yl, xl, 0.0));
        let rc = Box::new(Clip::Half(yr, -xr, 0.0));
        let mut root = if end - start < 180.0 { Clip::And(lc, rc) } else { Clip::Or(lc, rc) };
        if end - start < 90.0 {
            root = Clip::And(Box::new(root), Box::new(Clip::Half((xl + xr) / 2.0, (yl + yr) / 2.0, 0.0)));
        }
        while let Some((lx, y, rx)) = st.next() {
            let ev = do_clip(&root, lx, y, rx);
            for pair in ev.chunks(2) {
                if pair.len() == 2 {
                    self.hline(x0 + (pair[0].0 + a) / 2, y0 + (y + b) / 2, x0 + (pair[1].0 + a) / 2);
                }
            }
        }
    }

    /// `ImagingDrawRectangle(.., fill=1)`.
    fn rectangle_i(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        let (mut y0, mut y1) = if y0 > y1 { (y1, y0) } else { (y0, y1) };
        if y0 < 0 {
            y0 = 0;
        } else if y0 >= self.h as i32 {
            return;
        }
        if y1 < 0 {
            return;
        } else if y1 > self.h as i32 {
            y1 = self.h as i32;
        }
        for y in y0..=y1 {
            self.hline(x0, y, x1);
        }
    }

    /// `ImageDraw.Draw(mask).ellipse((x0, y0, x1, y1), fill=255)`.
    pub fn ellipse(&mut self, x0: f64, y0: f64, x1: f64, y1: f64) {
        self.ellipse_i(x0 as i32, y0 as i32, x1 as i32, y1 as i32);
    }

    /// `ImageDraw.Draw(mask).rounded_rectangle((x0, y0, x1, y1), radius=radius, fill=255)`
    /// (all four corners).
    pub fn rounded_rectangle(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, radius: f64) -> Result<(), String> {
        if x1 < x0 {
            return Err("x1 must be greater than or equal to x0".into());
        }
        if y1 < y0 {
            return Err("y1 must be greater than or equal to y0".into());
        }
        let mut d = (x1 - x0).min(y1 - y0).min(radius * 2.0);
        let (x0, y0, x1, y1) = (x0.round_ties_even(), y0.round_ties_even(), x1.round_ties_even(), y1.round_ties_even());
        let full_x = d >= x1 - x0 - 1.0;
        if full_x {
            d = x1 - x0;
        }
        let full_y = d >= y1 - y0 - 1.0;
        if full_y {
            d = y1 - y0;
        }
        if full_x && full_y {
            self.ellipse(x0, y0, x1, y1);
            return Ok(());
        }
        if d == 0.0 {
            self.rectangle_i(x0 as i32, y0 as i32, x1 as i32, y1 as i32);
            return Ok(());
        }
        let r = (d / 2.0).floor();
        let parts: Vec<((f64, f64, f64, f64), f32, f32)> = if full_x {
            vec![((x0, y0, x0 + d, y0 + d), 180.0, 360.0), ((x0, y1 - d, x0 + d, y1), 0.0, 180.0)]
        } else if full_y {
            vec![((x0, y0, x0 + d, y0 + d), 90.0, 270.0), ((x1 - d, y0, x1, y0 + d), 270.0, 90.0)]
        } else {
            vec![
                ((x0, y0, x0 + d, y0 + d), 180.0, 270.0),
                ((x1 - d, y0, x1, y0 + d), 270.0, 360.0),
                ((x1 - d, y1 - d, x1, y1), 0.0, 90.0),
                ((x0, y1 - d, x0 + d, y1), 90.0, 180.0),
            ]
        };
        for ((a, b, c, e), s, t) in parts {
            self.pieslice_i(a as i32, b as i32, c as i32, e as i32, s, t);
        }
        let rect = |m: &mut Mask, a: f64, b: f64, c: f64, e: f64| -> Result<(), String> {
            if c < a {
                return Err("x1 must be greater than or equal to x0".into());
            }
            if e < b {
                return Err("y1 must be greater than or equal to y0".into());
            }
            m.rectangle_i(a as i32, b as i32, c as i32, e as i32);
            Ok(())
        };
        if full_x {
            rect(self, x0, y0 + r + 1.0, x1, y1 - r - 1.0)?;
        } else if x1 - r - 1.0 >= x0 + r + 1.0 {
            rect(self, x0 + r + 1.0, y0, x1 - r - 1.0, y1)?;
        }
        if !full_x && !full_y {
            rect(self, x0, y0 + r + 1.0, x0 + r, y1 - r - 1.0)?;
            rect(self, x1 - r, y0 + r + 1.0, x1, y1 - r - 1.0)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angles() {
        assert_eq!(normalize_angles(270.0, 90.0), (270.0, 450.0));
        assert_eq!(normalize_angles(0.0, 360.0), (0.0, 360.0));
        assert_eq!(normalize_angles(180.0, 270.0), (180.0, 270.0));
    }

    #[test]
    fn resize_same_size_is_a_copy() {
        let mut im = Rgba::new(3, 2);
        im.px[3] = 7;
        im.px[0] = 200;
        assert_eq!(im.resize(3, 2, None).unwrap(), im);
    }
}
