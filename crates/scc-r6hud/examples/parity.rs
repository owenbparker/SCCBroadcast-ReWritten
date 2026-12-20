//! Parity harness, Rust side: reads the frames tools/parity_dump.py read,
//! with the same text-recognition answers, and requires identical readings:
//! the reference scaling, each spectator HUD box's ink picture (looked up by
//! its bytes: a picture not in the table is one the Rust reader built
//! differently), the reader's reading of each frame under four settings and
//! over the whole sequence (the score keepers, the spectated candidate, the
//! scores passed on), and the post-game scoreboard (scoreboard.read_screen
//! with ocrtable, its answers replayed in the order they were asked for: the
//! same number of questions, the same results and the same debug lines).
//!
//!     /home/user/pyenv/bin/python tools/parity_dump.py /tmp/r6parity
//!     cargo run -p scc-r6hud --example parity -- /tmp/r6parity
use parking_lot::Mutex;
use scc_r6hud::capture::to_reference;
use scc_r6hud::config::defaults;
use scc_r6hud::names::ink3;
use scc_r6hud::reader::Reader;
use scc_r6hud::scoreboard;
use scc_shared::ocrtable;
use scc_valreader::ocr::{Ocr, Word};
use scc_valreader::pil::Image;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn key_of(img: &Image) -> String {
    let mut h = Sha1::new();
    h.update(format!("{}|{}|{}|", img.mode.name(), img.width, img.height).as_bytes());
    h.update(&img.data);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn gray_key(img: &image::GrayImage) -> String {
    let mut h = Sha1::new();
    h.update(format!("L|{}|{}|", img.width(), img.height()).as_bytes());
    h.update(img.as_raw());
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

fn strip(v: &Value) -> Value {
    match v {
        Value::Object(o) => Value::Object(o.iter().filter(|(k, _)| !["at", "age"].contains(&k.as_str())).map(|(k, x)| (k.clone(), strip(x))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(strip).collect()),
        other => other.clone(),
    }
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
            format!("{path}: Python {} != Rust {}", &sa[..sa.len().min(400)], &sb[..sb.len().min(400)])
        }
    }
}

fn r_variant(name: &str) -> Value {
    let mut r = defaults()["reader"].clone();
    match name {
        "default" => {}
        "no-names" => r["names"] = json!(false),
        "no-scores" => r["scores"] = json!(false),
        "timer-off" => r["timer"]["enabled"] = json!(false),
        other => panic!("unknown reader variant {other}"),
    }
    r
}

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).expect("the dump folder"));
    let dump: Value = serde_json::from_slice(&std::fs::read(dir.join("dump.json")).unwrap()).unwrap();
    let web = scc_r6hud::config::Dirs::default_dirs().web;
    scoreboard::set_font(&web);
    let mut answers = HashMap::new();
    for (k, ws) in dump["hud_answers"].as_object().unwrap() {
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
    let log = scc_core::log::get("parity");
    let cfg = defaults();

    // The spectator HUD.
    let seq_reader = Reader::with_ocr(log.clone(), Some(table.clone()));
    let scored: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    {
        let scored = scored.clone();
        *seq_reader.on_score.lock() = Some(Box::new(move |a, b| scored.lock().push(json!([a, b]))));
    }
    let t0 = std::time::Instant::now();
    let mut n_hud = 0;
    for rec in dump["hud"].as_array().unwrap() {
        n_hud += 1;
        let label = rec["label"].as_str().unwrap();
        let raw = Image::open(&dir.join("frames").join(rec["file"].as_str().unwrap())).unwrap();
        let frame = to_reference(&raw);
        report(&format!("{label} to_reference"), key_of(&frame) == rec["ref"], String::new());
        for (k, want) in rec["boxes"].as_object().unwrap() {
            let b = &cfg["reader"][k];
            let n = |f: &str| b[f].as_i64().unwrap();
            let cell = scc_r6hud::detect::crop(&frame, n("x"), n("y"), n("w"), n("h"));
            report(&format!("{label} {k} ink"), key_of(&ink3(&cell)) == *want, String::new());
        }
        for (v, want) in rec["reads"].as_object().unwrap() {
            let one = Reader::with_ocr(log.clone(), Some(table.clone()));
            let got = match one.read(&frame, &r_variant(v), table.as_ref()) {
                Ok(()) => strip(&one.info()),
                Err(e) => json!(e.repr()),
            };
            report(&format!("{label} read {v}"), same(want, &got), first_diff(want, &got, v));
        }
        seq_reader.read(&frame, &cfg["reader"], table.as_ref()).unwrap();
        let mut got = strip(&seq_reader.info());
        let (cand, keepers, timer) = seq_reader.working();
        got["timer"] = json!(timer);
        got["spec_cand"] = json!(cand);
        got["keepers"] = json!(keepers);
        got["scored"] = json!(*scored.lock());
        report(&format!("{label} sequence"), same(&rec["seq"], &got), first_diff(&rec["seq"], &got, "seq"));
    }
    let per_hud = t0.elapsed().as_secs_f64() / n_hud.max(1) as f64;
    let missing = table.missing.lock().clone();
    report("HUD pictures all found in the answers", missing.is_empty(), format!("{} missing: {:?}", missing.len(), &missing[..missing.len().min(5)]));

    // The post-game scoreboard: the answers replayed in order.
    let calls: Arc<Vec<Value>> = Arc::new(dump["board_calls"].as_array().unwrap().clone());
    let at = Arc::new(AtomicUsize::new(0));
    let sizes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec![]));
    {
        let (calls, at, sizes) = (calls.clone(), at.clone(), sizes.clone());
        ocrtable::set_recogniser(Some(Arc::new(move |img: &image::GrayImage| {
            let i = at.fetch_add(1, Ordering::SeqCst);
            let Some(c) = calls.get(i) else { return Ok(vec![]) };
            let (w, h) = (c["size"][0].as_u64().unwrap() as u32, c["size"][1].as_u64().unwrap() as u32);
            if (w, h) != img.dimensions() {
                sizes.lock().push(format!("#{i} {}: Python {w}x{h}, Rust {}x{}", c["asker"], img.width(), img.height()));
            }
            Ok(c["words"].as_array().unwrap().iter().map(|w| {
                (w[0].as_str().unwrap().to_string(), w[1].as_f64().unwrap(), w[2].as_f64().unwrap(), w[3].as_f64().unwrap(), w[4].as_f64().unwrap())
            }).collect())
        })));
    }
    let t1 = std::time::Instant::now();
    let mut n_board = 0;
    for rec in dump["board"].as_array().unwrap() {
        let label = rec["label"].as_str().unwrap();
        let raw = Image::open(&dir.join("frames").join(rec["file"].as_str().unwrap())).unwrap();
        let frame = to_reference(&raw);
        let grey = ocrtable::to_gray(&frame.rgb_pixels(), frame.width as u32, frame.height as u32);
        report(&format!("{label} to_reference"), key_of(&frame) == rec["ref"], String::new());
        let _ = gray_key;
        for (oname, want) in rec["reads"].as_object().unwrap() {
            n_board += 1;
            let order = if oname == "default" { scoreboard::order_of(&json!("")) } else { scoreboard::order_of(&json!("score,kills,deaths,assists")) };
            let start = want["calls"][0].as_u64().unwrap() as usize;
            let end = want["calls"][1].as_u64().unwrap() as usize;
            at.store(start, Ordering::SeqCst);
            ocrtable::debug_take();
            let res = match scoreboard::read_screen(&grey, &order) {
                Ok(v) => v,
                Err(e) => json!(e),
            };
            let asked = at.load(Ordering::SeqCst);
            let debug = json!(ocrtable::debug_take());
            report(&format!("{label} {oname} questions"), asked == end, format!("Python asked {} times, Rust {}", end - start, asked - start));
            report(&format!("{label} {oname} result"), same(&want["result"], &res), first_diff(&want["result"], &res, "result"));
            report(&format!("{label} {oname} debug"), same(&want["debug"], &debug), first_diff(&want["debug"], &debug, "debug"));
        }
    }
    let per_board = t1.elapsed().as_secs_f64() / n_board.max(1) as f64;
    ocrtable::set_recogniser(None);
    let sizes = sizes.lock();
    println!("{checked} checks, {bad} different; HUD {:.1} ms a frame, scoreboard {:.1} ms a read", per_hud * 1000.0, per_board * 1000.0);
    println!("{} of {} scoreboard pictures a different size than Pillow's (the made-up lines' font)", sizes.len(), calls.len());
    for s in sizes.iter().take(5) {
        println!("  {s}");
    }
    if bad > 0 {
        std::process::exit(1);
    }
}
