//! A Photoshop (.psd / .psb) reader in pure Rust: what psd-tools gives the
//! GFX Engine's psdimport.py. The header, the layer records (bounds,
//! channels, blend mode, opacity, clipping, flags, masks, names, the tagged
//! blocks: section dividers, type tool, fills, vector masks, effects ...),
//! the channel image data (raw, RLE, ZIP, ZIP with prediction; 8, 16 and 32
//! bits) and the merged image. [`tree`] builds psd-tools' layer tree (groups
//! from section dividers, the kind of every layer) and [`composite`] renders
//! a layer the way psd-tools' `layer.composite()` does.

pub mod bin;
pub mod composite;
pub mod descriptor;
pub mod engine;
pub mod scanline;
pub mod tree;

use bin::{Cur, R};
use descriptor::Desc;
use std::collections::HashMap;

/// Channel ids.
pub const TRANSPARENCY: i16 = -1;
pub const USER_MASK: i16 = -2;
pub const REAL_USER_MASK: i16 = -3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub top: i32,
    pub left: i32,
    pub bottom: i32,
    pub right: i32,
}

impl Rect {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
    /// (left, top, right, bottom), as psd-tools' bbox.
    pub fn bbox(&self) -> (i32, i32, i32, i32) {
        (self.left, self.top, self.right, self.bottom)
    }
}

#[derive(Debug, Clone)]
pub struct Channel {
    pub id: i16,
    /// Where its data (compression u16 + bytes) is in the file, and its length.
    pub start: usize,
    pub len: usize,
}

#[derive(Debug, Clone, Default)]
pub struct MaskParams {
    pub user_density: Option<u8>,
    pub user_feather: Option<f64>,
    pub vector_density: Option<u8>,
    pub vector_feather: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct MaskData {
    pub rect: Rect,
    pub background: u8,
    pub flags: u8,
    pub params: Option<MaskParams>,
    pub real_flags: Option<u8>,
    pub real_background: Option<u8>,
    pub real_rect: Option<Rect>,
}

impl MaskData {
    pub fn disabled(&self) -> bool {
        self.flags & 2 != 0
    }
    pub fn from_render(&self) -> bool {
        self.flags & 8 != 0
    }
    /// `Mask.has_real()`.
    pub fn has_real(&self) -> bool {
        self.real_flags.map(|f| f & 16 != 0).unwrap_or(false)
    }
    /// `Mask.bbox` (the real mask's box when there is one).
    pub fn bbox(&self) -> (i32, i32, i32, i32) {
        if self.has_real() {
            if let Some(r) = self.real_rect {
                return r.bbox();
            }
        }
        self.rect.bbox()
    }
    pub fn background_color(&self) -> u8 {
        if self.has_real() {
            return self.real_background.unwrap_or(self.background);
        }
        self.background
    }
}

/// One layer record (a layer, or a group's start/end marker).
#[derive(Debug, Clone)]
pub struct Record {
    pub rect: Rect,
    pub channels: Vec<Channel>,
    pub blend: [u8; 4],
    pub opacity: u8,
    pub clipping: u8,
    pub flags: u8,
    pub mask: Option<MaskData>,
    /// Blending ranges present with values other than the default.
    pub odd_ranges: bool,
    pub pascal_name: String,
    /// Tagged blocks: key -> (start, len) in the file.
    pub blocks: Vec<([u8; 4], usize, usize)>,
}

impl Record {
    pub fn visible(&self) -> bool {
        self.flags & 2 == 0
    }
    /// `record.flags.pixel_data_irrelevant` (bit 4, valid when bit 3 is set).
    pub fn pixel_data_irrelevant(&self) -> bool {
        self.flags & 8 != 0 && self.flags & 16 != 0
    }
    pub fn has_block(&self, key: &[u8; 4]) -> bool {
        self.blocks.iter().any(|(k, _, _)| k == key)
    }
}

/// An opened Photoshop file.
pub struct Psd {
    pub data: Vec<u8>,
    pub version: u16,
    pub channels: u16,
    pub height: u32,
    pub width: u32,
    pub depth: u16,
    pub color_mode: u16,
    pub records: Vec<Record>,
    /// A negative layer count: the merged image's first alpha channel is its transparency.
    pub merged_alpha: bool,
    pub has_icc: bool,
    /// Where the merged image data starts.
    pub image_data: usize,
}

/// Python's error message style for a file that isn't a PSD.
fn bad(msg: impl Into<String>) -> String {
    msg.into()
}

const BIG_KEYS: [&[u8; 4]; 21] = [
    b"LMsk", b"Lr16", b"Lr32", b"Layr", b"Mt16", b"Mt32", b"Mtrn", b"Alph", b"FMsk", b"lnk2", b"lnk3", b"lnkE", b"FEid", b"FXid", b"PxSD",
    b"pths", b"extd", b"extn", b"cinf", b"artd", b"lnkD",
];

fn big_key(version: u16, key: &[u8; 4]) -> bool {
    // psd-tools' _BIG_KEYS (USER_MASK LMsk, LAYER_16/32, LAYER, SAVING_MERGED_TRANSPARENCY*,
    // ALPHA, FILTER_MASK, LINKED_LAYER2/3/EXTERNAL, FILTER_EFFECTS1-3, PIXEL_SOURCE_DATA2,
    // UNICODE_PATH_NAME, EXPORT_SETTING1/2, COMPOSITOR_INFO, ARTBOARD_DATA2)
    version == 2 && BIG_KEYS.contains(&key)
}

impl Psd {
    pub fn open(path: &std::path::Path) -> R<Psd> {
        let data = std::fs::read(path).map_err(|e| e.to_string())?;
        Psd::from_bytes(data)
    }

    pub fn from_bytes(data: Vec<u8>) -> R<Psd> {
        let mut psd = Psd {
            data: vec![],
            version: 1,
            channels: 0,
            height: 0,
            width: 0,
            depth: 8,
            color_mode: 3,
            records: vec![],
            merged_alpha: false,
            has_icc: false,
            image_data: 0,
        };
        let (records, image_data) = {
            let mut c = Cur::new(&data);
            // (psd-tools' FileHeader: read_fmt("4sH6xHIIHH"), then its validators, in order)
            if data.len() < 26 {
                return Err(bad(format!(
                    "Failed to read data section: read={}, expected=26. Likely the file is corrupted.",
                    data.len()
                )));
            }
            if c.take(4)? != b"8BPS" {
                return Err(bad("This is not a PSD or PSB file"));
            }
            psd.version = c.u16()?;
            if psd.version != 1 && psd.version != 2 {
                return Err(bad(format!("'version' must be in (1, 2) (got {})", psd.version)));
            }
            c.skip(6)?;
            psd.channels = c.u16()?;
            psd.height = c.u32()?;
            psd.width = c.u32()?;
            psd.depth = c.u16()?;
            psd.color_mode = c.u16()?;
            for (name, v, max) in [("channels", psd.channels as u32, 56), ("height", psd.height, 300000), ("width", psd.width, 300000)] {
                if !(1..=max).contains(&v) {
                    return Err(bad(format!("'{name}' must be in range []")));
                }
            }
            if ![1, 8, 16, 32].contains(&psd.depth) {
                return Err(bad(format!("'depth' must be in (1, 8, 16, 32) (got {})", psd.depth)));
            }
            // color mode data
            let n = c.u32()? as usize;
            c.skip(n)?;
            // image resources
            let n = c.u32()? as usize;
            let res = c.take(n)?;
            psd.has_icc = image_resource(res, 1039).is_some();
            // layer and mask information
            let big = psd.version == 2;
            let n = c.len(big)?;
            let lm_start = c.o;
            let lm_end = lm_start + n;
            let mut records = vec![];
            if n > 0 {
                let mut lm = Cur { b: &data[..lm_end.min(data.len())], o: lm_start };
                let li_len = lm.len(big)?;
                let li_end = lm.o + li_len;
                if li_len > 0 {
                    let (recs, merged_alpha) = read_layer_info(&mut lm, psd.version)?;
                    records = recs;
                    psd.merged_alpha = merged_alpha;
                }
                lm.o = li_end;
                // global layer mask info
                if lm.left() >= 4 {
                    let g = lm.u32()? as usize;
                    lm.skip(g.min(lm.left()))?;
                }
                // tagged blocks (16/32-bit files keep the layers in Lr16 / Lr32)
                if records.is_empty() {
                    while lm.left() >= 12 {
                        let sig = lm.key4()?;
                        if &sig != b"8BIM" && &sig != b"8B64" {
                            break;
                        }
                        let key = lm.key4()?;
                        let len = lm.len(big_key(psd.version, &key))?;
                        let start = lm.o;
                        if &key == b"Lr16" || &key == b"Lr32" || &key == b"Layr" {
                            let mut sub = Cur { b: &data[..start + len], o: start };
                            let (recs, merged_alpha) = read_layer_info(&mut sub, psd.version)?;
                            records = recs;
                            psd.merged_alpha = merged_alpha;
                        }
                        lm.o = start + len;
                        let rem = len % 4;
                        if rem != 0 {
                            lm.o += 4 - rem;
                        }
                    }
                }
            }
            (records, lm_end)
        };
        psd.records = records;
        psd.image_data = image_data;
        psd.data = data;
        Ok(psd)
    }

    pub fn block(&self, rec: &Record, key: &[u8; 4]) -> Option<&[u8]> {
        rec.blocks.iter().find(|(k, _, _)| k == key).map(|&(_, s, l)| &self.data[s..s + l])
    }

    /// A descriptor block (SoCo, GdFl, PtFl, vstk, vscg ...).
    pub fn desc_block(&self, rec: &Record, key: &[u8; 4]) -> Option<Desc> {
        let b = self.block(rec, key)?;
        if key == b"vscg" {
            // (a key, then a descriptor block)
            let mut c = Cur::new(b);
            c.skip(4).ok()?;
            return descriptor::read_block(&b[4..]).ok();
        }
        descriptor::read_block(b).ok()
    }

    /// The effects descriptor (lfx2 / lmfx).
    pub fn effects(&self, rec: &Record) -> Option<Desc> {
        for k in [b"lfx2", b"lmfx", b"lfxs"] {
            if let Some(b) = self.block(rec, k) {
                if let Ok(d) = descriptor::read_block2(b) {
                    return Some(d);
                }
            }
        }
        None
    }

    /// `layer.name`: the unicode name (luni), or the record's.
    pub fn name(&self, rec: &Record) -> String {
        if let Some(b) = self.block(rec, b"luni") {
            if let Ok(s) = Cur::new(b).unicode() {
                return s;
            }
        }
        rec.pascal_name.clone()
    }

    /// A u8 block (iOpa, clbl, infx, knko, tsly ...).
    pub fn byte_block(&self, rec: &Record, key: &[u8; 4]) -> Option<u8> {
        self.block(rec, key).and_then(|b| b.first().copied())
    }

    /// One channel's pixels as bytes per sample (8 bit) or u16/f32 scaled
    /// to f32 0..1, `w * h` values; None when the channel is absent or empty.
    pub fn channel(&self, rec: &Record, id: i16) -> R<Option<Vec<f32>>> {
        let Some(ch) = rec.channels.iter().find(|c| c.id == id) else { return Ok(None) };
        let (w, h) = match id {
            USER_MASK => {
                let m = rec.mask.as_ref().map(|m| m.rect).unwrap_or_default();
                (m.width(), m.height())
            }
            REAL_USER_MASK => {
                let m = rec.mask.as_ref().and_then(|m| m.real_rect).unwrap_or_default();
                (m.width(), m.height())
            }
            _ => (rec.rect.width(), rec.rect.height()),
        };
        if w <= 0 || h <= 0 || ch.len <= 2 {
            return Ok(None);
        }
        let raw = &self.data[ch.start..ch.start + ch.len];
        let bytes = decode_channel(raw, w as usize, h as usize, self.depth, self.version)?;
        Ok(Some(to_f32(&bytes, self.depth)))
    }

    /// The merged image: (channels as f32 planes 0..1).
    pub fn merged(&self) -> R<Vec<Vec<f32>>> {
        let (w, h) = (self.width as usize, self.height as usize);
        let mut c = Cur::new(&self.data);
        c.o = self.image_data;
        let comp = c.u16()?;
        let n = self.channels as usize;
        let row = (w * self.depth as usize).div_ceil(8);
        let rest = &self.data[c.o..];
        let planes: Vec<Vec<u8>> = match comp {
            0 => (0..n).map(|i| rest.get(i * row * h..(i + 1) * row * h).map(|s| s.to_vec()).unwrap_or_else(|| vec![0; row * h])).collect(),
            1 => {
                let big = self.version == 2;
                let cs = if big { 4 } else { 2 };
                let mut cc = Cur::new(rest);
                let mut counts = Vec::with_capacity(n * h);
                for _ in 0..n * h {
                    counts.push(if big { cc.u32()? as usize } else { cc.u16()? as usize });
                }
                let mut o = n * h * cs;
                let mut out = vec![];
                for ci in 0..n {
                    let mut plane = Vec::with_capacity(row * h);
                    for y in 0..h {
                        let len = counts[ci * h + y];
                        let src = rest.get(o..o + len).ok_or("truncated image data")?;
                        o += len;
                        plane.extend(unpack_bits(src, row));
                    }
                    out.push(plane);
                }
                out
            }
            2 | 3 => {
                let all = inflate(rest)?;
                let mut out = vec![];
                for i in 0..n {
                    let mut p = all.get(i * row * h..(i + 1) * row * h).map(|s| s.to_vec()).unwrap_or_else(|| vec![0; row * h]);
                    if comp == 3 {
                        unpredict(&mut p, w, h, self.depth);
                    }
                    out.push(p);
                }
                out
            }
            _ => return Err(format!("Unknown compression {comp}")),
        };
        Ok(planes.iter().map(|p| to_f32(p, self.depth)).collect())
    }
}

/// The data of one image resource.
fn image_resource(res: &[u8], id: u16) -> Option<&[u8]> {
    let mut c = Cur::new(res);
    while c.left() >= 12 {
        let sig = c.key4().ok()?;
        if &sig != b"8BIM" && &sig != b"MeSa" && &sig != b"AgHg" && &sig != b"PHUT" && &sig != b"DCSR" {
            return None;
        }
        let rid = c.u16().ok()?;
        c.pascal(2).ok()?;
        let n = c.u32().ok()? as usize;
        let d = c.take(n).ok()?;
        if n % 2 == 1 {
            let _ = c.skip(1);
        }
        if rid == id {
            return Some(d);
        }
    }
    None
}

fn read_layer_info(c: &mut Cur, version: u16) -> R<(Vec<Record>, bool)> {
    let big = version == 2;
    let count = c.i16()?;
    let merged_alpha = count < 0;
    let count = count.unsigned_abs() as usize;
    let mut recs = Vec::with_capacity(count);
    for _ in 0..count {
        let top = c.i32()?;
        let left = c.i32()?;
        let bottom = c.i32()?;
        let right = c.i32()?;
        let nch = c.u16()? as usize;
        let mut chans = Vec::with_capacity(nch);
        for _ in 0..nch {
            let id = c.i16()?;
            let len = c.len(big)?;
            chans.push(Channel { id, start: 0, len });
        }
        let sig = c.key4()?;
        if &sig != b"8BIM" {
            return Err(format!("Invalid signature in layer record: {:?}", String::from_utf8_lossy(&sig)));
        }
        let blend = c.key4()?;
        let opacity = c.u8()?;
        let clipping = c.u8()?;
        let flags = c.u8()?;
        c.skip(1)?;
        let extra = c.u32()? as usize;
        let extra_end = c.o + extra;
        // mask data
        let has_real = chans.iter().any(|ch| ch.id == REAL_USER_MASK);
        let mlen = c.u32()? as usize;
        let mask = if mlen == 0 {
            None
        } else {
            let mb = c.take(mlen)?;
            let mut m = Cur::new(mb);
            let rect = Rect { top: m.i32()?, left: m.i32()?, bottom: m.i32()?, right: m.i32()? };
            let background = m.u8()?;
            let flags = m.u8()?;
            let mut md = MaskData { rect, background, flags, ..Default::default() };
            if has_real && mlen >= 36 {
                md.real_flags = Some(m.u8()?);
                md.real_background = Some(m.u8()?);
                md.real_rect = Some(Rect { top: m.i32()?, left: m.i32()?, bottom: m.i32()?, right: m.i32()? });
            }
            if flags & 16 != 0 {
                if let Ok(p) = m.u8() {
                    let mut mp = MaskParams::default();
                    if p & 1 != 0 {
                        mp.user_density = m.u8().ok();
                    }
                    if p & 2 != 0 {
                        mp.user_feather = m.f64().ok();
                    }
                    if p & 4 != 0 {
                        mp.vector_density = m.u8().ok();
                    }
                    if p & 8 != 0 {
                        mp.vector_feather = m.f64().ok();
                    }
                    md.params = Some(mp);
                }
            }
            Some(md)
        };
        // blending ranges
        let blen = c.u32()? as usize;
        let br = c.take(blen)?;
        let odd_ranges = br.chunks(4).any(|r| r.len() == 4 && r != [0, 0, 255, 255]);
        let name = c.pascal(4)?;
        let mut blocks = vec![];
        while c.o + 12 <= extra_end {
            let sig = c.key4()?;
            if &sig != b"8BIM" && &sig != b"8B64" {
                break;
            }
            let key = c.key4()?;
            let len = c.len(big_key(version, &key))?;
            let start = c.o;
            if start + len > extra_end {
                break;
            }
            blocks.push((key, start, len));
            c.o = start + len;
        }
        c.o = extra_end;
        recs.push(Record {
            rect: Rect { top, left, bottom, right },
            channels: chans,
            blend,
            opacity,
            clipping,
            flags,
            mask,
            odd_ranges,
            pascal_name: bin::macroman(&name),
            blocks,
        });
    }
    // channel image data, in record order
    for r in recs.iter_mut() {
        for ch in r.channels.iter_mut() {
            ch.start = c.o;
            c.skip(ch.len.min(c.left()))?;
        }
    }
    Ok((recs, merged_alpha))
}

/// One channel's bytes: compression u16 then the data.
pub fn decode_channel(raw: &[u8], w: usize, h: usize, depth: u16, version: u16) -> R<Vec<u8>> {
    let comp = u16::from_be_bytes([raw[0], raw[1]]);
    let data = &raw[2..];
    let row = (w * depth as usize).div_ceil(8);
    let total = row * h;
    let mut out = match comp {
        0 => data[..total.min(data.len())].to_vec(),
        1 => {
            let big = version == 2;
            let cs = if big { 4 } else { 2 };
            let mut c = Cur::new(data);
            let mut counts = Vec::with_capacity(h);
            for _ in 0..h {
                counts.push(if big { c.u32()? as usize } else { c.u16()? as usize });
            }
            let mut o = h * cs;
            let mut out = Vec::with_capacity(total);
            for len in counts {
                let src = data.get(o..o + len).ok_or("truncated RLE data")?;
                o += len;
                out.extend(unpack_bits(src, row));
            }
            out
        }
        2 | 3 => {
            let mut p = inflate(data)?;
            p.resize(total, 0);
            if comp == 3 {
                unpredict(&mut p, w, h, depth);
            }
            p
        }
        _ => return Err(format!("Unknown compression: {comp}")),
    };
    out.resize(total, 0);
    Ok(out)
}

/// PackBits, one row (padded or cut to `row` bytes).
fn unpack_bits(src: &[u8], row: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(row);
    let mut i = 0;
    while i < src.len() && out.len() < row {
        let n = src[i] as i8;
        i += 1;
        if n >= 0 {
            let k = n as usize + 1;
            let end = (i + k).min(src.len());
            out.extend_from_slice(&src[i..end]);
            i = end;
        } else if n != -128 {
            let k = (1 - n as i32) as usize;
            if i < src.len() {
                out.extend(std::iter::repeat(src[i]).take(k));
            }
            i += 1;
        }
    }
    out.resize(row, 0);
    out
}

fn inflate(data: &[u8]) -> R<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data).read_to_end(&mut out).map_err(|e| format!("Error -3 while decompressing data: {e}"))?;
    Ok(out)
}

/// Undoes ZIP-with-prediction's per-row deltas.
fn unpredict(p: &mut [u8], w: usize, h: usize, depth: u16) {
    match depth {
        8 => {
            for y in 0..h {
                let r = &mut p[y * w..(y + 1) * w];
                for x in 1..w {
                    r[x] = r[x].wrapping_add(r[x - 1]);
                }
            }
        }
        16 => {
            for y in 0..h {
                let r = &mut p[y * w * 2..(y + 1) * w * 2];
                for x in 1..w {
                    let prev = u16::from_be_bytes([r[(x - 1) * 2], r[(x - 1) * 2 + 1]]);
                    let cur = u16::from_be_bytes([r[x * 2], r[x * 2 + 1]]).wrapping_add(prev);
                    r[x * 2..x * 2 + 2].copy_from_slice(&cur.to_be_bytes());
                }
            }
        }
        32 => {
            let rowb = w * 4;
            for y in 0..h {
                let r = &mut p[y * rowb..(y + 1) * rowb];
                for x in 1..rowb {
                    r[x] = r[x].wrapping_add(r[x - 1]);
                }
                // bytes were split into planes: hi bytes first
                let mut tmp = vec![0u8; rowb];
                for x in 0..w {
                    for b in 0..4 {
                        tmp[x * 4 + b] = r[b * w + x];
                    }
                }
                r.copy_from_slice(&tmp);
            }
        }
        _ => {}
    }
}

fn to_f32(b: &[u8], depth: u16) -> Vec<f32> {
    match depth {
        16 => b.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]]) as f32 / 65535.0).collect(),
        32 => b.chunks(4).map(|c| f32::from_be_bytes([c[0], c[1], c[2], c[3]])).collect(),
        1 => b.iter().flat_map(|&v| (0..8).rev().map(move |i| (1 - ((v >> i) & 1)) as f32)).collect(),
        _ => b.iter().map(|&v| v as f32 / 255.0).collect(),
    }
}

/// Key -> tagged block lookups used often enough to name.
pub fn blend_name(key: &[u8; 4]) -> &'static str {
    match key {
        b"pass" => "pass_through",
        b"norm" => "normal",
        b"diss" => "dissolve",
        b"dark" => "darken",
        b"mul " => "multiply",
        b"idiv" => "color_burn",
        b"lbrn" => "linear_burn",
        b"dkCl" => "darker_color",
        b"lite" => "lighten",
        b"scrn" => "screen",
        b"div " => "color_dodge",
        b"lddg" => "linear_dodge",
        b"lgCl" => "lighter_color",
        b"over" => "overlay",
        b"sLit" => "soft_light",
        b"hLit" => "hard_light",
        b"vLit" => "vivid_light",
        b"lLit" => "linear_light",
        b"pLit" => "pin_light",
        b"hMix" => "hard_mix",
        b"diff" => "difference",
        b"smud" => "exclusion",
        b"fsub" => "subtract",
        b"fdiv" => "divide",
        b"hue " => "hue",
        b"sat " => "saturation",
        b"colr" => "color",
        b"lum " => "luminosity",
        _ => "normal",
    }
}

/// Descriptor blend-mode enum values (`BlnM`) -> the same names.
pub fn desc_blend_name(v: &str) -> &'static str {
    match v {
        "Nrml" => "normal",
        "Dslv" => "dissolve",
        "Drkn" => "darken",
        "Mltp" => "multiply",
        "CBrn" => "color_burn",
        "linearBurn" => "linear_burn",
        "darkerColor" => "darker_color",
        "Lghn" => "lighten",
        "Scrn" => "screen",
        "CDdg" => "color_dodge",
        "linearDodge" => "linear_dodge",
        "lighterColor" => "lighter_color",
        "Ovrl" => "overlay",
        "SftL" => "soft_light",
        "HrdL" => "hard_light",
        "vividLight" => "vivid_light",
        "linearLight" => "linear_light",
        "pinLight" => "pin_light",
        "hardMix" => "hard_mix",
        "Dfrn" => "difference",
        "Xclu" => "exclusion",
        "blendSubtraction" => "subtract",
        "blendDivide" => "divide",
        "H   " => "hue",
        "Strt" => "saturation",
        "Clr " => "color",
        "Lmns" => "luminosity",
        "passThrough" => "pass_through",
        _ => "normal",
    }
}

/// The TySh block: (transform, text descriptor).
pub fn type_tool(data: &[u8]) -> R<([f64; 6], Desc)> {
    let mut c = Cur::new(data);
    let _version = c.u16()?;
    let mut t = [0.0; 6];
    for v in t.iter_mut() {
        *v = c.f64()?;
    }
    let _text_version = c.u16()?;
    let _desc_version = c.u32()?;
    let d = descriptor::read(&mut c)?;
    Ok((t, d))
}

/// A vector mask (vmsk / vsms): (disabled, subpaths of knots in document
/// fractions (x, y) as [preceding control, anchor, leaving control]).
#[derive(Debug, Clone, Default)]
pub struct VectorMask {
    pub initial_fill_rule: u16,
    pub invert: bool,
    pub disabled: bool,
    pub paths: Vec<Subpath>,
}

#[derive(Debug, Clone, Default)]
pub struct Subpath {
    pub closed: bool,
    /// (preceding, anchor, leaving), each (x, y) as fractions of the canvas.
    pub knots: Vec<[(f64, f64); 3]>,
    /// 0 xor, 1 or (combine), 2 subtract, 3 and: psd-tools `operation`.
    pub operation: i16,
}

pub fn vector_mask(data: &[u8]) -> R<VectorMask> {
    let mut c = Cur::new(data);
    let _version = c.u32()?;
    let flags = c.u32()?;
    let mut vm = VectorMask { initial_fill_rule: 0, invert: flags & 1 != 0, disabled: flags & 4 != 0, paths: vec![] };
    let fixed = |c: &mut Cur| -> R<f64> { Ok(c.i32()? as f64 / (1 << 24) as f64) };
    let mut cur: Option<Subpath> = None;
    let mut remaining = 0usize;
    let mut last_op: i16 = -1;
    while c.left() >= 26 {
        let sel = c.u16()?;
        let rec = c.take(24)?;
        let mut r = Cur::new(rec);
        match sel {
            0 | 3 => {
                let n = r.u16()? as usize;
                // psd-tools: Subpath operation from the 2nd short
                let op = r.i16().unwrap_or(-1);
                if let Some(p) = cur.take() {
                    vm.paths.push(p);
                }
                last_op = op;
                cur = Some(Subpath { closed: sel == 0, knots: Vec::with_capacity(n), operation: op });
                remaining = n;
            }
            1 | 2 | 4 | 5 => {
                let mut k = [(0.0, 0.0); 3];
                for p in k.iter_mut() {
                    let y = fixed(&mut r)?;
                    let x = fixed(&mut r)?;
                    *p = (x, y);
                }
                if let Some(p) = cur.as_mut() {
                    if remaining > 0 {
                        p.knots.push(k);
                        remaining -= 1;
                    }
                }
            }
            8 => {
                vm.initial_fill_rule = r.u16().unwrap_or(0);
            }
            _ => {}
        }
    }
    let _ = last_op;
    if let Some(p) = cur.take() {
        vm.paths.push(p);
    }
    Ok(vm)
}

/// A map of names -> counts (for debugging).
pub fn kinds(psd: &Psd) -> HashMap<String, usize> {
    let mut m = HashMap::new();
    for r in &psd.records {
        for (k, _, _) in &r.blocks {
            *m.entry(String::from_utf8_lossy(k).into_owned()).or_insert(0) += 1;
        }
    }
    m
}
