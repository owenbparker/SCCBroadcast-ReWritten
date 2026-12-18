//! One part as a program of its own (`--part KEY`), the Python
//! `parts.run_child`: it starts the part, says every couple of seconds on
//! stdout what port it's on, its version and whether a match is on
//! (`SCCBE-PART {json}`), and stops when its stdin closes (the app closed or
//! crashed). A "p" on stdin means Settings > Performance is open.

use crate::registry;
use scc_core::json;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const STATUS_TAG: &str = "SCCBE-PART ";

fn say(v: &serde_json::Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}{}", STATUS_TAG, scc_core::pyjson::dumps(v));
    let _ = out.flush();
}

pub fn run(key: &str) -> i32 {
    let Some(def) = registry::find(key) else {
        say(&json!({"error": format!("no part called {}", key)}));
        return 2;
    };
    let Some(start) = def.start else {
        say(&json!({"error": format!("{} isn't ported to Rust yet", def.title)}));
        return 2;
    };
    let app = match start() {
        Ok(a) => a,
        Err(e) => {
            let msg = if scc_core::part::port_taken(&e) {
                format!("Port {} is in use. Is the old {} app still open?", def.port, def.title)
            } else {
                format!("{}", e)
            };
            say(&json!({"error": msg}));
            eprintln!("{} didn't start: {:#}", def.title, e);
            return 1;
        }
    };
    let done = Arc::new(AtomicBool::new(false));
    let look_until = Arc::new(AtomicU64::new(0));
    {
        let done = done.clone();
        let look_until = look_until.clone();
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin();
            let mut b = [0u8; 64];
            loop {
                match stdin.read(&mut b) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if b[..n].contains(&b'p') {
                            look_until.store(scc_core::util::now() as u64 + 120, Ordering::SeqCst);
                        }
                    }
                }
            }
            done.store(true, Ordering::SeqCst);
        });
    }
    let mut tick = 0u64;
    while !done.load(Ordering::SeqCst) {
        if tick % 20 == 0 {
            let mut st = json!({"ready": true, "port": app.port(), "version": app.version(), "busy": app.busy(), "pid": std::process::id()});
            if scc_core::util::now() < look_until.load(Ordering::SeqCst) as f64 {
                st["perf"] = app.perf();
            }
            say(&st);
        }
        tick += 1;
        std::thread::sleep(Duration::from_millis(100));
    }
    app.stop();
    0
}
