//! Port of apps/valhud/valhud/replay.py's command line (`main`): how well
//! the reader read recorded matches, checked against Riot's own record.
//!
//!     cargo run -p scc-valhud --example replay -- recordings/20261115-193012-Lotus
//!     cargo run -p scc-valhud --example replay -- "recordings/*" --json report.json
use scc_valhud::replay;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

const KINDS: [&str; 5] = ["reading", "shadow", "rerun", "ocr", "shape"];

fn usage() -> ! {
    eprintln!("usage: replay [-h] [--agents AGENTS] [--json JSON] [--kind {{reading,shadow,rerun,ocr,shape}}] recordings [recordings ...]");
    std::process::exit(2)
}

/// `*` and `?` in a name.
fn matches(pat: &[u8], name: &[u8]) -> bool {
    match (pat.first(), name.first()) {
        (None, None) => true,
        (Some(b'*'), _) => matches(&pat[1..], name) || (!name.is_empty() && matches(pat, &name[1..])),
        (Some(b'?'), Some(_)) => matches(&pat[1..], &name[1..]),
        (Some(a), Some(b)) if a == b => matches(&pat[1..], &name[1..]),
        _ => false,
    }
}

/// `glob.glob(pat) or [pat]` (wildcards in the last part of the path).
fn glob(pat: &str) -> Vec<PathBuf> {
    let p = Path::new(pat);
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !name.contains(['*', '?']) {
        return vec![p.to_path_buf()];
    }
    let parent = p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut hits: Vec<PathBuf> = std::fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            !n.starts_with('.') && matches(name.as_bytes(), n.as_bytes())
        })
        .map(|e| parent.join(e.file_name()))
        .collect();
    hits.sort();
    if hits.is_empty() {
        vec![p.to_path_buf()]
    } else {
        hits
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut recordings, mut agents_path, mut json_path, mut kinds) = (Vec::new(), None, None, Vec::new());
    while let Some(a) = args.next() {
        match a.as_str() {
            "-h" | "--help" => {
                println!("Replay report: how well the reader read a recorded match, checked against Riot's own record of it (the answer key, answerkey.py).");
                return;
            }
            // (not in the Python's: the readings a kind gives, one JSON line each, to
            // compare with the Python's load_readings / rerun / raw_readings)
            "--dump" => {
                let kind = args.next().unwrap_or_else(|| usage());
                for f in args.by_ref().flat_map(|r| glob(&r)) {
                    let readings = match kind.as_str() {
                        "rerun" => replay::rerun(&f),
                        "ocr" | "shape" => replay::raw_readings(&f, &kind),
                        _ => replay::load_readings(&f, &kind),
                    };
                    for (t, r) in readings {
                        println!("{}", scc_core::pyjson::dumps(&serde_json::json!([t, r])));
                    }
                }
                return;
            }
            "--agents" => agents_path = Some(args.next().unwrap_or_else(|| usage())),
            "--json" => json_path = Some(args.next().unwrap_or_else(|| usage())),
            "--kind" => {
                let k = args.next().unwrap_or_else(|| usage());
                if !KINDS.contains(&k.as_str()) {
                    usage();
                }
                kinds.push(k);
            }
            _ => recordings.push(a),
        }
    }
    if recordings.is_empty() {
        usage();
    }
    let agents: Option<Map<String, Value>> = agents_path.map(|p| {
        let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"));
        serde_json::from_str::<Value>(&text).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default()
    });
    if kinds.is_empty() {
        kinds = vec!["reading".into(), "shadow".into(), "rerun".into()];
    }
    let folders: Vec<PathBuf> = recordings.iter().flat_map(|r| glob(r)).filter(|p| p.is_dir()).collect();
    let reports: Vec<Value> =
        folders.iter().flat_map(|f| kinds.iter().map(|k| replay::report(f, agents.as_ref(), k)).collect::<Vec<_>>()).collect();
    for r in &reports {
        println!("{}", replay::summary(r));
    }
    if let Some(p) = json_path {
        std::fs::write(&p, scc_core::pyjson::dumps_indent(&reports, 1)).unwrap_or_else(|e| panic!("{p}: {e}"));
    }
}
