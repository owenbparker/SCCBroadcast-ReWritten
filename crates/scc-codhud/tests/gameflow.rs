//! apps/codhud/tests/test_gameflow.py: Game Flow (Hardpoint / Hijack), the
//! score over time off the score box.

mod common;

use parking_lot::Mutex;
use scc_codhud::gameflow::{self, hardpoint_summary, read_score, simulate_hardpoint, simulate_hijack, Data, DigitBook, ScoreCache, ScoreFilter, SimStep, Tracker};
use scc_valreader::ocr::{Ocr, Word};
use scc_valreader::pil::Image;
use serde_json::{json, Value};

fn play(tr: &mut Tracker, steps: &[SimStep]) -> Value {
    for &(t, l, r, b) in steps {
        tr.step(t, l, r, b);
    }
    tr.summary()
}

/// Reads back what it's told (and counts the calls).
struct FakeOcr {
    text: String,
    calls: Mutex<usize>,
    /// nothing the first time, then "77" (the lone digit read twice)
    twice: bool,
}

impl FakeOcr {
    fn new(text: &str) -> FakeOcr {
        FakeOcr { text: text.into(), calls: Mutex::new(0), twice: false }
    }
}

impl Ocr for FakeOcr {
    fn words(&self, _image: &Image) -> anyhow::Result<Vec<Word>> {
        let mut c = self.calls.lock();
        *c += 1;
        if self.twice {
            return Ok(if *c == 1 { vec![] } else { vec![("77".into(), 10.0, 10.0)] });
        }
        Ok(if self.text.is_empty() { vec![] } else { vec![(self.text.clone(), 10.0, 10.0)] })
    }
}

fn book() -> DigitBook {
    DigitBook::new(&common::web().join("assets").join("gameflow-digits.json"), None)
}

// --- ScoreFilterTests ---------------------------------------------------------------

#[test]
fn only_goes_up_and_drops_misreads() {
    let mut f = ScoreFilter::default();
    assert_eq!(f.update(1.0, (Some(1), Some(0))), (1, 0));
    assert_eq!(f.update(1.5, (Some(0), Some(0))), (1, 0)); // lower: a misread
    assert_eq!(f.update(2.0, (Some(2), Some(0))), (2, 0));
    assert_eq!(f.update(2.5, (Some(200), Some(0))), (2, 0)); // wild
    assert_eq!(f.update(3.0, (Some(17), Some(0))), (2, 0)); // a jump: once isn't enough
    assert_eq!(f.update(3.5, (Some(17), Some(0))), (17, 0)); // read the same twice: taken
}

// --- HardpointTests -----------------------------------------------------------------

#[test]
fn hardpoint_a_whole_game() {
    let mut tr = Tracker::new("auto", Some(5), "Reactor U92", 1);
    let s = play(&mut tr, &simulate_hardpoint(4));
    assert_eq!(tr.state, "final");
    assert_eq!(s["mode"], "hardpoint");
    assert_eq!(s["state"], "final");
    let score: Vec<i64> = s["score"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect();
    assert_eq!(*score.iter().max().unwrap(), 250); // (the winning point vanished: still counted)
    let marks = s["marks"].as_array().unwrap();
    assert_eq!(marks[0], json!([0, 0]));
    assert_eq!(marks.last().unwrap(), &s["score"]);
    let per_hill = s["per_hill"].as_array().unwrap();
    assert_eq!(per_hill.len(), 5);
    // every point is on some hill
    for i in 0..2 {
        assert_eq!(per_hill.iter().map(|p| p[i].as_i64().unwrap()).sum::<i64>(), score[i]);
    }
    assert_eq!(s["labels"].as_array().unwrap()[..6], [json!("P1"), json!("P2"), json!("P3"), json!("P4"), json!("P5"), json!("P1")]);
}

#[test]
fn hills_by_map() {
    let d = Data {
        times: vec![0.0, 30.0, 60.0, 90.0, 120.0, 150.0, 180.0, 210.0, 240.0, 270.0, 300.0, 330.0, 360.0, 390.0, 400.0],
        left: vec![0, 30, 60, 60, 60, 70, 80, 80, 80, 80, 80, 80, 80, 90, 100],
        right: vec![0, 0, 0, 30, 60, 60, 60, 90, 120, 150, 180, 210, 240, 240, 240],
        half: vec![],
    };
    let s = hardpoint_summary(&d, 6, false);
    assert_eq!(s["marks"], json!([[0, 0], [60, 0], [60, 60], [80, 60], [80, 120], [80, 180], [80, 240], [100, 240]]));
    assert_eq!(s["labels"], json!(["P1", "P2", "P3", "P4", "P5", "P6", "P1"]));
    assert_eq!(s["per_hill"][0], json!([80, 0])); // P1 twice: 60 + 20
    assert_eq!(s["hill_now"], "P1");
}

#[test]
fn joining_late_starts_when_the_scores_climb() {
    let mut tr = Tracker::new("hardpoint", None, "", 1);
    let mut t = 0.0;
    for k in 0..6 {
        t += 1.0;
        tr.step(t, Some(40 + k), Some(50), Some(false));
    }
    assert_eq!(tr.state, "running");
    assert_eq!(tr.data.left[0], 43); // (from the scores on screen)
}

#[test]
fn search_and_destroy_never_starts() {
    let mut tr = Tracker::new("auto", None, "", 1);
    let mut t = 0.0;
    for (l, r) in [(0, 0), (0, 1), (1, 1), (2, 1), (2, 2), (3, 2)] {
        for _ in 0..20 {
            t += 0.5;
            tr.step(t, Some(l), Some(r), Some(false));
        }
    }
    assert_eq!(tr.summary(), json!({})); // (climbing starts a recording, but no mode is ever told)
}

#[test]
fn off() {
    let mut tr = Tracker::new("off", None, "", 1);
    assert_eq!(play(&mut tr, &simulate_hardpoint(1)), json!({}));
}

// --- HijackTests --------------------------------------------------------------------

fn ints(v: &Value) -> Vec<i64> {
    v.as_array().unwrap().iter().map(|x| x.as_i64().unwrap()).collect()
}

#[test]
fn hijack_a_whole_game() {
    let mut tr = Tracker::new("auto", None, "Sentry", 1);
    let s = play(&mut tr, &simulate_hijack(3, false));
    assert_eq!(s["mode"], "hijack");
    assert_eq!(s["state"], "final");
    let (h1, h2) = (ints(&s["halves"][0]), ints(&s["halves"][1]));
    let score = ints(&s["score"]);
    assert_eq!(vec![h1[0] + h2[0], h1[1] + h2[1]], score);
    assert!(*h1.iter().max().unwrap() >= 150);
    // every point came from a score: chunk + runoff
    let drives = s["drives"].as_array().unwrap();
    for team in 0..2 {
        let mine: Vec<&Value> = drives.iter().filter(|d| d["team"] == team).collect();
        assert_eq!(mine.iter().map(|d| d["total"].as_i64().unwrap()).sum::<i64>(), score[team as usize]);
        assert!(mine.iter().all(|d| [15, 30].contains(&d["chunk"].as_i64().unwrap())
            && d["total"].as_i64().unwrap() == d["chunk"].as_i64().unwrap() + d["bonus"].as_i64().unwrap()));
        let st = &s["stats"][team as usize];
        assert_eq!((st["throws"].as_i64().unwrap() + st["dunks"].as_i64().unwrap()) as usize, mine.len());
    }
    // each score's runoff is at one moment of the game clock (the timer stood still)
    let line = s["line"].as_array().unwrap();
    for d in drives {
        let col = 1 + d["team"].as_u64().unwrap() as usize;
        let best = line.iter().filter(|p| p[0].as_f64() == d["t"].as_f64()).map(|p| p[col].as_f64().unwrap()).fold(f64::MIN, f64::max);
        assert_eq!(best, d["y1"].as_f64().unwrap());
    }
    assert!(scc_core::pyjson::dumps(&s).len() < 20000);
}

#[test]
fn halftime() {
    let mut tr = Tracker::new("auto", None, "", 1);
    let mut steps = simulate_hijack(3, true);
    steps.push((5000.0, None, None, Some(false)));
    let s = play(&mut tr, &steps);
    assert_eq!(tr.state, "halftime");
    assert_eq!(s["state"], "halftime");
    assert!(s["halves"][1].is_null());
}

#[test]
fn a_new_game_keeps_the_last_until_it_starts() {
    let mut tr = Tracker::new("auto", None, "", 1);
    let first = play(&mut tr, &simulate_hijack(3, false));
    assert_eq!(tr.summary()["state"], "final");
    tr.step(9000.0, Some(0), Some(0), Some(true));
    tr.step(9000.1, Some(0), Some(0), Some(true)); // the next map's countdown
    assert_eq!(tr.summary()["score"], first["score"]);
    tr.step(9005.0, Some(0), Some(0), Some(false));
    tr.step(9005.1, Some(0), Some(0), Some(false)); // ... and it's gone: the new game
    assert_eq!(tr.state, "running");
    assert_eq!(tr.summary(), json!({}));
}

// --- ReadingTests -------------------------------------------------------------------

fn cell(lit: bool) -> Image {
    let mut c = Image::new_rgb(92, 45, [30, 30, 30]);
    if lit {
        common::rect(&mut c, 20, 8, 29, 37, [240, 240, 240]);
        common::rect(&mut c, 50, 8, 59, 37, [240, 240, 240]);
    }
    c
}

#[test]
fn score_read_and_cached() {
    let ocr = FakeOcr::new("1O8");
    let mut cache = ScoreCache::new();
    let mut b = book();
    assert_eq!(read_score(&cell(true), &ocr, Some(&mut cache), "left", &mut b).unwrap(), Some(108)); // (O read as 0)
    assert_eq!(read_score(&cell(true), &ocr, Some(&mut cache), "left", &mut b).unwrap(), Some(108));
    assert_eq!(*ocr.calls.lock(), 1); // the same picture isn't read again
}

#[test]
fn nothing_there() {
    let mut b = book();
    assert_eq!(read_score(&cell(false), &FakeOcr::new("5"), Some(&mut ScoreCache::new()), "left", &mut b).unwrap(), None);
    assert_eq!(read_score(&cell(true), &FakeOcr::new("9999"), Some(&mut ScoreCache::new()), "left", &mut b).unwrap(), None);
}

#[test]
fn lone_digit_read_twice_side_by_side() {
    let ocr = FakeOcr { text: String::new(), calls: Mutex::new(0), twice: true };
    assert_eq!(read_score(&cell(true), &ocr, None, "", &mut book()).unwrap(), Some(7));
}

#[test]
fn banner_quick_check() {
    let c = cell(true);
    let mask = gameflow::banner_mask(&c);
    assert!(gameflow::banner_still(&c, &mask));
    assert!(!gameflow::banner_still(&cell(false), &mask));
}
