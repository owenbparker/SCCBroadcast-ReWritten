//! Writing pictures (what `image.save(path, optimize=True)` does in the
//! Python importers): 8-bit RGBA / RGB PNGs, best compression.

use std::path::Path;

/// Saves `w x h` RGBA pixels as a PNG.
pub fn save_rgba(path: &Path, w: usize, h: usize, rgba: &[u8]) -> std::io::Result<()> {
    let f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(f, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::High);
    enc.set_filter(png::Filter::Adaptive);
    let mut wr = enc.write_header().map_err(std::io::Error::other)?;
    wr.write_image_data(rgba).map_err(std::io::Error::other)?;
    wr.finish().map_err(std::io::Error::other)?;
    Ok(())
}

/// Saves 8-bit pixels with `spp` samples a pixel (1 grey, 2 grey+alpha, 3 RGB, 4 RGBA).
pub fn save(path: &Path, w: usize, h: usize, spp: usize, data: &[u8]) -> std::io::Result<()> {
    let f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(f, w as u32, h as u32);
    enc.set_color(match spp {
        1 => png::ColorType::Grayscale,
        2 => png::ColorType::GrayscaleAlpha,
        3 => png::ColorType::Rgb,
        _ => png::ColorType::Rgba,
    });
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::High);
    enc.set_filter(png::Filter::Adaptive);
    let mut wr = enc.write_header().map_err(std::io::Error::other)?;
    wr.write_image_data(data).map_err(std::io::Error::other)?;
    wr.finish().map_err(std::io::Error::other)?;
    Ok(())
}

/// Encodes RGBA pixels as PNG bytes.
pub fn encode_rgba(w: usize, h: usize, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::High);
        enc.set_filter(png::Filter::Adaptive);
        let mut wr = enc.write_header().expect("png header");
        wr.write_image_data(rgba).expect("png data");
        wr.finish().expect("png end");
    }
    out
}

/// Encodes 8-bit pixels with `spp` samples a pixel as PNG bytes.
pub fn encode(w: usize, h: usize, spp: usize, data: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
        enc.set_color(match spp {
            1 => png::ColorType::Grayscale,
            2 => png::ColorType::GrayscaleAlpha,
            3 => png::ColorType::Rgb,
            _ => png::ColorType::Rgba,
        });
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::High);
        enc.set_filter(png::Filter::Adaptive);
        let mut wr = enc.write_header().map_err(std::io::Error::other)?;
        wr.write_image_data(data).map_err(std::io::Error::other)?;
        wr.finish().map_err(std::io::Error::other)?;
    }
    Ok(out)
}
