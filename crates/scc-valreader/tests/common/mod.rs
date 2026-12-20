//! Helpers shared by the ported tests.
#![allow(dead_code)]
use scc_valreader::pil::{Image, Mode};
use scc_valreader::reader::Side;
use scc_valreader::screenreader::{ScreenReader, SendFn};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

/// apps/valhud/tests/fixtures (in the resource folder).
pub fn fixtures() -> PathBuf {
    scc_core::paths::part_resources("valhud").join("tests").join("fixtures")
}

/// A fixture, RGB (`Image.open(...).convert("RGB")`).
pub fn fixture(name: &str) -> Image {
    let p = fixtures().join(name);
    Image::open(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display())).convert(Mode::RGB)
}

/// A picture tools/make_test_images.py drew (tests/data).
pub fn data(name: &str) -> Image {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join(name);
    Image::open(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display())).convert(Mode::RGB)
}

/// A black 1920x1080 frame with a cut-out pasted in (test_live_reading's frame_with).
pub fn frame_with(name: &str, at: (i64, i64)) -> Image {
    let mut img = Image::new_rgb(1920, 1080, [0, 0, 0]);
    img.paste(&fixture(name), at.0, at.1);
    img
}

/// `ImageDraw.rectangle((x0, y0, x1, y1), fill=rgb)` (both corners inside).
pub fn rect(img: &mut Image, x0: i64, y0: i64, x1: i64, y1: i64, rgb: [u8; 3]) {
    let c = img.channels();
    for y in y0.max(0)..=y1.min(img.height as i64 - 1) {
        for x in x0.max(0)..=x1.min(img.width as i64 - 1) {
            let i = (y as usize * img.width + x as usize) * c;
            img.data[i..i + 3].copy_from_slice(&rgb);
        }
    }
}

/// `img.paste(rgb, (x0, y0, x1, y1))` (x1, y1 outside).
pub fn fill(img: &mut Image, x0: i64, y0: i64, x1: i64, y1: i64, rgb: [u8; 3]) {
    rect(img, x0, y0, x1 - 1, y1 - 1, rgb)
}

/// A reader whose sends go nowhere (Python's `ScreenReader(lambda u: None)`
/// or `object.__new__(ScreenReader)`), with no text recognition.
pub fn quiet_reader() -> (Arc<ScreenReader>, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let send: SendFn = Arc::new(|_| Ok(Value::Null));
    (ScreenReader::with_ocr(send, tmp.path(), None), tmp)
}

pub const L: Side = Side::Left;
pub const R: Side = Side::Right;
