//! Parity harness, Rust side: reads the frames tools/parity_dump.py read,
//! with the same text-recognition answers (looked up by the pictures' bytes:
//! a picture not in the table is one the Rust reader built differently),
//! and requires identical readings: the HUD detector, the spectated rows,
//! the name cells, the end-of-game scoreboard (each frame, and the voting
//! reader over a sequence), the game flow's score reads, digit book and
//! tracker, the reference scaling and the demo's blurred frame.
//!
//!     /home/user/pyenv/bin/python tools/parity_dump.py /tmp/parity
//!     cargo run -p scc-codhud --example parity -- /tmp/parity
use parking_lot::Mutex;
use scc_codhud::capture::{smooth_reference, to_reference};
use scc_codhud::config::defaults;
use scc_codhud::names::OcrRef;
use scc_codhud::postgame::{Names, PostgameReader};
use scc_codhud::{demo, detect, gameflow, names, postgame};
use scc_core::log::Log;
use scc_valreader::ocr::{Ocr, Word};
use scc_valreader::pil::Image;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn key_of(img: &Image) -> String {
    let mut h = Sha1::new();
    h.update(format!("{}|{}|{}|", img.mode.name(), img.width, img.height).as_bytes());
    h.update(&img.data);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

struct Table {
    answers: HashMap<String, Vec<Word>>,
    missing: Mutex<Vec<String>>,
}

impl Ocr for Table {
    fn words(&self, image: &Image) -> anyhow::Result<Vec<Word>> {
        let k = key_of(image);
        match self.answers.get(&k) {
            Some(w) => Ok(w.clone()),
            None => {
                self.missing.lock().push(format!("{}x{} {}", image.width, image.height, k));
                Ok(vec![])
            }
        }
    }
}

struct FakeNames(OcrRef);

impl Names for FakeNames {
    fn ocr(&self) -> Option<OcrRef> {
        Some(self.0.clone())
    }
    fn live(&self) -> Vec<String> {
        ["Shotzzy", "Dashy", "", "Kenny", "Scrap", "", "aBeZy", "Cellium"].iter().map(|s| s.to_string()).collect()
    }
}

fn bits(m: &[bool]) -> String {
    m.iter().map(|b| if *b { '1' } else { '0' }).collect()
}

fn strip(v: &Value) -> Value {
    match v {
        Value::Object(o) => Value::Object(o.iter().filter(|(k, _)| !["at", "age", "clock"].contains(&k.as_str())).map(|(k, x)| (k.clone(), strip(x))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(strip).collect()),
        Value::String(t) => Value::String(no_time(t)),
        other => other.clone(),
    }
}

/// A status's wall-clock time ("at 07:27") as "at HH:MM": the two runs
/// happen minutes apart.
fn no_time(t: &str) -> String {
    let b = t.as_bytes();
    let mut out = String::with_capacity(t.len());
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"at ") && b.len() >= i + 8 && b[i + 3].is_ascii_digit() && b[i + 4].is_ascii_digit() && b[i + 5] == b':' && b[i + 6].is_ascii_digit() && b[i + 7].is_ascii_digit() {
            out.push_str("at HH:MM");
            i += 8;
        } else {
            let c = t[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

/// JSON equal, ints and floats compared by value.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, p)| y.get(k).is_some_and(|q| same(p, q))),
        _ => a == b,
    }
}

fn first_diff(a: &Value, b: &Value, path: &str) -> String {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (k, p) in x {
                match y.get(k) {
                    Some(q) if !same(p, q) => return first_diff(p, q, &format!("{path}.{k}")),
                    None => return format!("{path}.{k}: only in Python"),
                    _ => {}
                }
            }
            for k in y.keys() {
                if !x.contains_key(k) {
                    return format!("{path}.{k}: only in Rust");
                }
            }
            format!("{path}: ?")
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                if !same(p, q) {
                    return first_diff(p, q, &format!("{path}.{i}"));
                }
            }
            format!("{path}: ?")
        }
        _ => {
            let (sa, sb) = (a.to_string(), b.to_string());
            format!("{path}: Python {} != Rust {}", &sa[..sa.len().min(300)], &sb[..sb.len().min(300)])
        }
    }
}

fn err_repr(e: &scc_codhud::py::PyErr) -> Value {
    json!(e.repr())
}

fn readings(frame: &Image, smooth: &Image, ocr: &Table, book: &mut gameflow::DigitBook) -> Value {
    let cfg = defaults();
    let mut r = serde_json::Map::new();
    r.insert(
        "hud".into(),
        match detect::hud_reading(frame, &cfg) {
            Ok((st, c)) => json!([st, c]),
            Err(e) => err_repr(&e),
        },
    );
    r.insert("spectated".into(), json!(detect::spectated(frame, &cfg).unwrap()));
    let mut cells = Vec::new();
    let boxes: Vec<Value> = cfg["names"]["rows"].as_array().unwrap().iter().cloned().chain(std::iter::once(cfg["names"]["card"].clone())).collect();
    for b in &boxes {
        let cell = detect::crop_box(frame, b).unwrap();
        cells.push(json!([key_of(&names::ink(&cell, 3, 90.0)), names::read_cell(frame, b, ocr).unwrap()]));
    }
    r.insert("names".into(), Value::Array(cells));
    for (label, f) in [("pg", smooth), ("pg_nearest", frame)] {
        r.insert(format!("{label}_lines"), json!(postgame::find_lines(f)));
        r.insert(format!("{label}_is"), json!(postgame::is_postgame(Some(f))));
        r.insert(
            format!("{label}_scan"),
            match postgame::scan(f, Some(ocr), true) {
                Ok(v) => v.unwrap_or(Value::Null),
                Err(e) => err_repr(&e),
            },
        );
        r.insert(
            format!("{label}_numbers"),
            match postgame::scan(f, None, true) {
                Ok(v) => v.unwrap_or(Value::Null),
                Err(e) => err_repr(&e),
            },
        );
        r.insert(
            format!("{label}_read"),
            match postgame::read(f, Some(ocr)) {
                Ok(v) => v.unwrap_or(Value::Null),
                Err(e) => json!(format!("error: {}", e)),
            },
        );
    }
    let mut g = serde_json::Map::new();
    for s in ["left", "right", "banner"] {
        let b = gameflow::region(s);
        let cell = detect::crop(frame, b[0], b[1], b[2], b[3]);
        g.insert(format!("{s}_ink"), gameflow::score_ink(&cell).map_or(Value::Null, |i| json!(key_of(&i))));
        g.insert(format!("{s}_glyphs"), json!(gameflow::glyphs(&cell).iter().map(|m| bits(m)).collect::<Vec<_>>()));
        if s != "banner" {
            g.insert(
                s.into(),
                match gameflow::read_score(&cell, ocr, None, s, book) {
                    Ok(v) => json!(v),
                    Err(e) => err_repr(&e),
                },
            );
        } else {
            g.insert("banner_mask".into(), json!(gameflow::banner_mask(&cell).iter().filter(|b| **b).count()));
            g.insert("starting".into(), json!(gameflow::says_starting(&cell, ocr).unwrap()));
        }
    }
    r.insert("gameflow".into(), Value::Object(g));
    Value::Object(r)
}

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).expect("the dump folder"));
    let web = Path::new("/home/user/sccbroadcastengine/apps/codhud/web");
    let dump: Value = serde_json::from_slice(&std::fs::read(dir.join("dump.json")).unwrap()).unwrap();
    let mut answers = HashMap::new();
    for (k, ws) in dump["answers"].as_object().unwrap() {
        let words: Vec<Word> = ws.as_array().unwrap().iter().map(|w| (w[0].as_str().unwrap().to_string(), w[1].as_f64().unwrap(), w[2].as_f64().unwrap())).collect();
        answers.insert(k.clone(), words);
    }
    let table = Arc::new(Table { answers, missing: Mutex::new(vec![]) });
    let mut bad = 0usize;
    let mut checked = 0usize;
    let mut report = |what: &str, ok: bool, detail: String| {
        checked += 1;
        if !ok {
            bad += 1;
            println!("DIFFERENT {what}: {detail}");
        }
    };
    let mut book = gameflow::DigitBook::new(&web.join("assets").join("gameflow-digits.json"), None);
    // (an empty book, as the dump's DigitBook(None) after the shipped digits)
    let mut frames = Vec::new();
    let t0 = std::time::Instant::now();
    for rec in dump["frames"].as_array().unwrap() {
        let label = rec["label"].as_str().unwrap();
        let raw = Image::open(&dir.join("frames").join(rec["file"].as_str().unwrap())).unwrap();
        let frame = to_reference(&raw);
        let smooth = smooth_reference(&raw);
        report(&format!("{label} to_reference"), key_of(&frame) == rec["ref"], String::new());
        report(&format!("{label} smooth_reference"), key_of(&smooth) == rec["smooth"], String::new());
        let got = readings(&frame, &smooth, &table, &mut book);
        let want = &rec["readings"];
        for (k, w) in want.as_object().unwrap() {
            let g = &got[k];
            report(&format!("{label} {k}"), same(w, g), first_diff(w, g, k));
        }
        frames.push((label.to_string(), Arc::new(frame), Arc::new(smooth)));
    }
    let per = t0.elapsed().as_secs_f64() / frames.len().max(1) as f64;
    let want_book = &dump["book"];
    let got_book: serde_json::Map<String, Value> = book.entries().into_iter().map(|(d, ms)| (d, json!(ms.iter().map(|m| bits(m)).collect::<Vec<_>>()))).collect();
    let got_book = Value::Object(got_book);
    report("digit book", same(want_book, &got_book), first_diff(want_book, &got_book, "book"));

    let mut sd = demo::ScreenshotDemo::new(web);
    let (_, hidden) = sd.frames().unwrap();
    report("demo hidden frame (GaussianBlur 12)", key_of(&hidden) == dump["demo_hidden"], String::new());

    // The post-game reader over the sequence.
    let log = Arc::new(Log::new("parity"));
    let reader = PostgameReader::new(None, log.clone());
    let fake = FakeNames(table.clone());
    let mut cfg = defaults();
    cfg["match"]["left"]["name"] = json!("OpTic Texas");
    cfg["match"]["right"]["name"] = json!("Atlanta FaZe");
    let by_label: HashMap<&str, &(String, Arc<Image>, Arc<Image>)> = frames.iter().map(|f| (f.0.as_str(), f)).collect();
    for step in dump["postgame_seq"].as_array().unwrap() {
        let label = step["label"].as_str().unwrap();
        let f = by_label[label];
        let t = step["t"].as_f64().unwrap();
        let err = match reader.look(&f.2, &cfg["match"], &fake, t) {
            Ok(()) => Value::Null,
            Err(e) => json!(e.repr()),
        };
        let got = json!({"label": label, "t": t, "error": err, "info": strip(&reader.info())});
        let want = strip(step);
        report(&format!("postgame look {label} @{t}"), same(&want, &got), first_diff(&want, &got, "step"));
    }

    // The game flow reader over every frame.
    let gf = gameflow::GameFlowReader::new(web, None, log.clone());
    let ocr: OcrRef = table.clone();
    for step in dump["gameflow_seq"].as_array().unwrap() {
        let label = step["label"].as_str().unwrap();
        let f = by_label[label];
        let t = step["t"].as_f64().unwrap();
        let hud = detect::hud_reading(&f.1, &defaults()).unwrap().0;
        let err = match gf.look(&f.1, hud, &ocr, &json!({}), t) {
            Ok(()) => Value::Null,
            Err(e) => json!(e.repr()),
        };
        let got = json!({"label": label, "t": t, "hud": hud, "error": err, "info": strip(&gf.info()), "summary": strip(&gf.summary())});
        report(&format!("gameflow look {label} @{t}"), same(&strip(step), &got), first_diff(&strip(step), &got, "step"));
    }
    let missing = table.missing.lock().clone();
    for m in missing.iter().take(20) {
        println!("text recognition asked about a picture the Python reader never made: {m}");
    }
    println!(
        "{} frames, {} checks, {} different, {} unknown pictures; {:.1} ms a frame (all readers, debug build unless --release)",
        frames.len(),
        checked,
        bad,
        missing.len(),
        per * 1000.0
    );
    if bad > 0 || !missing.is_empty() {
        std::process::exit(1);
    }
}
