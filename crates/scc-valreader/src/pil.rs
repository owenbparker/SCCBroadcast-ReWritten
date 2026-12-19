//! The few Pillow (PIL) image operations the Python reader uses, giving the
//! same bytes as Pillow 13 so every reading (and every picture handed to the
//! text recognition) is the same as the Python app's.
//!
//! - [`Image::resize`]: Pillow's two-pass convolution resampling
//!   (`libImaging/Resample.c`): the same coefficients, normalised to the same
//!   22-bit fixed point, the same pass order and the same rounding; RGBA is
//!   premultiplied first and unpremultiplied after, as `Image.resize` does.
//! - [`Image::convert`]: `L = (R*19595 + G*38470 + B*7471 + 0x8000) >> 16`,
//!   RGBA -> RGB drops alpha, L -> RGB repeats.
//! - [`Image::crop`]: off-picture pixels are 0, like `Image.crop`.
//! - `paste`, `point`, `getbbox`, `ImageOps.invert` / `expand` / `mirror`.
//!
//! Pictures are packed bytes, `channels()` a pixel, rows `width *
//! channels()` long.

use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    L,
    LA,
    RGB,
    RGBA,
}

impl Mode {
    pub fn channels(self) -> usize {
        match self {
            Mode::L => 1,
            Mode::LA => 2,
            Mode::RGB => 3,
            Mode::RGBA => 4,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Mode::L => "L",
            Mode::LA => "LA",
            Mode::RGB => "RGB",
            Mode::RGBA => "RGBA",
        }
    }
}

/// Pillow's resampling filters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Box,
    Bilinear,
    Bicubic,
    Lanczos,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Image {
    pub mode: Mode,
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({} {}x{})", self.mode.name(), self.width, self.height)
    }
}

#[inline]
fn l24(r: u8, g: u8, b: u8) -> u8 {
    ((r as u32 * 19595 + g as u32 * 38470 + b as u32 * 7471 + 0x8000) >> 16) as u8
}

impl Image {
    /// `Image.new(mode, (w, h), fill)` (fill repeated in every channel; RGBA alpha 255 unless fill is 0).
    pub fn new(mode: Mode, width: usize, height: usize, fill: u8) -> Image {
        let mut data = vec![fill; width * height * mode.channels()];
        if mode == Mode::RGBA && fill != 0 {
            for p in data.chunks_exact_mut(4) {
                p[3] = 255;
            }
        }
        Image { mode, width, height, data }
    }

    /// `Image.new("RGB", size, colour)`.
    pub fn new_rgb(width: usize, height: usize, colour: [u8; 3]) -> Image {
        let mut data = Vec::with_capacity(width * height * 3);
        for _ in 0..width * height {
            data.extend_from_slice(&colour);
        }
        Image { mode: Mode::RGB, width, height, data }
    }

    pub fn from_raw(mode: Mode, width: usize, height: usize, data: Vec<u8>) -> Image {
        assert_eq!(data.len(), width * height * mode.channels(), "picture size");
        Image { mode, width, height, data }
    }

    pub fn channels(&self) -> usize {
        self.mode.channels()
    }

    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    pub fn len(&self) -> usize {
        self.width * self.height
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    #[inline]
    pub fn px(&self, x: usize, y: usize) -> &[u8] {
        let c = self.channels();
        let i = (y * self.width + x) * c;
        &self.data[i..i + c]
    }

    /// The pixels as RGB triples (any mode): `np.asarray(img.convert("RGB"))`.
    pub fn rgb_pixels(&self) -> std::borrow::Cow<'_, [u8]> {
        if self.mode == Mode::RGB {
            std::borrow::Cow::Borrowed(&self.data)
        } else {
            std::borrow::Cow::Owned(self.convert(Mode::RGB).data)
        }
    }

    /// The grey values (any mode): `np.asarray(img.convert("L"))`.
    pub fn l_pixels(&self) -> std::borrow::Cow<'_, [u8]> {
        if self.mode == Mode::L {
            std::borrow::Cow::Borrowed(&self.data)
        } else {
            std::borrow::Cow::Owned(self.convert(Mode::L).data)
        }
    }

    /// `img.convert(mode)` as Pillow does it.
    pub fn convert(&self, mode: Mode) -> Image {
        if mode == self.mode {
            return self.clone();
        }
        let n = self.len();
        let src = &self.data;
        let mut out = Vec::with_capacity(n * mode.channels());
        match (self.mode, mode) {
            (Mode::RGB, Mode::L) => {
                for p in src.chunks_exact(3) {
                    out.push(l24(p[0], p[1], p[2]));
                }
            }
            (Mode::RGBA, Mode::L) => {
                for p in src.chunks_exact(4) {
                    out.push(l24(p[0], p[1], p[2]));
                }
            }
            (Mode::LA, Mode::L) => {
                for p in src.chunks_exact(2) {
                    out.push(p[0]);
                }
            }
            (Mode::RGBA, Mode::RGB) => {
                for p in src.chunks_exact(4) {
                    out.extend_from_slice(&p[..3]);
                }
            }
            (Mode::L, Mode::RGB) => {
                for &v in src.iter() {
                    out.extend_from_slice(&[v, v, v]);
                }
            }
            (Mode::LA, Mode::RGB) => {
                for p in src.chunks_exact(2) {
                    out.extend_from_slice(&[p[0], p[0], p[0]]);
                }
            }
            (Mode::RGB, Mode::RGBA) => {
                for p in src.chunks_exact(3) {
                    out.extend_from_slice(&[p[0], p[1], p[2], 255]);
                }
            }
            (Mode::L, Mode::RGBA) => {
                for &v in src.iter() {
                    out.extend_from_slice(&[v, v, v, 255]);
                }
            }
            (Mode::LA, Mode::RGBA) => {
                for p in src.chunks_exact(2) {
                    out.extend_from_slice(&[p[0], p[0], p[0], p[1]]);
                }
            }
            (Mode::RGBA, Mode::LA) => {
                for p in src.chunks_exact(4) {
                    out.extend_from_slice(&[l24(p[0], p[1], p[2]), p[3]]);
                }
            }
            (Mode::RGB, Mode::LA) => {
                for p in src.chunks_exact(3) {
                    out.extend_from_slice(&[l24(p[0], p[1], p[2]), 255]);
                }
            }
            (Mode::L, Mode::LA) => {
                for &v in src.iter() {
                    out.extend_from_slice(&[v, 255]);
                }
            }
            _ => unreachable!(),
        }
        Image { mode, width: self.width, height: self.height, data: out }
    }

    /// `img.crop((x0, y0, x1, y1))`: pixels off the picture are 0.
    pub fn crop(&self, x0: i64, y0: i64, x1: i64, y1: i64) -> Image {
        let w = (x1 - x0).max(0) as usize;
        let h = (y1 - y0).max(0) as usize;
        let c = self.channels();
        let mut out = vec![0u8; w * h * c];
        let sx0 = x0.max(0);
        let sx1 = x1.min(self.width as i64);
        if sx0 < sx1 {
            let len = (sx1 - sx0) as usize * c;
            for row in 0..h {
                let y = y0 + row as i64;
                if y < 0 || y >= self.height as i64 {
                    continue;
                }
                let s = (y as usize * self.width + sx0 as usize) * c;
                let d = (row * w + (sx0 - x0) as usize) * c;
                out[d..d + len].copy_from_slice(&self.data[s..s + len]);
            }
        }
        Image { mode: self.mode, width: w, height: h, data: out }
    }

    /// `img.transpose(Image.FLIP_LEFT_RIGHT)` / `ImageOps.mirror(img)`.
    pub fn flip_lr(&self) -> Image {
        let c = self.channels();
        let mut out = vec![0u8; self.data.len()];
        for y in 0..self.height {
            for x in 0..self.width {
                let s = (y * self.width + x) * c;
                let d = (y * self.width + (self.width - 1 - x)) * c;
                out[d..d + c].copy_from_slice(&self.data[s..s + c]);
            }
        }
        Image { mode: self.mode, width: self.width, height: self.height, data: out }
    }

    /// `img.point(lut)` for a grey picture.
    pub fn point(&self, lut: &[u8; 256]) -> Image {
        assert_eq!(self.mode, Mode::L);
        Image { mode: Mode::L, width: self.width, height: self.height, data: self.data.iter().map(|&v| lut[v as usize]).collect() }
    }

    /// `ImageOps.invert(img)` (grey).
    pub fn invert(&self) -> Image {
        let mut lut = [0u8; 256];
        for (i, v) in lut.iter_mut().enumerate() {
            *v = 255 - i as u8;
        }
        self.point(&lut)
    }

    /// `img.getbbox()`: the box round the pixels that aren't 0, or None.
    pub fn getbbox(&self) -> Option<(i64, i64, i64, i64)> {
        let c = self.channels();
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
        for y in 0..self.height {
            for x in 0..self.width {
                let i = (y * self.width + x) * c;
                if self.data[i..i + c].iter().any(|&v| v != 0) {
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
            Some((x0 as i64, y0 as i64, x1 as i64, y1 as i64))
        }
    }

    /// `img.paste(other, (x, y))` (same mode), clipped to this picture.
    pub fn paste(&mut self, other: &Image, x: i64, y: i64) {
        assert_eq!(self.mode, other.mode, "paste mode");
        let c = self.channels();
        let dx0 = x.max(0);
        let dx1 = (x + other.width as i64).min(self.width as i64);
        if dx0 >= dx1 {
            return;
        }
        let len = (dx1 - dx0) as usize * c;
        for row in 0..other.height {
            let dy = y + row as i64;
            if dy < 0 || dy >= self.height as i64 {
                continue;
            }
            let s = (row * other.width + (dx0 - x) as usize) * c;
            let d = (dy as usize * self.width + dx0 as usize) * c;
            self.data[d..d + len].copy_from_slice(&other.data[s..s + len]);
        }
    }

    /// `ImageOps.expand(img, border, fill)` (grey).
    pub fn expand(&self, border: usize, fill: u8) -> Image {
        let mut out = Image::new(self.mode, self.width + 2 * border, self.height + 2 * border, fill);
        out.paste(self, border as i64, border as i64);
        out
    }

    /// `img.resize((w, h), filter)`.
    pub fn resize(&self, width: usize, height: usize, filter: Filter) -> Image {
        if (width, height) == (self.width, self.height) {
            return self.clone();
        }
        match self.mode {
            Mode::RGBA => {
                // premultiplied ("RGBa"), resized, then back (Image.resize)
                let mut pre = self.data.clone();
                for p in pre.chunks_exact_mut(4) {
                    let a = p[3] as u32;
                    for v in &mut p[..3] {
                        let tmp = *v as u32 * a + 128;
                        *v = (((tmp >> 8) + tmp) >> 8) as u8;
                    }
                }
                let mut out = resample(&pre, self.width, self.height, 4, width, height, filter);
                for p in out.chunks_exact_mut(4) {
                    let a = p[3] as u32;
                    if a != 255 && a != 0 {
                        for v in &mut p[..3] {
                            *v = ((255 * *v as u32) / a).min(255) as u8;
                        }
                    }
                }
                Image { mode: Mode::RGBA, width, height, data: out }
            }
            Mode::LA => {
                let mut pre = self.data.clone();
                for p in pre.chunks_exact_mut(2) {
                    let a = p[1] as u32;
                    let tmp = p[0] as u32 * a + 128;
                    p[0] = (((tmp >> 8) + tmp) >> 8) as u8;
                }
                let mut out = resample(&pre, self.width, self.height, 2, width, height, filter);
                for p in out.chunks_exact_mut(2) {
                    let a = p[1] as u32;
                    if a != 255 && a != 0 {
                        p[0] = ((255 * p[0] as u32) / a).min(255) as u8;
                    }
                }
                Image { mode: Mode::LA, width, height, data: out }
            }
            m => Image { mode: m, width, height, data: resample(&self.data, self.width, self.height, m.channels(), width, height, filter) },
        }
    }

    /// A picture file as Pillow opens it: grey stays "L", grey + alpha "LA",
    /// colour "RGB" / "RGBA" (a palette is expanded, its transparency as alpha).
    pub fn open(path: &Path) -> anyhow::Result<Image> {
        let img = image::ImageReader::open(path)?.with_guessed_format()?.decode()?;
        Ok(Image::from_dynamic(img))
    }

    pub fn from_dynamic(img: image::DynamicImage) -> Image {
        use image::DynamicImage as D;
        let (w, h) = (img.width() as usize, img.height() as usize);
        match img {
            D::ImageLuma8(b) => Image::from_raw(Mode::L, w, h, b.into_raw()),
            D::ImageLumaA8(b) => Image::from_raw(Mode::LA, w, h, b.into_raw()),
            D::ImageRgb8(b) => Image::from_raw(Mode::RGB, w, h, b.into_raw()),
            D::ImageRgba8(b) => Image::from_raw(Mode::RGBA, w, h, b.into_raw()),
            other if other.color().has_alpha() => Image::from_raw(Mode::RGBA, w, h, other.to_rgba8().into_raw()),
            other => Image::from_raw(Mode::RGB, w, h, other.to_rgb8().into_raw()),
        }
    }

    /// Save as PNG (RGB, RGBA, L or LA).
    pub fn save_png(&self, path: &Path) -> anyhow::Result<()> {
        let ct = match self.mode {
            Mode::L => image::ExtendedColorType::L8,
            Mode::LA => image::ExtendedColorType::La8,
            Mode::RGB => image::ExtendedColorType::Rgb8,
            Mode::RGBA => image::ExtendedColorType::Rgba8,
        };
        image::save_buffer_with_format(path, &self.data, self.width as u32, self.height as u32, ct, image::ImageFormat::Png)?;
        Ok(())
    }

    /// Save as JPEG at this quality (RGB / L).
    pub fn save_jpeg(&self, path: &Path, quality: u8) -> anyhow::Result<()> {
        let rgb = if matches!(self.mode, Mode::RGB | Mode::L) { std::borrow::Cow::Borrowed(self) } else { std::borrow::Cow::Owned(self.convert(Mode::RGB)) };
        let file = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(file, quality);
        let ct = if rgb.mode == Mode::L { image::ExtendedColorType::L8 } else { image::ExtendedColorType::Rgb8 };
        enc.encode(&rgb.data, rgb.width as u32, rgb.height as u32, ct)?;
        Ok(())
    }
}

// --- resampling (Pillow's Resample.c, 8 bits a channel) -----------------------

const PRECISION_BITS: u32 = 32 - 8 - 2;

fn support(filter: Filter) -> f64 {
    match filter {
        Filter::Box => 0.5,
        Filter::Bilinear => 1.0,
        Filter::Bicubic => 2.0,
        Filter::Lanczos => 3.0,
    }
}

#[inline]
fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        return 1.0;
    }
    let x = x * std::f64::consts::PI;
    x.sin() / x
}

#[inline]
fn weight(filter: Filter, x: f64) -> f64 {
    match filter {
        Filter::Box => {
            if x > -0.5 && x <= 0.5 {
                1.0
            } else {
                0.0
            }
        }
        Filter::Bilinear => {
            let x = x.abs();
            if x < 1.0 {
                1.0 - x
            } else {
                0.0
            }
        }
        Filter::Bicubic => {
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

/// (ksize, bounds [(min, count)], fixed-point coefficients (out * ksize)).
fn coeffs(in_size: usize, out_size: usize, filter: Filter) -> (usize, Vec<(usize, usize)>, Vec<i32>) {
    let scale = in_size as f64 / out_size as f64;
    let filterscale = if scale < 1.0 { 1.0 } else { scale };
    let support = support(filter) * filterscale;
    let ksize = support.ceil() as usize * 2 + 1;
    let inv = 1.0 / filterscale;
    let mut bounds = Vec::with_capacity(out_size);
    let mut kk = vec![0i32; out_size * ksize];
    let mut k = vec![0f64; ksize];
    for xx in 0..out_size {
        let center = 0.0 + (xx as f64 + 0.5) * scale;
        let mut ww = 0.0;
        let mut xmin = (center - support + 0.5) as i64;
        if xmin < 0 {
            xmin = 0;
        }
        let mut xmax = (center + support + 0.5) as i64;
        if xmax > in_size as i64 {
            xmax = in_size as i64;
        }
        xmax -= xmin;
        let count = xmax.max(0) as usize;
        for (x, kv) in k.iter_mut().enumerate().take(count) {
            let w = weight(filter, ((x as i64 + xmin) as f64 - center + 0.5) * inv);
            *kv = w;
            ww += w;
        }
        if ww != 0.0 {
            for kv in k.iter_mut().take(count) {
                *kv /= ww;
            }
        }
        for (x, kv) in k.iter().enumerate() {
            let v = if x < count { *kv } else { 0.0 };
            kk[xx * ksize + x] = if v < 0.0 {
                (-0.5 + v * (1u32 << PRECISION_BITS) as f64) as i32
            } else {
                (0.5 + v * (1u32 << PRECISION_BITS) as f64) as i32
            };
        }
        bounds.push((xmin as usize, count));
    }
    (ksize, bounds, kk)
}

#[inline]
fn clip8(v: i32) -> u8 {
    (v >> PRECISION_BITS).clamp(0, 255) as u8
}

#[allow(clippy::too_many_arguments)]
fn horizontal(src: &[u8], in_w: usize, bands: usize, rows: std::ops::Range<usize>, out_w: usize, ksize: usize, bounds: &[(usize, usize)], kk: &[i32]) -> Vec<u8> {
    let h = rows.len();
    let mut out = vec![0u8; out_w * h * bands];
    let mut ss = [0i32; 4];
    for (oy, y) in rows.enumerate() {
        let line = &src[y * in_w * bands..(y + 1) * in_w * bands];
        let dst = &mut out[oy * out_w * bands..(oy + 1) * out_w * bands];
        for xx in 0..out_w {
            let (xmin, xmax) = bounds[xx];
            let k = &kk[xx * ksize..xx * ksize + ksize];
            ss[..bands].fill(1 << (PRECISION_BITS - 1));
            for x in 0..xmax {
                let p = (x + xmin) * bands;
                let kv = k[x];
                for b in 0..bands {
                    ss[b] += line[p + b] as i32 * kv;
                }
            }
            for b in 0..bands {
                dst[xx * bands + b] = clip8(ss[b]);
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn vertical(src: &[u8], w: usize, bands: usize, out_h: usize, ksize: usize, bounds: &[(usize, usize)], kk: &[i32]) -> Vec<u8> {
    let row = w * bands;
    let mut out = vec![0u8; row * out_h];
    let mut acc = vec![0i32; row];
    for yy in 0..out_h {
        let (ymin, ymax) = bounds[yy];
        let k = &kk[yy * ksize..yy * ksize + ksize];
        acc.fill(1 << (PRECISION_BITS - 1));
        for y in 0..ymax {
            let line = &src[(y + ymin) * row..(y + ymin + 1) * row];
            let kv = k[y];
            for (a, &v) in acc.iter_mut().zip(line) {
                *a += v as i32 * kv;
            }
        }
        for (o, &a) in out[yy * row..(yy + 1) * row].iter_mut().zip(acc.iter()) {
            *o = clip8(a);
        }
    }
    out
}

/// Pillow's ImagingResampleInner for 8-bit pictures of `bands` channels.
pub fn resample(src: &[u8], in_w: usize, in_h: usize, bands: usize, out_w: usize, out_h: usize, filter: Filter) -> Vec<u8> {
    if out_w == 0 || out_h == 0 || in_w == 0 || in_h == 0 {
        return vec![0u8; out_w * out_h * bands];
    }
    let need_h = out_w != in_w;
    let need_v = out_h != in_h;
    let dy = in_h as i64 - out_h as i64;
    let dx = in_w as i64 - out_w as i64;
    let horizontal_first = !(dy > 0 && dy > dx * 2);
    let vert = if (need_h && horizontal_first) || need_v { Some(coeffs(in_h, out_h, filter)) } else { None };
    if horizontal_first {
        let mut cur: Option<(Vec<u8>, usize, usize)> = None;
        let mut vb = vert;
        if need_h {
            let (_, bounds_v, _) = vb.as_mut().unwrap();
            let first = bounds_v[0].0;
            let last = bounds_v[out_h - 1].0 + bounds_v[out_h - 1].1;
            for b in bounds_v.iter_mut() {
                b.0 -= first;
            }
            let (ks, bh, kh) = coeffs(in_w, out_w, filter);
            let tmp = horizontal(src, in_w, bands, first..last, out_w, ks, &bh, &kh);
            cur = Some((tmp, out_w, last - first));
        }
        if need_v {
            let (ks, bv, kv) = vb.as_ref().unwrap();
            let (data, w) = match &cur {
                Some((d, w, _)) => (d.as_slice(), *w),
                None => (src, in_w),
            };
            return vertical(data, w, bands, out_h, *ks, bv, kv);
        }
        match cur {
            Some((d, _, _)) => d,
            None => src.to_vec(),
        }
    } else {
        let (ks, bv, kv) = vert.as_ref().unwrap();
        let tmp = vertical(src, in_w, bands, out_h, *ks, bv, kv);
        if need_h {
            let (ks, bh, kh) = coeffs(in_w, out_w, filter);
            return horizontal(&tmp, in_w, bands, 0..out_h, out_w, ks, &bh, &kh);
        }
        tmp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_pads_with_black() {
        let img = Image::from_raw(Mode::L, 2, 2, vec![1, 2, 3, 4]);
        let c = img.crop(-1, 0, 2, 3);
        assert_eq!(c.size(), (3, 3));
        assert_eq!(c.data, vec![0, 1, 2, 0, 3, 4, 0, 0, 0]);
    }

    #[test]
    fn grey_like_pillow() {
        let img = Image::from_raw(Mode::RGB, 1, 1, vec![200, 100, 50]);
        // (200*19595 + 100*38470 + 50*7471 + 32768) >> 16
        assert_eq!(img.convert(Mode::L).data, vec![((200 * 19595 + 100 * 38470 + 50 * 7471 + 32768) >> 16) as u8]);
    }

    #[test]
    fn same_size_resize_is_a_copy() {
        let img = Image::from_raw(Mode::L, 2, 1, vec![9, 8]);
        assert_eq!(img.resize(2, 1, Filter::Lanczos), img);
    }

    #[test]
    fn constant_stays_constant() {
        let img = Image::new(Mode::L, 7, 5, 77);
        for f in [Filter::Box, Filter::Bilinear, Filter::Bicubic, Filter::Lanczos] {
            let r = img.resize(13, 3, f);
            assert!(r.data.iter().all(|&v| v == 77), "{f:?}");
        }
    }
}
