//! gui.py `smoke_test`: used by the build: start every part and check each
//! serves its pages, a game HUD runs as a program of its own, the
//! performance panel works and the release carries FFmpeg / MediaMTX.
//! Writes smoke-test.txt to out_dir.
//!
//! (The Python one also imported its Python libraries; the Rust build has
//! them compiled in, so there is nothing to look for.) A part whose Rust
//! port isn't in this build yet is a WARN line, not a failure.

use crate::app::Shell;
use crate::parts;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn pages(key: &str) -> &'static [&'static str] {
    match key {
        "engine" => &["/control", "/output", "/api/state"],
        "lol" | "val" | "rl" => &["/start", "/control", "/overlay"],
        "cod" | "ow" | "r6" => &["/start", "/control", "/observer", "/overlay"],
        "smash" => &["/control", "/overlay"],
        "eafc" => &["/control", "/cam"],
        "bball" | "football" | "soccer" | "baseball" | "volley" | "hockey" => &["/control", "/overlay", "/api/state"],
        "cs2" => &["/start", "/control", "/api/live"],
        _ => &["/"],
    }
}

fn fetch(port: u16, path: &str) -> Result<usize, String> {
    crate::net::get_bytes(&format!("http://127.0.0.1:{}{}", port, path), 8.0).map(|b| b.len()).map_err(|e| e.to_string())
}

fn wait_while(deadline: Duration, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + deadline;
    while Instant::now() < end && f() {
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Where the release keeps a tool (ffmpeg, mediamtx): next to the exe or
/// in its tools folder.
pub fn tool(name: &str) -> Option<std::path::PathBuf> {
    let exe = if cfg!(windows) { format!("{}.exe", name) } else { name.to_string() };
    let app = crate::config::app_dir();
    let res = scc_core::paths::resource_root();
    // (the release: FFmpeg beside the exe, both in Multistream's bin/ as in the Python app)
    [app.join("tools").join(&exe), app.join(&exe), res.join("tools").join(&exe), res.join("apps").join("multistream").join("bin").join(&exe)]
        .into_iter()
        .find(|p| p.is_file())
}

pub fn run(shell: &Arc<Shell>, port: u16, out_dir: &Path) -> bool {
    let mut results: Vec<String> = Vec::new();
    let mut ok = true;
    let ported = |p: &parts::Part| crate::registry::find(p.key).map(|d| d.start.is_some()).unwrap_or(false);
    for part in parts::all() {
        if ported(part) {
            part.start(false);
        }
    }
    wait_while(Duration::from_secs(90), || parts::all().iter().any(|p| p.status() == "starting"));
    let mut checks: Vec<(String, u16, Vec<&str>)> = vec![("shell".into(), port, vec!["/", "/api/state", "/app.js", "/app.css"])];
    for part in parts::all() {
        if !ported(part) {
            results.push(format!("WARN {} isn't ported to Rust yet", part.title));
            continue;
        }
        if part.status() != "on" {
            ok = false;
            results.push(format!("FAIL {} didn't start: {} {}", part.title, part.status(), part.error()));
            continue;
        }
        results.push(format!("OK   {} running on {}", part.title, part.port()));
        checks.push((part.title.to_string(), part.port(), pages(part.key).to_vec()));
    }
    for (name, p, paths) in &checks {
        for path in paths {
            match fetch(*p, path) {
                Ok(n) => results.push(format!("OK   {} {} ({} bytes)", name, path, n)),
                Err(e) => {
                    ok = false;
                    results.push(format!("FAIL {} {}: {}", name, path, e));
                }
            }
        }
    }
    // Game HUDs as programs of their own (Settings): the built app runs one with --part.
    let mut separate: Vec<(&str, &str)> = [("smash", "/control"), ("val", "/control")]
        .into_iter()
        .filter(|(k, _)| parts::by_key(k).map(ported).unwrap_or(false))
        .collect();
    if separate.is_empty() && parts::by_key("eafc").map(ported).unwrap_or(false) {
        separate.push(("eafc", "/control"));
    }
    for (key, path) in separate {
        let Some(part) = parts::by_key(key) else { continue };
        part.stop();
        part.start(true);
        wait_while(Duration::from_secs(90), || part.status() == "starting");
        if part.status() != "on" {
            ok = false;
            results.push(format!("FAIL {} as its own program: {} {}\n{}", part.title, part.status(), part.error(), part.log_tail()));
        } else {
            match fetch(part.port(), path) {
                Ok(n) => results.push(format!(
                    "OK   {} as its own program (pid {}) {} ({} bytes)",
                    part.title,
                    part.pid().map(|p| p.to_string()).unwrap_or_default(),
                    path,
                    n
                )),
                Err(e) => {
                    ok = false;
                    results.push(format!("FAIL {} as its own program {}: {}", part.title, path, e));
                }
            }
            // Settings > Performance: the program says how it's doing when asked.
            part.look();
            wait_while(Duration::from_secs(15), || part.child_status().get("perf").is_none());
            if part.child_status().get("perf").is_some() {
                results.push(format!("OK   {} as its own program: performance report", part.title));
            } else {
                ok = false;
                results.push(format!("FAIL {} as its own program: no performance report", part.title));
            }
        }
        part.stop();
    }
    let s = shell.perf.sample(0.0);
    let programs = s.get("programs").and_then(|p| p.as_array()).map(|a| a.len()).unwrap_or(0);
    if programs > 0 {
        results.push(format!("OK   performance panel ({} programs, {} CPU threads)", programs, s["cpus"]));
    } else {
        ok = false;
        results.push("FAIL performance panel: 0 programs".into());
    }
    let frozen = crate::config::frozen();
    for t in ["mediamtx", "ffmpeg"] {
        let path = tool(t);
        let found = path.is_some();
        if !found && frozen {
            ok = false; // the release must carry them
        }
        results.push(format!(
            "{} {}: {}",
            if found { "OK  " } else if frozen { "FAIL" } else { "WARN" },
            t,
            path.map(|p| p.display().to_string()).unwrap_or_else(|| "None".into())
        ));
    }
    // Multistream end to end (gui.py's smoke test): a test pattern through
    // MediaMTX and out through FFmpeg (as sent, cropped, re-encoded), on spare ports.
    let (passed, checks) = scc_multistream::selftest::run(60, None, None, None);
    if frozen {
        ok = ok && passed;
    }
    for (p, t) in checks {
        results.push(format!("{} Multistream: {}", if p { "OK  " } else if frozen { "FAIL" } else { "WARN" }, t));
    }
    results.push(if ok { "PASSED".into() } else { "FAILED".into() });
    let _ = std::fs::write(out_dir.join("smoke-test.txt"), results.join("\n") + "\n");
    ok
}
