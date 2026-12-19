//! PNG pictures kept in their own mode (what Pillow does when the Python
//! importers open, crop and save a layer picture):
//!
//! * 8-bit grey, grey+alpha, RGB, RGBA kept as they are (with tRNS);
//! * 16-bit RGB / RGBA / grey+alpha taken by their high byte (Pillow's
//!   "RGB;16B" ... unpackers), 16-bit grey kept 16-bit (Pillow's "I;16");
//! * 2- and 4-bit grey scaled to 8 bits ("L;2", "L;4"), 1-bit grey kept
//!   1-bit (mode "1");
//! * palette pictures kept as palette ("P"), written with as few bits as
//!   their palette needs, as Pillow's PNG writer does.

use std::path::Path;

#[derive(Clone, Debug)]
pub struct Png {
    pub w: usize,
    pub h: usize,
    pub color: png::ColorType,
    /// samples per pixel
    pub spp: usize,
    /// bytes per sample (1, or 2 for 16-bit grey)
    pub bps: usize,
    pub data: Vec<u8>,
    pub palette: Option<Vec<u8>>,
    pub trns: Option<Vec<u8>>,
    /// bit depth to write (1, 2, 4, 8 or 16)
    pub out_bits: u8,
}

impl Png {
    pub fn decode(data: &[u8]) -> Result<Png, String> {
        let mut dec = png::Decoder::new(std::io::Cursor::new(data));
        dec.set_transformations(png::Transformations::IDENTITY);
        let probe = dec.read_info().map_err(|e| format!("cannot identify image file ({e})"))?;
        let info = probe.info();
        let (ct, depth) = (info.color_type, info.bit_depth);
        drop(probe);
        let indexed = ct == png::ColorType::Indexed;
        let grey16 = ct == png::ColorType::Grayscale && depth == png::BitDepth::Sixteen;
        let raw = indexed || grey16 || depth == png::BitDepth::Eight;
        let mut dec = png::Decoder::new(std::io::Cursor::new(data));
        dec.set_transformations(if raw { png::Transformations::IDENTITY } else { png::Transformations::EXPAND | png::Transformations::STRIP_16 });
        let mut r = dec.read_info().map_err(|e| e.to_string())?;
        let mut buf = vec![0; r.output_buffer_size().ok_or("picture too large")?];
        let fr = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
        let (oct, _) = r.output_color_type();
        let info = r.info();
        let (w, h) = (fr.width as usize, fr.height as usize);
        let line = fr.line_size;
        let spp = oct.samples();
        let bps = if grey16 { 2 } else { 1 };
        let mut out = Vec::with_capacity(w * h * spp * bps);
        if indexed {
            // unpack 1/2/4-bit indices to one byte each
            let bits = depth as usize;
            for y in 0..h {
                let row = &buf[y * line..];
                for x in 0..w {
                    let v = if bits == 8 {
                        row[x]
                    } else {
                        let bit = x * bits;
                        (row[bit / 8] >> (8 - bits - bit % 8)) & ((1 << bits) - 1) as u8
                    };
                    out.push(v);
                }
            }
        } else {
            for y in 0..h {
                out.extend_from_slice(&buf[y * line..y * line + w * spp * bps]);
            }
        }
        let palette = if indexed { info.palette.as_ref().map(|p| p.to_vec()) } else { None };
        let trns = if raw { info.trns.as_ref().map(|t| t.to_vec()) } else { None };
        let out_bits = if indexed {
            let colors = palette.as_ref().map(|p| p.len() / 3).unwrap_or(0).clamp(1, 256);
            match colors {
                0..=2 => 1,
                3..=4 => 2,
                5..=16 => 4,
                _ => 8,
            }
        } else if grey16 {
            16
        } else if ct == png::ColorType::Grayscale && depth == png::BitDepth::One {
            1
        } else {
            8
        };
        Ok(Png { w, h, color: if indexed { png::ColorType::Indexed } else { oct }, spp, bps, data: out, palette, trns, out_bits })
    }

    /// Modes Pillow reads an alpha bbox from ("RGBA", "LA").
    pub fn has_alpha(&self) -> bool {
        matches!(self.color, png::ColorType::Rgba | png::ColorType::GrayscaleAlpha)
    }

    /// `image.getbbox()` (alpha only): the box of pixels that show, or None.
    pub fn alpha_bbox(&self) -> Option<(usize, usize, usize, usize)> {
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        for y in 0..self.h {
            for x in 0..self.w {
                if self.data[(y * self.w + x) * self.spp + self.spp - 1] != 0 {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x + 1);
                    y1 = y1.max(y + 1);
                }
            }
        }
        if x1 == 0 {
            None
        } else {
            Some((x0, y0, x1, y1))
        }
    }

    pub fn crop(&self, b: (usize, usize, usize, usize)) -> Png {
        let (w, h) = (b.2 - b.0, b.3 - b.1);
        let px = self.spp * self.bps;
        let mut data = Vec::with_capacity(w * h * px);
        for y in b.1..b.3 {
            let s = (y * self.w + b.0) * px;
            data.extend_from_slice(&self.data[s..s + w * px]);
        }
        Png { w, h, data, ..self.clone() }
    }

    fn packed(&self) -> Vec<u8> {
        let bits = self.out_bits as usize;
        if bits >= 8 {
            return self.data.clone();
        }
        let line = (self.w * bits).div_ceil(8);
        let mut out = vec![0u8; line * self.h];
        for y in 0..self.h {
            for x in 0..self.w {
                let mut v = self.data[y * self.w + x];
                if self.color == png::ColorType::Grayscale {
                    v = (v != 0) as u8; // mode "1"
                }
                let bit = x * bits;
                out[y * line + bit / 8] |= (v & ((1 << bits) - 1) as u8) << (8 - bits - bit % 8);
            }
        }
        out
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let f = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut enc = png::Encoder::new(f, self.w as u32, self.h as u32);
        enc.set_color(self.color);
        enc.set_depth(match self.out_bits {
            1 => png::BitDepth::One,
            2 => png::BitDepth::Two,
            4 => png::BitDepth::Four,
            16 => png::BitDepth::Sixteen,
            _ => png::BitDepth::Eight,
        });
        enc.set_compression(png::Compression::High);
        if let Some(p) = &self.palette {
            let n = 3 * (1usize << self.out_bits.min(8)).min(p.len() / 3).max(1);
            enc.set_palette(p[..n.min(p.len())].to_vec());
            if let Some(t) = &self.trns {
                enc.set_trns(t[..t.len().min(n / 3)].to_vec());
            }
        } else if let Some(t) = &self.trns {
            enc.set_trns(t.clone());
        }
        let mut wr = enc.write_header().map_err(std::io::Error::other)?;
        wr.write_image_data(&self.packed()).map_err(std::io::Error::other)?;
        wr.finish().map_err(std::io::Error::other)
    }
}
