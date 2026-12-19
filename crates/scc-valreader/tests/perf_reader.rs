//! Ported from apps/valhud/tests/test_perf_reader.py: the credits cell's
//! currency cut against the old pixel-at-a-time version, ink() against the
//! plain Pillow steps, the observer loop's region frames against the whole
//! frame (picture for picture), the reader's timings and the OCR memory.
//!
//! Not ported: test_read_scoreboard_unchanged (swaps the Python's
//! `_drop_currency` for the old one inside read_frame: there is one
//! implementation here, checked against the old one cell by cell above, and
//! the parity harness checks every OCR picture read_frame makes against
//! the Python's).
#![allow(clippy::type_complexity, clippy::needless_range_loop)]
mod common;
use common::*;
use parking_lot::Mutex;
use scc_valreader::ocr::{Ocr, WindowsOcr, Word};
use scc_valreader::pil::{Filter, Image, Mode};
use scc_valreader::reader::{self, Captured, Frame};
use serde_json::{json, Value};

fn frames() -> Vec<(String, Image)> {
    let root = fixtures();
    let mut paths = vec![];
    let mut stack = vec![root.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x != "json") {
                paths.push(p);
            }
        }
    }
    paths.sort();
    paths
        .into_iter()
        .map(|p| {
            let name = p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            (name, Image::open(&p).unwrap().convert(Mode::RGB))
        })
        .collect()
}

/// reader._drop_currency as it was (pixel by pixel), the reference.
fn old_drop_currency(cell: &Image) -> Image {
    let (w, h) = (cell.width, cell.height);
    let cols: Vec<bool> = (0..w).map(|x| (0..h).any(|y| cell.px(x, y)[0] < 128)).collect();
    let mut runs = vec![];
    let mut x = 0;
    while x < w {
        if cols[x] {
            let start = x;
            while x < w && cols[x] {
                x += 1;
            }
            runs.push((start, x));
        }
        x += 1;
    }
    if runs.len() >= 2 && runs[1].0 - runs[0].1 >= 6 {
        return cell.crop(runs[1].0 as i64 - 2, 0, w as i64, h as i64);
    }
    cell.clone()
}

#[test]
fn drop_currency_same_as_pixel_by_pixel_on_every_fixture() {
    let mut n = 0;
    for (name, img) in frames() {
        let frame = Frame::new(img);
        for side in [L, R] {
            for r in 0..5 {
                for level in [150, 120, 185] {
                    let cell = reader::ink(&reader::row_cell(&frame, side, r, "creds", 3), 1, level);
                    let (new, old) = (reader::drop_currency(&cell), old_drop_currency(&cell));
                    assert_eq!((new.size(), &new.data), (old.size(), &old.data), "{name} {side:?} {r}");
                    n += 1;
                }
            }
        }
    }
    assert!(n > 100);
}

#[test]
fn drop_currency_odd_cells() {
    let mut seed: u64 = 7;
    let mut rnd = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize
    };
    let choices = [0u8, 60, 127, 128, 200, 255];
    for (w, h) in [(1, 1), (0, 5), (5, 0), (30, 1), (90, 34), (7, 40)] {
        for _ in 0..5 {
            let mut cell = Image::new(Mode::L, w, h, 255);
            for v in cell.data.iter_mut() {
                *v = choices[rnd() % choices.len()];
            }
            let (new, old) = (reader::drop_currency(&cell), old_drop_currency(&cell));
            assert_eq!((new.size(), &new.data), (old.size(), &old.data));
        }
    }
}

#[test]
fn ink_same_as_before() {
    let img = fixture("tab_scoreboard.png").crop(600, 330, 1300, 420);
    for level in [115u8, 120, 140, 150, 160, 185, 200] {
        for scale in [1usize, 2, 3] {
            let mut lut = [0u8; 256];
            for (v, o) in lut.iter_mut().enumerate() {
                *o = if v as u8 >= level { 0 } else { 255 };
            }
            let gray = img.convert(Mode::L).point(&lut);
            let old = gray.resize(gray.width * scale, gray.height * scale, Filter::Lanczos);
            let new = reader::ink(&img, scale, level);
            assert_eq!((new.mode, new.size(), &new.data), (old.mode, old.size(), &old.data));
        }
    }
}

/// Says nothing, but keeps every picture it was given.
#[derive(Default)]
struct RecordingOcr {
    seen: Mutex<Vec<(Mode, (usize, usize), Vec<u8>)>>,
}

impl Ocr for RecordingOcr {
    fn words(&self, image: &Image) -> anyhow::Result<Vec<Word>> {
        self.seen.lock().push((image.mode, image.size(), image.data.clone()));
        Ok(vec![])
    }
}

/// The region frame's capture off a saved whole frame (as capture_valorant(region=) does).
fn grabber<'a>(img: &'a Image, calls: Option<&'a Mutex<Vec<(i64, i64, i64, i64)>>>, covered: bool) -> reader::Grab<'a> {
    Box::new(move |bx: (i64, i64, i64, i64)| {
        if let Some(c) = calls {
            c.lock().push(bx);
        }
        let (part, origin) = if covered { (img.clone(), (0, 0)) } else { (img.crop(bx.0, bx.1, bx.2, bx.3), (bx.0, bx.1)) };
        Some(Captured { image: part, origin, full_width: Some(img.width), full_height: Some(img.height) })
    })
}

/// What one look of the spectate loop reads off a frame.
fn spectate_reading(frame: &Frame, ocr: &dyn Ocr) -> Value {
    let agent = match reader::spectated_agent(frame) {
        Some((a, s)) => json!([a, s]),
        None => json!([null, null]),
    };
    let text = reader::spectated_text(frame, ocr).unwrap();
    let attackers = reader::attacking_side(frame);
    let mut out = json!({"agent": agent, "text": text, "attackers": attackers.map(|s| s.as_str())});
    if attackers.is_some() {
        out["timeout"] = reader::read_timeout(frame, Some(ocr)).unwrap_or(Value::Null);
        out["clock"] = match reader::clock_face(frame) {
            None => Value::Null,
            Some(f) => json!(f.px.iter().map(|v| *v as i64).collect::<Vec<_>>()),
        };
        out["buy"] = json!(reader::buy_phase(frame));
    }
    out["select_header"] = json!(reader::select_header(frame));
    out
}

#[test]
fn region_frame_areas_read_the_same_as_the_whole_frame() {
    let mut all = frames();
    // (and the same at other sizes: a 1440p and a 900p game)
    for (name, img) in all.clone() {
        if name.starts_with("spectate") || name.starts_with("timeout") {
            for (w, h) in [(2560, 1440), (1600, 900)] {
                all.push((format!("{name}@{h}"), img.resize(w, h, Filter::Bilinear)));
            }
        }
    }
    let mut attacked = 0;
    for (name, img) in &all {
        let whole = Frame::new(img.clone());
        for covered in [false, true] {
            reader::reset_timeout_ocr();
            let (a_ocr, b_ocr) = (RecordingOcr::default(), RecordingOcr::default());
            let a = spectate_reading(&whole, &a_ocr);
            reader::reset_timeout_ocr();
            let calls = Mutex::new(vec![]);
            let part = Frame::regions(whole.geom, grabber(img, Some(&calls), covered));
            let b = spectate_reading(&part, &b_ocr);
            assert_eq!(a, b, "{name}");
            assert!(*a_ocr.seen.lock() == *b_ocr.seen.lock(), "{name}: OCR pictures differ");
            assert!(calls.lock().len() <= if covered { 1 } else { 3 }, "{name}");
            attacked += a["attackers"].is_string() as i32;
        }
    }
    assert!(attacked > 5);
}

#[test]
fn region_frame_letterboxed_frame() {
    for name in ["spectate/card_gora46_cypher.webp", "timeout/active_attackers_40s.webp"] {
        let img = fixture(name).resize(1920, 1080, Filter::Bicubic);
        let mut tall = Image::new_rgb(1920, 1200, [0, 0, 0]);
        tall.paste(&img, 0, 60);
        let whole = Frame::new(tall.clone());
        assert_eq!(whole.top, 60);
        let part = Frame::regions(whole.geom, grabber(&tall, None, false));
        assert_eq!(spectate_reading(&whole, &RecordingOcr::default()), spectate_reading(&part, &RecordingOcr::default()));
    }
}

#[test]
fn region_frame_only_the_areas_are_taken() {
    let img = fixture("spectate/card_gora46_cypher.webp");
    let calls = Mutex::new(vec![]);
    let part = Frame::regions(Frame::new(img.clone()).geom, grabber(&img, Some(&calls), false));
    spectate_reading(&part, &RecordingOcr::default());
    let taken: i64 = calls.lock().iter().map(|(x0, y0, x1, y1)| (x1 - x0) * (y1 - y0)).sum();
    assert!((taken as f64) < 0.4 * (img.width * img.height) as f64);
}

#[test]
fn region_frame_window_resized() {
    let img = fixture("spectate/card_gora46_cypher.webp");
    let geom = Frame::new(img.resize(1280, 720, Filter::Bicubic)).geom;
    let part = Frame::regions(geom, grabber(&img, None, false));
    // (the Python raises GeometryChanged; here the frame says so)
    let _ = reader::spectated_agent(&part);
    assert!(part.geometry_changed());
}

#[test]
fn timing_stage_timings_kept() {
    let times = scc_valreader::times();
    times.add("read_frame", 12.0);
    times.time("capture", || ());
    let s = times.summary();
    assert!(s["read_frame"]["count"].as_u64().unwrap() >= 1);
    assert!(s.get("capture").is_some());
    assert!(scc_shared::perf::report(Some("val"), false)["timers"].get("val.reader").is_some());
}

#[test]
fn timing_ocr_counted() {
    let ocr = WindowsOcr::with_recogniser(Box::new(|_| Ok(vec![("7".to_string(), 1.0, 1.0)])));
    let before = scc_valreader::times().stats("ocr").total();
    let img = Image::new(Mode::L, 10, 10, 255);
    let want = vec![("7".to_string(), 1.0, 1.0)];
    assert_eq!(ocr.words(&img).unwrap(), want);
    assert_eq!(ocr.words(&img).unwrap(), want); // (remembered: not read again)
    assert_eq!(scc_valreader::times().stats("ocr").total(), before + 1);
}
