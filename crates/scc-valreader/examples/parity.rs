//! Parity harness, Rust side: reads the frames tools/parity_dump.py read,
//! with the same text-recognition answers (looked up by the pictures' bytes:
//! a picture not in the table is one the Rust reader built differently), and
//! requires identical readings. Also times `read_frame` (build with
//! --release for a fair number).
//!
//!     cargo run --release -p scc-valreader --example parity -- DUMP.json
use scc_valreader::pil::{Image, Mode};
use scc_valreader::reader::{self, Agents, Frame, Side};
use scc_valreader::{glyphbank::GlyphBank, killfeed, ocr::Ocr, ocr::Word, selectreader, timeouts::TimeoutWatch};
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use parking_lot::Mutex;
use scc_valreader::capture;
use scc_valreader::screenreader::{AliveLoop, ScreenReader, SendFn, SpectateLoop};

fn key_of(img: &Image) -> String {
    let mut h = Sha1::new();
    h.update(format!("{}|{}|{}|", img.mode.name(), img.width, img.height).as_bytes());
    h.update(&img.data);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

struct Table {
    answers: HashMap<String, Vec<Word>>,
    missing: AtomicUsize,
    dump_missing: Option<std::path::PathBuf>,
}

impl Ocr for Table {
    fn words(&self, image: &Image) -> anyhow::Result<Vec<Word>> {
        let k = key_of(image);
        match self.answers.get(&k) {
            Some(w) => Ok(w.clone()),
            None => {
                let n = self.missing.fetch_add(1, Ordering::Relaxed);
                if let Some(dir) = &self.dump_missing {
                    let _ = image.save_png(&dir.join(format!("missing-{n}-{}x{}.png", image.width, image.height)));
                }
                Ok(vec![])
            }
        }
    }
}

fn open(path: &str) -> Image {
    Image::open(std::path::Path::new(path)).unwrap_or_else(|e| panic!("{path}: {e}")).convert(Mode::RGB)
}

fn side_s(s: Side) -> &'static str {
    s.as_str()
}

fn seat_json(s: &Option<(Side, i64)>) -> Value {
    match s {
        Some((t, n)) => json!([side_s(*t), n]),
        None => Value::Null,
    }
}

fn kills_json(k: &[killfeed::Kill]) -> Value {
    Value::Array(
        k.iter()
            .map(|k| json!({"killer": seat_json(&k.killer), "victim": seat_json(&k.victim), "weapon": k.weapon, "team_kill": k.team_kill}))
            .collect(),
    )
}

fn face_digest(f: &Option<reader::ClockFace>) -> Value {
    match f {
        None => Value::Null,
        Some(f) => {
            let mut h = Sha1::new();
            for &v in &f.px {
                h.update((v as i16).to_le_bytes());
            }
            json!(h.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>())
        }
    }
}

fn agents_of(up: &Value) -> Agents {
    let mut seats = BTreeMap::new();
    for p in up["players"].as_array().unwrap() {
        if let Some(a) = p.get("agent").and_then(Value::as_str) {
            seats.insert((Side::parse(p["team"].as_str().unwrap()).unwrap(), p["slot"].as_i64().unwrap()), a.to_string());
        }
    }
    seats
}

fn one(img: Image, ocr: &Table) -> Map<String, Value> {
    let mut out = Map::new();
    let frame = Frame::new(img);
    reader::reset_timeout_ocr();
    let up = reader::read_frame(&frame, Some(ocr), &Agents::new(), None).unwrap();
    let frame = Frame::new(frame.image.clone().unwrap());
    let seats = agents_of(&up);
    let attackers = up["match"].get("attackers").and_then(Value::as_str).and_then(Side::parse);
    out.insert("frame".into(), up);
    let bars: Vec<Value> =
        killfeed::find_bars(&frame).iter().map(|b| json!([b.x0, b.y0, b.x1, b.y1, b.killer, b.victim])).collect();
    out.insert("killfeed_bars".into(), Value::Array(bars));
    if let Some(att) = attackers {
        out.insert("killfeed".into(), kills_json(&killfeed::read(&frame, &seats, att)));
    }
    let mut names = selectreader::Names::default();
    let sel = selectreader::read(&frame, Some(ocr), &mut names, None, &[]).unwrap();
    out.insert("select".into(), sel.unwrap_or(Value::Null));
    let open = reader::summary_open(&frame);
    out.insert("summary_open".into(), json!(open));
    if open {
        let rows = reader::read_summary(&frame, ocr, 150).unwrap();
        out.insert("summary".into(), Value::Array(rows.into_iter().map(Value::Object).collect()));
    }
    out.insert("spectated_text".into(), json!(reader::spectated_text(&frame, ocr).unwrap()));
    out.insert(
        "spectated_agent".into(),
        match reader::spectated_agent(&frame) {
            Some((a, s)) => json!([a, s]),
            None => json!([null, null]),
        },
    );
    out.insert("clock".into(), face_digest(&reader::clock_face(&frame)));
    out.insert("history".into(), Value::Array(reader::round_history(&frame)));
    out.insert("scoreboard_open".into(), json!(reader::scoreboard_open(&frame)));
    out.insert("in_match".into(), json!(reader::in_match(&frame, None)));
    out.insert("select_header".into(), json!(reader::select_header(&frame)));
    let (c, w) = reader::timeout_bar(&frame);
    out.insert("timeout_bar".into(), json!([c, w]));
    out
}

fn stamp(path: &str) -> Option<f64> {
    let base = std::path::Path::new(path).file_stem()?.to_str()?;
    base.split_once('-')?.1.parse().ok()
}

fn sequence(paths: &[String], ocr: &Table) -> Vec<Value> {
    let mut known = Agents::new();
    let bank = GlyphBank::new(None);
    let mut names = selectreader::Names::default();
    let mut layout = selectreader::Layout::new();
    let mut watch = reader::ClockWatch::new();
    let mut tw = TimeoutWatch::new();
    let t0 = 1_000_000.0;
    let mut out = vec![];
    for (i, path) in paths.iter().enumerate() {
        let now = t0 + stamp(path).unwrap_or(i as f64 * 1.5);
        scc_valreader::set_clock(Some(now));
        let frame = Frame::new(open(path));
        reader::reset_timeout_ocr();
        let up = reader::read_frame(&frame, Some(ocr), &known, Some(&bank)).unwrap();
        for s in up["seen_agents"].as_array().unwrap() {
            known.insert((Side::parse(s[0].as_str().unwrap()).unwrap(), s[1].as_i64().unwrap()), s[2].as_str().unwrap().into());
        }
        let frame = Frame::new(frame.image.clone().unwrap());
        let known_names: Vec<String> = ["Panda Nate", "lilzahzah", "Gora46"].iter().map(|s| s.to_string()).collect();
        let sel = selectreader::read(&frame, Some(ocr), &mut names, Some(&mut layout), &known_names).unwrap();
        let m = &up["match"];
        let timeout = m.get("timeout").filter(|v| scc_valreader::truthy(v));
        let paused = watch.see(reader::clock_face(&frame), Some(now), timeout.is_some(), m.get("phase").and_then(Value::as_str) == Some("buy"));
        if let Some(att) = m.get("attackers").and_then(Value::as_str) {
            tw.step(m.get("timeout").filter(|v| !v.is_null()), Some(att), Some(now));
        }
        tw.check(Some(now));
        out.push(json!({"frame": up, "select": sel, "paused": paused, "timeout_live": tw.live(), "known": known.len()}));
    }
    scc_valreader::set_clock(None);
    out
}

/// A recording through the whole ScreenReader (see tools/parity_dump.py's reader_run).
fn reader_run(paths: &[String], ocr: Arc<Table>, spectate: bool) -> Vec<Value> {
    let tmp = tempfile::tempdir().unwrap();
    let sent: Arc<Mutex<Vec<Value>>> = Arc::default();
    let s2 = sent.clone();
    let send: SendFn = Arc::new(move |u: Value| {
        s2.lock().push(u);
        Ok(Value::Null)
    });
    let t0 = 2_000_000.0;
    scc_valreader::set_clock(Some(t0));
    let sr = ScreenReader::with_ocr(send, tmp.path(), Some(ocr as Arc<dyn Ocr>));
    let mut alive = AliveLoop::default();
    let mut spect = SpectateLoop::new();
    sr.mark_spectate(spectate);
    let mut steps = vec![];
    for (i, path) in paths.iter().enumerate() {
        let img = Arc::new(open(path));
        let shown = img.clone();
        capture::set_source(Some(Arc::new(move |top, region| Ok(capture::window_capture(&shown, top, region)))));
        reader::reset_timeout_ocr();
        sent.lock().clear();
        let mut t = t0 + stamp(path).unwrap_or(i as f64 * 0.5);
        scc_valreader::set_clock(Some(t));
        let got = capture::capture_valorant(Some(ScreenReader::ALIVE_TOP), None);
        if let Err(e) = sr.alive_look(&mut alive, got) {
            println!("alive look failed: {e}");
        }
        if spectate {
            t += 0.02;
            scc_valreader::set_clock(Some(t));
            while sr.spectate_look(&mut spect).is_none() {}
        }
        scc_valreader::set_clock(Some(t + 0.05));
        let status = match sr.look() {
            Ok(None) => "reading".to_string(),
            Ok(Some(r)) => r,
            Err(e) => format!("Screen read failed: {e}"),
        };
        *sr.status.lock() = status.clone();
        let detail = sr.main.lock().detail.clone();
        let spectate_status = sr.spectate_status.lock().clone();
        steps.push(json!({"sent": std::mem::take(&mut *sent.lock()), "status": status, "detail": detail, "spectate_status": spectate_status}));
    }
    sr.mark_enabled(true);
    let mut seats = vec![];
    for side in [Side::Left, Side::Right] {
        for slot in 1..=5 {
            let seat = (side, slot);
            let m = sr.main.lock();
            seats.push(json!([
                side.as_str(),
                slot,
                m.names.name(seat),
                m.names.locked(seat),
                sr.agents.lock().get(&seat),
                sr.kda().values(seat).map(|(k, d, a)| json!([k, d, a]))
            ]));
        }
    }
    steps.push(json!({"info": sr.info(), "seats": seats}));
    capture::set_source(None);
    scc_valreader::set_clock(None);
    steps
}

fn diff(path: &str, want: &Value, got: &Value, out: &mut Vec<String>) {
    if want == got {
        return;
    }
    match (want, got) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in a {
                diff(&format!("{path}.{k}"), v, b.get(k).unwrap_or(&json!("<missing>")), out);
            }
            for k in b.keys().filter(|k| !a.contains_key(*k)) {
                out.push(format!("{path}.{k}: extra {}", b[k]));
            }
            let (ka, kb): (Vec<_>, Vec<_>) = (a.keys().collect(), b.keys().collect());
            if out.is_empty() && ka != kb {
                out.push(format!("{path}: key order {ka:?} != {kb:?}"));
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                diff(&format!("{path}[{i}]"), x, y, out);
            }
        }
        _ => out.push(format!("{path}: python {want} rust {got}")),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dump: Value = serde_json::from_str(&std::fs::read_to_string(&args[0]).unwrap()).unwrap();
    let answers: HashMap<String, Vec<Word>> = dump["ocr"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| {
            let words = v
                .as_array()
                .unwrap()
                .iter()
                .map(|w| (w[0].as_str().unwrap().to_string(), w[1].as_f64().unwrap(), w[2].as_f64().unwrap()))
                .collect();
            (k.clone(), words)
        })
        .collect();
    let table = Arc::new(Table { answers, missing: AtomicUsize::new(0), dump_missing: std::env::var_os("PARITY_MISSING").map(Into::into) });
    let (mut bad, mut n) = (0usize, 0usize);
    let limit: usize = std::env::var("PARITY_SHOW").ok().and_then(|s| s.parse().ok()).unwrap_or(8);
    let mut report = |what: &str, want: &Value, got: &Value| {
        n += 1;
        let mut d = vec![];
        diff("", want, got, &mut d);
        if !d.is_empty() {
            bad += 1;
            if bad <= limit {
                println!("DIFF {what}:");
                for l in d.iter().take(12) {
                    println!("    {l}");
                }
            }
        }
    };
    let mut times = vec![];
    let mut decode_bad = 0;
    for f in dump["frames"].as_array().unwrap() {
        let path = f["path"].as_str().unwrap();
        let img = open(path);
        if f.get("pixels").and_then(Value::as_str).is_some_and(|p| p != key_of(&img)) {
            decode_bad += 1;
            println!("DECODE differs from Pillow: {path}");
        }
        let got = one(img.clone(), &table);
        let want = f["out"].as_object().unwrap();
        for (k, v) in want {
            report(&format!("{path} {k}"), v, got.get(k).unwrap_or(&json!("<missing>")));
        }
        for k in got.keys().filter(|k| !want.contains_key(*k)) {
            report(&format!("{path} {k}"), &json!("<missing>"), &got[k]);
        }
        // (the best of three, as the Python side; one thread, so the wall
        // clock is the CPU time)
        let mut best = f64::INFINITY;
        for _ in 0..3 {
            reader::reset_timeout_ocr();
            let t = std::time::Instant::now();
            let frame = Frame::new(img.clone());
            let _ = reader::read_frame(&frame, Some(&*table), &Agents::new(), None);
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        times.push(best);
    }
    for s in dump["sequences"].as_array().unwrap() {
        let paths: Vec<String> = s["paths"].as_array().unwrap().iter().map(|p| p.as_str().unwrap().to_string()).collect();
        let got = sequence(&paths, &table);
        for (i, (w, g)) in s["steps"].as_array().unwrap().iter().zip(&got).enumerate() {
            report(&format!("{} step {i} ({})", s["name"].as_str().unwrap(), paths[i]), w, g);
        }
    }
    for s in dump.get("reader_runs").and_then(Value::as_array).into_iter().flatten() {
        let paths: Vec<String> = s["paths"].as_array().unwrap().iter().map(|p| p.as_str().unwrap().to_string()).collect();
        let spectate = s.get("spectate").and_then(Value::as_bool).unwrap_or(false);
        let got = reader_run(&paths, table.clone(), spectate);
        for (i, (w, g)) in s["steps"].as_array().unwrap().iter().zip(&got).enumerate() {
            let at = paths.get(i).map(String::as_str).unwrap_or("end");
            report(&format!("{} reader{} step {i} ({at})", s["name"].as_str().unwrap(), if spectate { "+spectate" } else { "" }), w, g);
        }
    }
    let mut py: Vec<f64> =
        dump["timing_ms"]["read_frame"].as_array().map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
    let med = |v: &mut Vec<f64>| {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        if v.is_empty() {
            0.0
        } else {
            v[v.len() / 2]
        }
    };
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    let mut pyc: Vec<f64> =
        dump["timing_ms"]["read_frame_cpu"].as_array().map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
    let (pm, rm, pcm) = (mean(&py), mean(&times), mean(&pyc));
    println!(
        "{n} readings compared, {bad} differ; {} OCR pictures not in the table; {decode_bad} frames decoded differently",
        table.missing.load(Ordering::Relaxed)
    );
    println!(
        "read_frame per frame: Python median {:.2} ms (mean {pm:.2}), Rust median {:.2} ms (mean {rm:.2}) over {} frames",
        med(&mut py),
        med(&mut times),
        times.len()
    );
    if !pyc.is_empty() {
        println!("read_frame CPU per frame: Python median {:.2} ms (mean {pcm:.2}), Rust as above (one thread)", med(&mut pyc));
    }
    if bad > 0 || table.missing.load(Ordering::Relaxed) > 0 {
        std::process::exit(1);
    }
}
