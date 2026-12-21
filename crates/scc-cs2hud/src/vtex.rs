//! Decodes CS2 compiled textures (`.vtex_c`) to RGBA, for the radar art.
//! Layout as documented by the ValveResourceFormat project (MIT): a resource
//! header, blocks (DATA holds the texture header), then the mip levels from the
//! smallest to the biggest, each maybe LZ4 or Zstd compressed.

use anyhow::{anyhow, bail, Result};

pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

fn u16_at(b: &[u8], i: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(b.get(i..i + 2).ok_or_else(|| anyhow!("texture is cut short"))?.try_into()?))
}
fn u32_at(b: &[u8], i: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(b.get(i..i + 4).ok_or_else(|| anyhow!("texture is cut short"))?.try_into()?))
}

// Formats (VTexFormat).
const DXT1: u8 = 1;
const DXT5: u8 = 2;
const I8: u8 = 3;
const RGBA8888: u8 = 4;
const JPEG_RGBA8888: u8 = 15;
const PNG_RGBA8888: u8 = 16;
const JPEG_DXT5: u8 = 17;
const PNG_DXT5: u8 = 18;
const BC7: u8 = 20;
const ATI2N: u8 = 21;
const IA88: u8 = 22;
const ATI1N: u8 = 27;
const BGRA8888: u8 = 28;
const WEBP_RGBA8888: u8 = 29;
const WEBP_DXT5: u8 = 30;
const A8: u8 = 32;
const R8: u8 = 33;

const FLAG_YCOCG: u16 = 1 << 8;
const EXTRA_COMPRESSED_MIPS: u32 = 4;

fn block_compressed(f: u8) -> bool {
    matches!(f, DXT1 | DXT5 | BC7 | ATI2N | ATI1N)
}

fn bytes_per(f: u8) -> Option<usize> {
    Some(match f {
        DXT1 | ATI1N => 8,
        DXT5 | BC7 | ATI2N => 16,
        RGBA8888 | BGRA8888 => 4,
        IA88 => 2,
        I8 | A8 | R8 => 1,
        _ => return None,
    })
}

fn mip_size(f: u8, w: usize, h: usize) -> Option<usize> {
    let b = bytes_per(f)?;
    Some(if block_compressed(f) { w.div_ceil(4) * h.div_ceil(4) * b } else { w * h * b })
}

pub fn format_name(f: u8) -> &'static str {
    match f {
        DXT1 => "DXT1",
        DXT5 => "DXT5",
        BC7 => "BC7",
        RGBA8888 => "RGBA8888",
        BGRA8888 => "BGRA8888",
        PNG_RGBA8888 | PNG_DXT5 => "PNG",
        JPEG_RGBA8888 | JPEG_DXT5 => "JPEG",
        WEBP_RGBA8888 | WEBP_DXT5 => "WebP",
        _ => "other",
    }
}

pub fn decode(file: &[u8]) -> Result<Image> {
    if u16_at(file, 4)? != 12 {
        bail!("not a CS2 compiled texture");
    }
    let block_offset = u32_at(file, 8)? as usize;
    let block_count = u32_at(file, 12)? as usize;
    let mut at = 8 + block_offset;
    let mut data = None;
    for _ in 0..block_count.min(64) {
        let kind = file.get(at..at + 4).ok_or_else(|| anyhow!("texture is cut short"))?;
        let off = at + 4 + u32_at(file, at + 4)? as usize;
        let size = u32_at(file, at + 8)? as usize;
        if kind == b"DATA" {
            data = Some((off, size));
        }
        at += 12;
    }
    let (d, dsize) = data.ok_or_else(|| anyhow!("texture has no DATA block"))?;
    if u16_at(file, d)? != 1 {
        bail!("texture version isn't known");
    }
    let flags = u16_at(file, d + 2)?;
    let width = u16_at(file, d + 20)? as usize;
    let height = u16_at(file, d + 22)? as usize;
    let format = *file.get(d + 26).ok_or_else(|| anyhow!("texture is cut short"))?;
    let mips = (*file.get(d + 27).ok_or_else(|| anyhow!("texture is cut short"))?).max(1) as usize;
    let extra_at = d + 32;
    let extra_off = u32_at(file, extra_at)? as usize;
    let extra_count = u32_at(file, extra_at + 4)? as usize;
    let mut compressed: Option<(u32, Vec<usize>)> = None;
    let mut e = extra_at + extra_off;
    for _ in 0..extra_count.min(16) {
        let kind = u32_at(file, e)?;
        let at = e + 4 + u32_at(file, e + 4)? as usize;
        if kind == EXTRA_COMPRESSED_MIPS {
            let method = u32_at(file, at)?;
            let list = at + 4 + u32_at(file, at + 4)? as usize;
            let n = u32_at(file, at + 8)? as usize;
            let sizes = (0..n.min(32)).map(|i| u32_at(file, list + i * 4).map(|v| v as usize)).collect::<Result<Vec<_>>>()?;
            compressed = Some((method, sizes));
        }
        e += 12;
    }
    let start = d + dsize;
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        bail!("texture size {width}x{height} isn't usable");
    }

    // Raw picture files kept as they are.
    if matches!(format, PNG_RGBA8888 | PNG_DXT5 | JPEG_RGBA8888 | JPEG_DXT5 | WEBP_RGBA8888 | WEBP_DXT5) {
        let img = image::load_from_memory(file.get(start..).unwrap_or_default())?.to_rgba8();
        return Ok(Image { width: img.width(), height: img.height(), rgba: img.into_raw() });
    }

    let size_of = |level: usize| mip_size(format, (width >> level).max(1), (height >> level).max(1));
    let full = size_of(0).ok_or_else(|| anyhow!("texture format {format} isn't supported"))?;
    // Skip the smaller mips (stored first).
    let mut pos = start;
    for level in (1..mips).rev() {
        let mut sz = size_of(level).unwrap_or(0);
        if let Some((_, sizes)) = &compressed {
            if let Some(c) = sizes.get(level) {
                sz = sz.min(*c);
            }
        }
        pos += sz;
    }
    let raw: Vec<u8> = match &compressed {
        Some((method, sizes)) if sizes.first().map(|c| *c < full).unwrap_or(false) => {
            let src = file.get(pos..pos + sizes[0]).ok_or_else(|| anyhow!("texture is cut short"))?;
            match method {
                1 => lz4_flex::block::decompress(src, full).map_err(|e| anyhow!("LZ4: {e}"))?,
                2 => {
                    use std::io::Read;
                    let mut out = Vec::with_capacity(full);
                    ruzstd::decoding::StreamingDecoder::new(src).map_err(|e| anyhow!("Zstd: {e}"))?.read_to_end(&mut out)?;
                    out
                }
                _ => src.to_vec(),
            }
        }
        _ => file.get(pos..pos + full).ok_or_else(|| anyhow!("texture is cut short"))?.to_vec(),
    };
    if raw.len() < full {
        bail!("texture data is cut short");
    }
    let ycocg = flags & FLAG_YCOCG != 0 || find(&file[..start.min(file.len())], b"YCoCg");
    let rgba = to_rgba(format, &raw, width, height, ycocg)?;
    Ok(Image { width: width as u32, height: height as u32, rgba })
}

fn find(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn to_rgba(format: u8, raw: &[u8], w: usize, h: usize, ycocg: bool) -> Result<Vec<u8>> {
    let n = w * h;
    let mut out = vec![0u8; n * 4];
    if block_compressed(format) {
        let mut px = vec![0u32; n];
        let r = match format {
            DXT1 => texture2ddecoder::decode_bc1(raw, w, h, &mut px),
            DXT5 => texture2ddecoder::decode_bc3(raw, w, h, &mut px),
            BC7 => texture2ddecoder::decode_bc7(raw, w, h, &mut px),
            ATI1N => texture2ddecoder::decode_bc4(raw, w, h, &mut px),
            _ => texture2ddecoder::decode_bc5(raw, w, h, &mut px),
        };
        r.map_err(|e| anyhow!("{e}"))?;
        for (i, p) in px.iter().enumerate() {
            let [b, g, r, a] = p.to_le_bytes();
            out[i * 4..i * 4 + 4].copy_from_slice(&[r, g, b, a]);
        }
        if ycocg && format == DXT5 {
            from_ycocg(&mut out);
        }
        return Ok(out);
    }
    for i in 0..n {
        let px = match format {
            RGBA8888 => [raw[i * 4], raw[i * 4 + 1], raw[i * 4 + 2], raw[i * 4 + 3]],
            BGRA8888 => [raw[i * 4 + 2], raw[i * 4 + 1], raw[i * 4], raw[i * 4 + 3]],
            IA88 => [raw[i * 2], raw[i * 2], raw[i * 2], raw[i * 2 + 1]],
            A8 => [255, 255, 255, raw[i]],
            _ => [raw[i], raw[i], raw[i], 255],
        };
        out[i * 4..i * 4 + 4].copy_from_slice(&px);
    }
    Ok(out)
}

/// Scaled YCoCg in DXT5 (R=Co, G=Cg, B=scale, A=Y) back to RGB.
fn from_ycocg(px: &mut [u8]) {
    for p in px.chunks_exact_mut(4) {
        let scale = (p[2] as f32 / 255.0 * 255.0 / 8.0) + 1.0;
        let co = (p[0] as f32 / 255.0 - 0.5) / scale;
        let cg = (p[1] as f32 / 255.0 - 0.5) / scale;
        let y = p[3] as f32 / 255.0;
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        p[0] = c(y + co - cg);
        p[1] = c(y + cg);
        p[2] = c(y - co - cg);
        p[3] = 255;
    }
}

pub fn to_png(img: &Image) -> Result<Vec<u8>> {
    let buf = image::RgbaImage::from_raw(img.width, img.height, img.rgba.clone()).ok_or_else(|| anyhow!("bad picture size"))?;
    let mut out = std::io::Cursor::new(Vec::new());
    buf.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

/// Builds a .vtex_c (tests): RGBA8888 or DXT1 with 2 mips, mip 0 maybe LZ4.
#[cfg(test)]
pub fn build_test_vtex(format: u8, w: u16, h: u16, mip0: &[u8], mip1: &[u8], lz4: bool) -> Vec<u8> {
    let mut f = Vec::new();
    // header: size, version 12, resource version 0, block offset (8 -> blocks at 16), count 1
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&12u16.to_le_bytes());
    f.extend_from_slice(&0u16.to_le_bytes());
    f.extend_from_slice(&8u32.to_le_bytes());
    f.extend_from_slice(&1u32.to_le_bytes());
    // block table at 16: DATA, rel offset (from 20) -> data at 28, size
    let comp0 = lz4_flex::block::compress(mip0);
    let extra_len = if lz4 { 12 + 12 + 8 } else { 0 };
    let dsize = 40 + extra_len;
    f.extend_from_slice(b"DATA");
    f.extend_from_slice(&8u32.to_le_bytes());
    f.extend_from_slice(&(dsize as u32).to_le_bytes());
    assert_eq!(f.len(), 28);
    let d = f.len();
    f.extend_from_slice(&1u16.to_le_bytes()); // version
    f.extend_from_slice(&0u16.to_le_bytes()); // flags
    f.extend_from_slice(&[0u8; 16]); // reflectivity
    f.extend_from_slice(&w.to_le_bytes());
    f.extend_from_slice(&h.to_le_bytes());
    f.extend_from_slice(&1u16.to_le_bytes()); // depth
    f.push(format);
    f.push(2); // mips
    f.extend_from_slice(&0u32.to_le_bytes()); // picmip0
    // extra data table at d+32
    f.extend_from_slice(&8u32.to_le_bytes()); // entries right after these 8 bytes (d+40)
    f.extend_from_slice(&(if lz4 { 1u32 } else { 0 }).to_le_bytes());
    if lz4 {
        // entry at d+40: type, offset (from d+44) -> d+52, size
        f.extend_from_slice(&4u32.to_le_bytes());
        f.extend_from_slice(&8u32.to_le_bytes());
        f.extend_from_slice(&20u32.to_le_bytes());
        // at d+52: method 1, list offset (from d+56) -> d+64, count 2
        f.extend_from_slice(&1u32.to_le_bytes());
        f.extend_from_slice(&8u32.to_le_bytes());
        f.extend_from_slice(&2u32.to_le_bytes());
        f.extend_from_slice(&(comp0.len() as u32).to_le_bytes());
        f.extend_from_slice(&(mip1.len() as u32 + 100).to_le_bytes()); // bigger than raw: stored raw
    }
    assert_eq!(f.len(), d + dsize);
    f.extend_from_slice(mip1);
    if lz4 && comp0.len() < mip0.len() {
        f.extend_from_slice(&comp0);
    } else {
        f.extend_from_slice(mip0);
    }
    let n = f.len() as u32;
    f[0..4].copy_from_slice(&n.to_le_bytes());
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_and_lz4() {
        let mip0: Vec<u8> = (0..8 * 8 * 4).map(|i| (i % 8 * 30) as u8).collect();
        for lz4 in [false, true] {
            let f = build_test_vtex(RGBA8888, 8, 8, &mip0, &[9u8; 4 * 4 * 4], lz4);
            assert!(!lz4 || f.len() < 28 + 72 + 64 + mip0.len(), "really compressed");
            let img = decode(&f).unwrap();
            assert_eq!((img.width, img.height), (8, 8));
            assert_eq!(img.rgba, mip0, "lz4={lz4}");
        }
    }

    #[test]
    fn dxt1_solid_red() {
        // One BC1 block: colour0 = colour1 = pure red (565: 0xF800), all indices 0.
        let block = [0x00, 0xF8, 0x00, 0xF8, 0, 0, 0, 0];
        let mip0: Vec<u8> = block.repeat(4); // 8x8 = 4 blocks
        let f = build_test_vtex(DXT1, 8, 8, &mip0, &block, true);
        let img = decode(&f).unwrap();
        assert_eq!(img.rgba.len(), 8 * 8 * 4);
        assert_eq!(&img.rgba[0..4], &[255, 0, 0, 255]);
        assert!(to_png(&img).unwrap().starts_with(b"\x89PNG"));
    }

    #[test]
    fn rejects_other_files() {
        assert!(decode(b"hello world, not a texture").is_err());
    }
}
