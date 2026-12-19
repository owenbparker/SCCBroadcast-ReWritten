//! PNG pictures kept in their own mode (what Pillow does when the Python
//! importers open, crop and save a layer picture): 8-bit grey, grey+alpha,
//! RGB, RGBA or palette (with its transparency); other depths become 8-bit.

use std::path::Path;

#[derive(Clone, Debug)]
pub struct Png {
    pub w: usize,
    pub h: usize,
    pub color: png::ColorType,
    /// samples per pixel
    pub spp: usize,
    pub data: Vec<u8>,
    pub palette: Option<Vec<u8>>,
    pub trns: Option<Vec<u8>>,
}

impl Png {
    pub fn decode(data: &[u8]) -> Result<Png, String> {
        let mut dec = png::Decoder::new(std::io::Cursor::new(data));
        dec.set_transformations(png::Transformations::IDENTITY);
        let probe = dec.read_info().map_err(|e| format!("cannot identify image file ({e})"))?;
        let info = probe.info();
        let need_expand = info.bit_depth != png::BitDepth::Eight;
        drop(probe);
        let mut dec = png::Decoder::new(std::io::Cursor::new(data));
        dec.set_transformations(if need_expand { png::Transformations::EXPAND | png::Transformations::STRIP_16 } else { png::Transformations::IDENTITY });
        let mut r = dec.read_info().map_err(|e| e.to_string())?;
        let mut buf = vec![0; r.output_buffer_size().ok_or("picture too large")?];
        let fr = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
        buf.truncate(fr.buffer_size());
        let (ct, _) = r.output_color_type();
        let info = r.info();
        let spp = ct.samples();
        let palette = if ct == png::ColorType::Indexed { info.palette.as_ref().map(|p| p.to_vec()) } else { None };
        let trns = if need_expand { None } else { info.trns.as_ref().map(|t| t.to_vec()) };
        // rows may be padded to the line size
        let line = fr.line_size;
        let (w, h) = (fr.width as usize, fr.height as usize);
        let mut out = Vec::with_capacity(w * h * spp);
        for y in 0..h {
            out.extend_from_slice(&buf[y * line..y * line + w * spp]);
        }
        Ok(Png { w, h, color: ct, spp, data: out, palette, trns })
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
        let mut data = Vec::with_capacity(w * h * self.spp);
        for y in b.1..b.3 {
            let s = (y * self.w + b.0) * self.spp;
            data.extend_from_slice(&self.data[s..s + w * self.spp]);
        }
        Png { w, h, data, ..self.clone() }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let f = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut enc = png::Encoder::new(f, self.w as u32, self.h as u32);
        enc.set_color(self.color);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::High);
        if let Some(p) = &self.palette {
            enc.set_palette(p.clone());
        }
        if let Some(t) = &self.trns {
            enc.set_trns(t.clone());
        }
        let mut wr = enc.write_header().map_err(std::io::Error::other)?;
        wr.write_image_data(&self.data).map_err(std::io::Error::other)?;
        wr.finish().map_err(std::io::Error::other)
    }
}
