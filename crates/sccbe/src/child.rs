//! One part as a program of its own (`--part KEY`), the Python
//! `parts.run_child` + `gui.run_part`: it starts the part, says every
//! couple of seconds on stdout what port it's on, its version and whether a
//! match is on (`SCCBE-PART {json}`), and stops when its stdin closes (the
//! app closed or crashed). A "p" on stdin means Settings > Performance is
//! open: for the next 2 minutes its status says how it's doing too.
//!
//! A part with a HUD-over-the-game window gets the window loop on Windows
//! (gui.rs), with no window of its own until the part opens one.

use crate::registry;
use scc_core::pyjson;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::Duration;

pub const STATUS_TAG: &str = "SCCBE-PART ";

fn say(v: &Value) {
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{}{}", STATUS_TAG, pyjson::dumps(v)).is_err() || out.flush().is_err() {
        // (nobody's listening: the app is gone)
        std::process::exit(0);
    }
}

enum Event {
    Look,
    Closed,
}

pub fn run(key: &str) -> i32 {
    let Some(def) = registry::find(key) else {
        eprintln!("No part called {}", key);
        return 2;
    };
    let Some(start) = def.start else {
        say(&json!({"port": def.port, "error": format!("{} isn't ported to Rust yet", def.title)}));
        return 3;
    };
    let app = match start() {
        Ok(a) => a,
        Err(e) => {
            let msg = if scc_core::part::port_taken(&e) {
                format!("Port {} is in use. Is the old {} app still open?", def.port, def.title)
            } else {
                format!("{}", e)
            };
            eprintln!("{} didn't start: {:#}", def.title, e);
            say(&json!({"port": def.port, "error": msg}));
            return 3;
        }
    };
    let (tx, rx) = mpsc::channel::<Event>();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin();
        let mut b = [0u8; 64];
        loop {
            match stdin.read(&mut b) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if b[..n].contains(&b'p') {
                        // (Settings > Performance is open)
                        scc_shared::perf::look();
                        let _ = tx.send(Event::Look);
                    }
                }
            }
        }
        let _ = tx.send(Event::Closed);
    });
    let report_app = app.clone();
    let key_s = key.to_string();
    let report = move || loop {
        let mut st = json!({"ready": true, "port": report_app.port(), "version": report_app.version(),
                            "busy": report_app.busy(), "pid": std::process::id()});
        if scc_shared::perf::watched() {
            let mut p = report_app.perf();
            if !p.is_object() {
                p = scc_shared::perf::report(Some(&key_s), false);
            }
            st["perf"] = p;
        }
        say(&st);
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Event::Look) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Ok(Event::Closed) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    };
    if def.overlay && crate::gui::window_loop_available() {
        // (the HUD-over-the-game window needs the window loop on this thread)
        let h = std::thread::spawn(move || {
            report();
            crate::gui::quit();
        });
        crate::gui::run_hidden_loop();
        let _ = h.join();
    } else {
        report();
    }
    app.stop();
    0
}
