//! Port of test_multistream.py's EndToEndTest: a test pattern into the RTMP
//! server, out through a copied, a cropped and a re-encoded destination that
//! point back at the same server; and the panel's "Test on this PC".
//!
//! The Python runs it only with a real MediaMTX and FFmpeg. This test PC has
//! no MediaMTX, so it runs on the fake ones in difftest/fakes/multistream
//! (found on PATH, as the Python's `tool()` allows): what's tested is the
//! process handling (start, read progress, see them arrive, stop them all,
//! no orphans), not the video. With a real MediaMTX on PATH the real ones are
//! used.

use scc_multistream::config::{tool, which};
use scc_multistream::procs;
use scc_multistream::relay::{Ingest, Relay};
use scc_multistream::selftest::{self, free_port};
use scc_multistream::settings::{new_destination, Settings, CROP, ENCODE};
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

fn use_tools() -> bool {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if which("mediamtx").is_none() {
            let fakes = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../difftest/fakes/multistream").canonicalize().unwrap();
            let path = std::env::var_os("PATH").unwrap_or_default();
            let mut dirs = vec![fakes];
            dirs.extend(std::env::split_paths(&path));
            // SAFETY: set once, before this test binary starts any thread that reads it.
            unsafe { std::env::set_var("PATH", std::env::join_paths(dirs).unwrap()) };
        }
    });
    std::path::Path::new("/usr/bin/python3").exists() || which("mediamtx").map(|_| true).unwrap_or(false)
}

#[cfg(unix)]
fn gone(pid: u32) -> bool {
    // (reaped: no /proc entry, or at least not running)
    std::fs::read_to_string(format!("/proc/{}/stat", pid))
        .map(|s| s.rsplit(')').next().unwrap_or("").split_whitespace().next() == Some("Z"))
        .unwrap_or(true)
}

#[test]
fn end_to_end() {
    if !use_tools() {
        eprintln!("needs MediaMTX and FFmpeg (or python3 for the fakes)");
        return;
    }
    // test_self_test: the panel's "Test on this PC"
    let (ok, results) = selftest::run(60, None, None, None);
    assert!(ok, "{:?}", results);
    assert_eq!(results.len(), 8, "{:?}", results);

    // test_relay
    let port = free_port();
    let mut api = free_port();
    while api == port {
        api = free_port();
    }
    let work = tempfile::tempdir().unwrap();
    let settings = Arc::new(Settings::new(&work.path().join("config.json")).unwrap());
    let out = format!("rtmp://127.0.0.1:{}/out", port);
    settings.set_destinations(vec![
        new_destination("custom", json!({"id": "a", "name": "A", "enabled": true, "server": out, "key": "a"})),
        new_destination("custom", json!({"id": "b", "name": "B", "enabled": true, "server": out, "key": "b", "video": CROP, "bitrate": 1500})),
        new_destination("custom", json!({"id": "c", "name": "C", "enabled": true, "server": out, "key": "c", "video": ENCODE, "bitrate": 1000})),
    ]);
    let relay = Arc::new(Relay::new(settings, Some(Arc::new(Ingest::new(json!(false), port, api, work.path().to_path_buf())))));
    relay.start().unwrap();
    let pub_args: Vec<String> = [
        tool("ffmpeg").as_str(), "-hide_banner", "-loglevel", "error", "-re", "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=30",
        "-f", "lavfi", "-i", "sine", "-c:v", "libx264", "-preset", "ultrafast", "-g", "60", "-pix_fmt", "yuv420p", "-c:a", "aac",
        "-t", "60", "-f", "flv", &format!("rtmp://127.0.0.1:{}/live/main", port),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let (publisher, _) = procs::popen(&pub_args, procs::Output::Inherit, None).unwrap();
    let all_out = |r: &Relay| ["out/a", "out/b", "out/c"].iter().all(|p| r.ingest.st.lock().paths.contains_key(*p));
    let all_live = |r: &Relay| r.state()["outputs"].as_array().unwrap().iter().all(|o| o["status"] == "live");
    let deadline = Instant::now() + Duration::from_secs(45);
    while Instant::now() < deadline && !(all_out(&relay) && all_live(&relay)) {
        std::thread::sleep(Duration::from_secs(1));
    }
    let state = relay.state();
    assert_eq!(state["ingest"]["status"], "live", "{}", state);
    assert!(all_out(&relay), "{}", state);
    assert!(all_live(&relay), "{}", state);
    let mut pids: Vec<u32> = relay.inner.lock().outputs.values().filter_map(|o| o.st.lock().proc.as_ref().map(|p| p.pid)).collect();
    assert_eq!(pids.len(), 3);
    pids.push(relay.ingest.st.lock().proc.as_ref().unwrap().pid);
    // OBS stops: the outputs stop with it.
    procs::stop(Some(&publisher));
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && relay.state()["ingest"]["status"] == "live" {
        std::thread::sleep(Duration::from_secs(1));
    }
    std::thread::sleep(Duration::from_millis(1500));
    let statuses: std::collections::HashSet<String> =
        relay.state()["outputs"].as_array().unwrap().iter().map(|o| o["status"].as_str().unwrap().to_string()).collect();
    assert_eq!(statuses, ["waiting".to_string()].into_iter().collect());
    relay.stop();
    // (no orphans: every FFmpeg and MediaMTX has ended)
    #[cfg(unix)]
    for pid in pids {
        assert!(gone(pid), "pid {} still running", pid);
    }
}
