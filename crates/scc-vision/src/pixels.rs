//! Pixel-format conversions shared by the capture and OCR code (pure Rust, so
//! they are tested on every OS).

/// A rectangle in pixels: x, y, width, height.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

impl Rect {
    pub fn new(x: i64, y: i64, w: i64, h: i64) -> Self {
        Rect { x, y, w, h }
    }
}

/// Copy `crop` out of a BGRX/BGRA picture (`width` x `height`, `stride`
/// bytes a row) as packed RGB (crop.h, crop.w, 3). Parts of the crop that
/// fall off the picture come out black, so the result always has the size
/// asked for. (What `Image.frombuffer("RGBX", ..., "BGRX").convert("RGB")`
/// gives in the Python reader, for just the area wanted.)
pub fn bgrx_to_rgb(src: &[u8], width: usize, height: usize, stride: usize, crop: Rect) -> Vec<u8> {
    let (cw, ch) = (crop.w.max(0) as usize, crop.h.max(0) as usize);
    let mut out = vec![0u8; cw * ch * 3];
    for row in 0..ch {
        let y = crop.y + row as i64;
        if y < 0 || y >= height as i64 {
            continue;
        }
        let x0 = crop.x.max(0);
        let x1 = (crop.x + crop.w).min(width as i64);
        if x0 >= x1 {
            continue;
        }
        let line = &src[y as usize * stride..];
        let dst = &mut out[row * cw * 3..(row + 1) * cw * 3];
        for x in x0..x1 {
            let s = x as usize * 4;
            let d = (x - crop.x) as usize * 3;
            dst[d] = line[s + 2];
            dst[d + 1] = line[s + 1];
            dst[d + 2] = line[s];
        }
    }
    out
}

/// Packed BGRA (alpha 255) from a grey (1 channel), RGB (3) or RGBA (4)
/// picture, rows `stride` bytes apart: what `image.convert("RGBA").tobytes(
/// "raw", "BGRA")` gives in Python (OCR input). An RGBA picture's alpha is
/// kept.
pub fn to_bgra(src: &[u8], width: usize, height: usize, channels: usize, stride: usize) -> Vec<u8> {
    let mut out = vec![255u8; width * height * 4];
    for y in 0..height {
        let line = &src[y * stride..];
        let dst = &mut out[y * width * 4..(y + 1) * width * 4];
        for x in 0..width {
            let s = x * channels;
            let d = x * 4;
            match channels {
                1 => {
                    let v = line[s];
                    dst[d] = v;
                    dst[d + 1] = v;
                    dst[d + 2] = v;
                }
                2 => {
                    // grey + alpha (PIL "LA")
                    let v = line[s];
                    dst[d] = v;
                    dst[d + 1] = v;
                    dst[d + 2] = v;
                    dst[d + 3] = line[s + 1];
                }
                _ => {
                    dst[d] = line[s + 2];
                    dst[d + 1] = line[s + 1];
                    dst[d + 2] = line[s];
                    if channels >= 4 {
                        dst[d + 3] = line[s + 3];
                    }
                }
            }
        }
    }
    out
}

/// Is a packed RGB picture all but black? (Every pixel of a coarse grid has
/// every channel under 8: the Python reader's `_is_black` test, without the
/// shrink.)
pub fn is_black(rgb: &[u8], width: usize, height: usize) -> bool {
    if width == 0 || height == 0 {
        return true;
    }
    let sx = (width / 64).max(1);
    let sy = (height / 36).max(1);
    let mut y = 0;
    while y < height {
        let mut x = 0;
        while x < width {
            let p = &rgb[(y * width + x) * 3..(y * width + x) * 3 + 3];
            if p[0] >= 8 || p[1] >= 8 || p[2] >= 8 {
                return false;
            }
            x += sx;
        }
        y += sy;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgrx_crop_and_swap() {
        // 3x2 picture, stride 16 (one spare pixel a row)
        let mut src = vec![0u8; 16 * 2];
        for y in 0..2 {
            for x in 0..3 {
                let v = (y * 3 + x) as u8 * 10;
                src[y * 16 + x * 4..y * 16 + x * 4 + 4].copy_from_slice(&[v, v + 1, v + 2, 99]);
            }
        }
        let rgb = bgrx_to_rgb(&src, 3, 2, 16, Rect::new(1, 0, 2, 2));
        assert_eq!(rgb, vec![12, 11, 10, 22, 21, 20, 42, 41, 40, 52, 51, 50]);
        // hanging off the right/bottom edge: black there
        let rgb = bgrx_to_rgb(&src, 3, 2, 16, Rect::new(2, 1, 2, 2));
        assert_eq!(rgb, vec![52, 51, 50, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn bgra_from_each_kind() {
        assert_eq!(to_bgra(&[7], 1, 1, 1, 1), vec![7, 7, 7, 255]);
        assert_eq!(to_bgra(&[1, 2, 3], 1, 1, 3, 3), vec![3, 2, 1, 255]);
        assert_eq!(to_bgra(&[1, 2, 3, 4], 1, 1, 4, 4), vec![3, 2, 1, 4]);
    }

    #[test]
    fn black() {
        assert!(is_black(&vec![3u8; 100 * 50 * 3], 100, 50));
        let mut v = vec![3u8; 100 * 50 * 3];
        v[3 * (25 * 100 + 50)] = 200;
        assert!(!is_black(&v, 100, 50));
    }
}
