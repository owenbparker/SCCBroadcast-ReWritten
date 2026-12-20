//! Port of apps/multistream/multistream/selftest.py: a test of the whole
//! relay on this PC, without going live anywhere.
//!
//! A second RTMP server (on spare ports) gets a test pattern, as if OBS were
//! streaming, and three outputs (sent as it is, cropped to vertical,
//! re-encoded at a lower bitrate) push it back into that same server. When
//! all three arrive, MediaMTX, FFmpeg and the encoder all work here, so the
//! only things left that can stop a platform are its stream key and the
//! internet connection.
//!
//! Used by the "Test on this PC" button (and the app's smoke test).

use crate::config::{tool, which};
use crate::log::log;
use crate::procs;
use crate::relay::{Ingest, Relay};
use crate::settings::{new_destination, Settings, CROP, ENCODE};
use parking_lot::Mutex;
use scc_core::util::{monotonic, now};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const OUTPUTS: [(&str, &str, Option<&str>); 3] =
    [("copy", "Sent as it is", None), ("crop", "Cropped to vertical", Some(CROP)), ("encode", "Re-encoded", Some(ENCODE))];

/// `free_port()`
pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).unwrap_or(0)
}

fn aborted(abort: Option<&AtomicBool>) -> bool {
    abort.map(|a| a.load(Ordering::SeqCst)).unwrap_or(false)
}

/// `run(timeout, rtmp_port, api_port)`: (ok, [(passed, text), ...]).
/// `abort`: the part is stopping: give up at once (stopping everything it started).
pub fn run(timeout: u64, rtmp_port: Option<u16>, api_port: Option<u16>, abort: Option<&AtomicBool>) -> (bool, Vec<(bool, String)>) {
    let mut results: Vec<(bool, String)> = Vec::new();
    let mut check = |passed: bool, text: String| {
        results.push((passed, text));
        passed
    };
    for name in ["mediamtx", "ffmpeg"] {
        let path = tool(name);
        let found = Path::new(&path).is_file() || which(&path).is_some();
        if !check(found, format!("{} found ({})", name, path)) {
            return (false, results);
        }
    }
    let rtmp_port = rtmp_port.unwrap_or_else(free_port);
    let mut api_port = api_port.unwrap_or(0);
    while api_port == 0 || api_port == rtmp_port {
        api_port = free_port();
    }
    let work = match tempfile::Builder::new().prefix("sccms-test-").tempdir() {
        Ok(d) => d.keep(),
        Err(e) => {
            check(false, format!("Test stopped: {}: {}", procs::os_error_type(&e), procs::os_error_str(&e)));
            return (false, results);
        }
    };
    let settings = Arc::new(Settings::new(&work.join("config.json")).unwrap_or_else(|_| unreachable!("a new folder has no settings")));
    let out = format!("rtmp://127.0.0.1:{}/out", rtmp_port);
    settings.set_destinations(
        OUTPUTS
            .iter()
            .map(|(i, label, mode)| {
                let mut f = json!({"id": i, "name": label, "enabled": true, "server": out, "key": i, "bitrate": 1500});
                if let Some(m) = mode {
                    f["video"] = json!(m);
                }
                new_destination("custom", f)
            })
            .collect(),
    );
    let relay = Arc::new(Relay::new(settings, Some(Arc::new(Ingest::new(json!(false), rtmp_port, api_port, work.clone())))));
    let mut publisher: Option<Arc<procs::Proc>> = None;
    let body = (|| -> Result<(), String> {
        let started = relay.start();
        if let Err(e) = started {
            return Err(format!("{}: {}", procs::os_error_type(&e), procs::os_error_str(&e)));
        }
        let error = relay.ingest.st.lock().error.clone();
        let suffix = error.map(|e| format!(" ({})", e)).unwrap_or_default();
        if !check(relay.ingest.alive(), format!("Test RTMP server started{}", suffix)) {
            return Ok(());
        }
        let args: Vec<String> = [
            tool("ffmpeg"), "-hide_banner".into(), "-loglevel".into(), "error".into(), "-re".into(),
            "-f".into(), "lavfi".into(), "-i".into(), "testsrc2=size=1280x720:rate=30".into(),
            "-f".into(), "lavfi".into(), "-i".into(), "sine=frequency=440:sample_rate=48000".into(),
            "-c:v".into(), "libx264".into(), "-preset".into(), "ultrafast".into(), "-g".into(), "60".into(),
            "-pix_fmt".into(), "yuv420p".into(),
            "-c:a".into(), "aac".into(), "-t".into(), (timeout + 10).to_string(), "-f".into(), "flv".into(),
            format!("rtmp://127.0.0.1:{}/live/main", rtmp_port),
        ]
        .to_vec();
        let (p, _) = procs::popen(&args, procs::Output::Inherit, None)
            .map_err(|e| format!("{}: {}", procs::os_error_type(&e), procs::os_error_str(&e)))?;
        publisher = Some(p);
        let deadline = monotonic() + timeout as f64;
        let mut state = relay.state();
        while monotonic() < deadline && !aborted(abort) {
            state = relay.state();
            let all_live = OUTPUTS.iter().all(|(i, _, _)| status_of(&state, i).as_deref() == Some("live"));
            let paths = relay.ingest.st.lock().paths.clone();
            if all_live && OUTPUTS.iter().all(|(i, _, _)| paths.contains_key(&format!("out/{}", i))) {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        let ing = &state["ingest"];
        let tracks: Vec<String> = ing["tracks"].as_array().map(|a| a.iter().map(scc_core::pyjson::py_str).collect()).unwrap_or_default();
        let tracks = if tracks.is_empty() { "nothing".to_string() } else { tracks.join(" + ") };
        check(ing["status"] == "live", format!("Test stream received ({} kbps, {})", scc_core::pyjson::py_str(&ing["kbps"]), tracks));
        let paths = relay.ingest.st.lock().paths.clone();
        for (i, label, _) in OUTPUTS {
            let o = output_of(&state, i);
            let status = o.get("status").cloned().unwrap_or(Value::Null);
            let arrived = paths.contains_key(&format!("out/{}", i));
            let live = status == "live";
            let detail = if live && arrived {
                "arrived back".to_string()
            } else {
                let m = o.get("message").cloned().unwrap_or(Value::Null);
                if scc_core::pyjson::truthy(&m) {
                    scc_core::pyjson::py_str(&m)
                } else if scc_core::pyjson::truthy(&status) {
                    scc_core::pyjson::py_str(&status)
                } else {
                    "didn't start".into()
                }
            };
            check(live && arrived, format!("{} output ({})", label, detail));
        }
        let enc = relay.encoder.lock().clone();
        check(enc.is_some(), format!("Encoder: {}", enc.unwrap_or_else(|| "none found".into())));
        Ok(())
    })();
    if let Err(e) = body {
        check(false, format!("Test stopped: {}", e));
    }
    procs::stop(publisher.as_deref());
    relay.stop();
    let _ = std::fs::remove_dir_all(&work);
    let ok = results.iter().all(|(p, _)| *p);
    (ok, results)
}

fn output_of(state: &Value, id: &str) -> Value {
    state["outputs"]
        .as_array()
        .and_then(|a| a.iter().rev().find(|o| o["id"] == id))
        .cloned()
        .unwrap_or_else(|| json!({}))
}

fn status_of(state: &Value, id: &str) -> Option<String> {
    output_of(state, id).get("status").and_then(|s| s.as_str()).map(str::to_string)
}

struct RunnerState {
    status: String, // idle, running, passed, failed
    results: Vec<(bool, String)>,
    finished: Option<f64>,
}

/// `Runner`: the panel's "Test on this PC" button: one test at a time, in the background.
pub struct Runner {
    st: Mutex<RunnerState>,
    abort: Arc<AtomicBool>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Default for Runner {
    fn default() -> Self {
        Self::new()
    }
}

impl Runner {
    pub fn new() -> Runner {
        Runner {
            st: Mutex::new(RunnerState { status: "idle".into(), results: vec![], finished: None }),
            abort: Arc::new(AtomicBool::new(false)),
            thread: Mutex::new(None),
        }
    }

    pub fn start(self: &Arc<Self>) {
        {
            let mut st = self.st.lock();
            if st.status == "running" {
                return;
            }
            st.status = "running".into();
            st.results.clear();
        }
        let me = self.clone();
        *self.thread.lock() = Some(std::thread::spawn(move || me.run()));
    }

    fn run(&self) {
        log("Testing the relay on this PC (nothing goes live)…", "info");
        let (ok, results) = run(60, None, None, Some(&self.abort));
        if self.abort.load(Ordering::SeqCst) {
            return; // (the part stopped)
        }
        {
            let mut st = self.st.lock();
            st.results = results.clone();
            st.finished = Some(now());
            st.status = if ok { "passed" } else { "failed" }.into();
        }
        for (passed, text) in &results {
            log(format!("Test: {} - {}", if *passed { "OK" } else { "FAILED" }, text), if *passed { "info" } else { "error" });
        }
        if ok {
            log("Test passed: the relay works on this PC", "info");
        } else {
            log("Test failed (see above)", "error");
        }
    }

    pub fn info(&self) -> Value {
        let st = self.st.lock();
        json!({"status": st.status, "finished": st.finished,
               "results": st.results.iter().map(|(p, t)| json!({"ok": p, "text": t})).collect::<Vec<_>>()})
    }

    /// The part is stopping: the test gives up and stops what it started.
    pub fn stop(&self) {
        self.abort.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.lock().take() {
            let _ = t.join();
        }
    }
}
