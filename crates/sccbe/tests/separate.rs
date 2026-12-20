//! Port of tests/test_separate.py: game HUDs as programs of their own
//! (Settings > Run game HUDs as separate programs): the child starts, serves
//! its pages, is started again when it crashes, and stops with the app.
//! (The EA FC HUD stands in for Smash: it's a ported game HUD.)

use sccbe::parts;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn wait_for(secs: u64, mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn kill(pid: u32) {
    #[cfg(unix)]
    let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).status();
    #[cfg(windows)]
    let _ = std::process::Command::new("taskkill").args(["/F", "/PID", &pid.to_string()]).status();
}

#[test]
fn separate_hud() {
    let tmp = tempfile::tempdir().unwrap();
    let port = free_port();
    std::fs::create_dir_all(tmp.path().join("eafchud")).unwrap();
    std::fs::write(tmp.path().join("eafchud").join("config.json"), format!("{{\"http_port\": {}}}", port)).unwrap();
    std::env::set_var("SCCBE_DATA", tmp.path());
    std::env::set_var("SCCBE_EXE", env!("CARGO_BIN_EXE_SCCBroadcastEngine"));
    let part = parts::by_key("eafc").unwrap();

    // runs, restarts and stops
    part.start(true);
    assert!(wait_for(60, || part.status() == "on"), "{} {}\n{}", part.status(), part.error(), part.log_tail());
    assert_eq!(part.info()["separate"], true);
    assert_eq!(part.port(), port);
    let body = sccbe::net::get_bytes(&format!("http://127.0.0.1:{}/control", part.port()), 10.0).unwrap();
    assert!(body.len() > 200);
    assert_eq!(part.busy(), None);
    let first = part.pid().unwrap();
    assert_ne!(first, std::process::id());

    // Settings > Performance: nothing measured until asked, then a report.
    assert!(part.child_status().get("perf").is_none());
    part.look();
    assert!(wait_for(15, || part.child_status().get("perf").is_some()), "{}", part.log_tail());
    let rep = part.child_status()["perf"].clone();
    assert_eq!(rep["pid"].as_u64(), Some(first as u64));
    // (the thread list is read from /proc: not on Windows yet)
    #[cfg(not(windows))]
    assert!(rep["threads"].as_array().map(|t| !t.is_empty()).unwrap_or(false), "{}", rep);

    // It crashes: started again by itself.
    kill(first);
    assert!(
        wait_for(90, || part.status() == "on" && part.pid().map(|p| p != first).unwrap_or(false)),
        "{} {}",
        part.status(),
        part.error()
    );
    assert_eq!(part.info()["restarts"], 1);

    // Stopping it stops the program.
    let pid = part.pid().unwrap();
    part.stop();
    assert_eq!(part.status(), "off");
    assert!(part.pid().is_none());
    #[cfg(unix)]
    assert!(!std::path::Path::new(&format!("/proc/{}", pid)).exists() || {
        let st = std::fs::read_to_string(format!("/proc/{}/stat", pid)).unwrap_or_default();
        st.contains(") Z ")
    });

    // gives up after too many crashes
    part.restarts.store(0, Ordering::SeqCst);
    part.start(true);
    assert!(wait_for(60, || part.status() == "on"), "{}", part.log_tail());
    kill(part.pid().unwrap());
    assert!(wait_for(30, || part.status() == "error"));
    assert!(part.error().contains("left off"), "{}", part.error());
    part.stop();
}
