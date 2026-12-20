//! Reader parity with the Python: reads the frames tools/parity_dump.py
//! wrote (and what the Python read off them) and reads them again here.
//!
//!     python crates/scc-smashhud/tools/parity_dump.py /tmp/smash-parity 40
//!     cargo run --release -p scc-smashhud --example parity -- /tmp/smash-parity

use scc_capture::RgbImage;
use scc_smashhud::crews::CrewTracker;
use scc_smashhud::stocks::StockRow;
use serde_json::Value;
use std::path::Path;

/// A 1920x1080 frame, black but for the boxes' areas saved by parity_dump.py.
pub fn frame(dir: &Path, file: &str, places: &Value) -> RgbImage {
    let png = image::open(dir.join(file)).expect("frame").to_rgb8();
    let mut img = RgbImage::black(1920, 1080);
    for p in places.as_array().unwrap() {
        let v: Vec<usize> = p.as_array().unwrap().iter().map(|n| n.as_u64().unwrap() as usize).collect();
        let (x, y, w, h, at) = (v[0], v[1], v[2], v[3], v[4]);
        for r in 0..h {
            for c in 0..w {
                let s = png.get_pixel(c as u32, (at + r) as u32).0;
                let o = ((y + r) * 1920 + x + c) * 3;
                img.rgb[o..o + 3].copy_from_slice(&s);
            }
        }
    }
    img
}

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| "/tmp/smash-parity".into());
    let dir = Path::new(&dir);
    let all: Value = serde_json::from_slice(&std::fs::read(dir.join("parity.json")).expect("parity.json")).unwrap();
    let (mut compared, mut different) = (0usize, 0usize);
    for (k, case) in all["cases"].as_array().unwrap().iter().enumerate() {
        let count = case["count"].as_u64().unwrap() as usize;
        let boxes: Vec<[f64; 4]> = case["boxes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| {
                let v: Vec<f64> = b.as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
                [v[0], v[1], v[2], v[3]]
            })
            .collect();
        let mut rows = [StockRow::new(count), StockRow::new(count)];
        let mut tracker = CrewTracker::new(count as i64);
        for f in case["frames"].as_array().unwrap() {
            let img = frame(dir, f["file"].as_str().unwrap(), &f["places"]);
            let got = [rows[0].read(&img, Some(&boxes[0])), rows[1].read(&img, Some(&boxes[1]))];
            let counts = [got[0].map(|n| n as i64), got[1].map(|n| n as i64)];
            let chars = [Some(rows[0].character), Some(rows[1].character)];
            let events = tracker.feed(f["t"].as_f64().unwrap(), counts, chars);
            let mine = serde_json::json!({
                "counts": counts, "characters": [rows[0].character, rows[1].character],
                "events": events.iter().map(|e| e.to_json()).collect::<Vec<_>>(),
            });
            let theirs = serde_json::json!({"counts": f["counts"], "characters": f["characters"], "events": f["events"]});
            compared += 1;
            if mine != theirs {
                different += 1;
                if different <= 20 {
                    println!("scenario {} {}: python {} rust {}", k, f["file"], theirs, mine);
                }
            }
        }
    }
    println!("{} frames compared, {} different", compared, different);
    if different > 0 {
        std::process::exit(1);
    }
}
