//! Parity harness, Rust side: reads what tools/parity_dump.py dumped (the
//! words of made-up Tab scoreboards, the rows read off their pictures,
//! Workshop logs) and requires the same readings as the Python HUD:
//! `rows_of`, `parse` (from the words, and with the picture's rows), `merge`
//! and the Workshop log's `parse`.
//!
//!     /home/user/pyenv/bin/python crates/scc-owhud/tools/parity_dump.py /tmp/ow-parity.json
//!     cargo run -p scc-owhud --example parity -- /tmp/ow-parity.json

use scc_owhud::scoreboard::{self, Found};
use scc_owhud::workshop;
use scc_shared::ocrtable::{Row, W};
use serde_json::{json, Map, Value};

fn words_of(v: &Value) -> Vec<W> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|w| (w[0].as_str().unwrap().to_string(), w[1].as_f64().unwrap(), w[2].as_f64().unwrap(), w[3].as_f64().unwrap(), w[4].as_f64().unwrap()))
        .collect()
}

fn rows_of_json(v: &Value) -> Vec<Row> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|r| Row {
            name: r["name"].as_str().unwrap().to_string(),
            y: r["y"].as_f64().unwrap(),
            x: r["x"].as_f64().unwrap(),
            nums: r["nums"].as_array().unwrap().iter().map(|n| (n[0].as_i64(), n[1].as_f64().unwrap())).collect(),
        })
        .collect()
}

fn found_json(f: &[Found]) -> Value {
    Value::Array(
        f.iter()
            .map(|x| match x {
                Found::Header { header, y, x } => {
                    let mut h = Map::new();
                    for (k, v) in header {
                        h.insert((*k).into(), json!(v));
                    }
                    json!({"header": h, "y": y, "x": x})
                }
                Found::Row(r) => {
                    let nums: Vec<Value> = r.nums.iter().map(|(v, x)| json!([v, x])).collect();
                    json!({"name": r.name, "y": r.y, "x": r.x, "nums": nums})
                }
            })
            .collect(),
    )
}

/// JSON-equal, numbers by value (Python's 3 and 3.0 alike).
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w))),
        _ => a == b,
    }
}

fn main() {
    let path = std::env::args().nth(1).expect("the dump (tools/parity_dump.py OUT.json)");
    let dump: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let mut bad = 0;
    let mut checked = 0;
    for (i, b) in dump["boards"].as_array().unwrap().iter().enumerate() {
        let words = words_of(&b["words"]);
        let width = b["width"].as_f64().unwrap();
        let mut check = |what: &str, got: Value, want: &Value| {
            checked += 1;
            if !same(&got, want) {
                bad += 1;
                eprintln!("board {} {}: Rust {} != Python {}", i, what, got, want);
            }
        };
        check("rows_of", found_json(&scoreboard::rows_of(&words)), &b["rows_of"]);
        let teams = scoreboard::parse(&words, width, None)["teams"].clone();
        check("parse", teams.clone(), &b["teams"]);
        if !b["rows"].is_null() {
            let rows = rows_of_json(&b["rows"]);
            check("parse with rows", scoreboard::parse(&words, width, Some(rows))["teams"].clone(), &b["teams_with_rows"]);
        }
        let (stats, info) = scoreboard::merge(&b["current"], b["teams"].as_array().unwrap());
        check("merge", stats, &b["merged"]);
        check("merge info", info, &b["merge_info"]);
    }
    for (i, l) in dump["logs"].as_array().unwrap().iter().enumerate() {
        checked += 1;
        let got = workshop::parse(l["text"].as_str().unwrap()).unwrap_or(Value::Null);
        if !same(&got, &l["match"]) {
            bad += 1;
            eprintln!("log {}: Rust {} != Python {}", i, got, l["match"]);
        }
    }
    println!("{} readings compared, {} different", checked, bad);
    std::process::exit(if bad == 0 { 0 } else { 1 });
}
