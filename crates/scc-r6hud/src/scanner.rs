//! Port of apps/r6hud/r6hud/scanner.py: the scanner: grabs the game's
//! picture over and over (for the reader and the Calibration preview), and
//! keeps what the overlay needs in a Hub the overlay pages listen to. The
//! spectator HUD reader's thread (`Reader.start` / `_run`) runs here too,
//! from the scanner's pictures.

use crate::capture::Capture;
use crate::config::Config;
use crate::py::PyErr;
use crate::reader::Reader;
use parking_lot::{Condvar, Mutex};
use scc_core::log::Log;
use scc_core::pyjson::truthy;
use scc_core::util::{get, monotonic};
use scc_shared::enginelink::Event;
use scc_valreader::pil::Image;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// `Hub`: the latest reading, with a version that goes up when it changes;
/// the overlay's event stream waits on it.
pub struct Hub {
    st: Mutex<(u64, Value)>,
    cv: Condvar,
}

impl Default for Hub {
    fn default() -> Self {
        Hub::new()
    }
}

impl Hub {
    pub fn new() -> Hub {
        Hub { st: Mutex::new((0, json!({"timer": "", "spec_name": "", "reading": false}))), cv: Condvar::new() }
    }

    pub fn publish(&self, state: Value) -> bool {
        let mut s = self.st.lock();
        let changed = state != s.1;
        if changed {
            s.1 = state;
            s.0 += 1;
            self.cv.notify_all();
        }
        changed
    }

    pub fn touch(&self) {
        let mut s = self.st.lock();
        s.0 += 1;
        self.cv.notify_all();
    }

    pub fn wait(&self, after: u64, timeout: f64) -> (u64, Value) {
        let mut s = self.st.lock();
        let deadline = std::time::Instant::now() + Duration::from_secs_f64(timeout.max(0.0));
        while s.0 == after {
            if self.cv.wait_until(&mut s, deadline).timed_out() {
                break;
            }
        }
        (s.0, s.1.clone())
    }

    pub fn version(&self) -> u64 {
        self.st.lock().0
    }

    pub fn state(&self) -> Value {
        self.st.lock().1.clone()
    }

    /// `hub.state.get(key) or ""` of a text.
    pub fn text(&self, key: &str) -> String {
        match self.st.lock().1.get(key) {
            Some(Value::String(s)) => s.clone(),
            Some(v) if truthy(v) => scc_core::pyjson::py_str(v),
            _ => String::new(),
        }
    }

    /// `hub.state[key] = value` (the tests; no new version, as in the Python).
    pub fn set_key(&self, key: &str, value: Value) {
        self.st.lock().1[key] = value;
    }
}

struct Shared {
    demo: bool,
    paused: bool,
    frame: Option<Arc<Image>>,
    status: String,
    fps: f64,
    last_status: Option<String>,
}

/// `Scanner`.
pub struct Scanner {
    pub config: Arc<Config>,
    pub hub: Arc<Hub>,
    pub reader: Arc<Reader>,
    st: Mutex<Shared>,
    capture: Mutex<Capture>,
    stop: Event,
    log: Arc<Log>,
}

impl Scanner {
    pub fn new(config: Arc<Config>, hub: Arc<Hub>, demo: bool, log: Arc<Log>) -> Arc<Scanner> {
        let reader = Arc::new(Reader::new(log.clone()));
        Self::with_reader(config, hub, demo, log, reader)
    }

    pub fn with_reader(config: Arc<Config>, hub: Arc<Hub>, demo: bool, log: Arc<Log>, reader: Arc<Reader>) -> Arc<Scanner> {
        Arc::new(Scanner {
            config,
            hub,
            reader,
            st: Mutex::new(Shared { demo, paused: false, frame: None, status: "Starting".into(), fps: 0.0, last_status: None }),
            capture: Mutex::new(Capture::new()),
            stop: Event::default(),
            log,
        })
    }

    pub fn demo(&self) -> bool {
        self.st.lock().demo
    }

    pub fn paused(&self) -> bool {
        self.st.lock().paused
    }

    /// Observer Client: this PC only shows the GFX PC's HUD, so it reads nothing.
    pub fn set_paused(&self, on: bool) {
        self.st.lock().paused = on;
    }

    pub fn frame(&self) -> Option<Arc<Image>> {
        self.st.lock().frame.clone()
    }

    /// A picture of the game (the tests, the parity harness).
    pub fn set_frame(&self, frame: Option<Arc<Image>>) {
        self.st.lock().frame = frame;
    }

    pub fn status(&self) -> String {
        self.st.lock().status.clone()
    }

    /// `set_demo(on)`.
    pub fn set_demo(&self, on: bool) {
        self.st.lock().demo = on;
        self.reader.reset(None, None);
        self.reader.restart_demo();
        self.log.info(if on { "Demo match started" } else { "Reading the game" });
    }

    /// `start()`: the scanner's thread and the reader's.
    pub fn start(self: &Arc<Self>) {
        crate::capture::make_dpi_aware();
        let me = self.clone();
        std::thread::Builder::new().name("scanner".into()).spawn(move || me.run()).expect("thread");
        let me = self.clone();
        std::thread::Builder::new().name("reader".into()).spawn(move || me.run_reader()).expect("thread");
    }

    pub fn stop(&self) {
        self.stop.set();
    }

    /// `info()`.
    pub fn info(&self) -> Value {
        let (demo, status, fps) = {
            let s = self.st.lock();
            (s.demo, s.status.clone(), s.fps)
        };
        json!({"demo": demo, "status": status, "fps": crate::py_round1(fps), "reader": self.reader.info()})
    }

    fn set_status(&self, text: &str) {
        let mut s = self.st.lock();
        if s.status != text {
            s.status = text.to_string();
        }
        if s.last_status.as_deref() != Some(text) {
            s.last_status = Some(text.to_string());
            drop(s);
            self.log.info(text);
        }
    }

    fn run(&self) {
        let (mut frames, mut counted_at) = (0u32, monotonic());
        while !self.stop.is_set() {
            if self.paused() {
                self.st.lock().frame = None;
                self.set_status("Observer Client: the GFX PC reads the game");
                self.stop.wait(0.5);
                continue;
            }
            let t0 = monotonic();
            let cfg = self.config.get();
            if let Err(e) = self.step(&cfg, t0) {
                // keep going: one bad grab mustn't stop the overlay
                self.set_status(&format!("Read error: {}", e.repr()));
            }
            frames += 1;
            if t0 - counted_at >= 1.0 {
                self.st.lock().fps = frames as f64 / (t0 - counted_at);
                frames = 0;
                counted_at = t0;
            }
            let p = get(get(&cfg, "capture"), "poll_ms");
            let ms = if truthy(p) { crate::py::to_int(p).unwrap_or(100) } else { 100 };
            let poll = ms.max(20) as f64 / 1000.0;
            self.stop.wait((poll - (monotonic() - t0)).max(0.003));
        }
    }

    /// `step(cfg, now)`: one picture grabbed, and the reading published.
    pub fn step(&self, cfg: &Value, t: f64) -> Result<(), PyErr> {
        if self.demo() {
            self.st.lock().frame = None;
            self.set_status("Demo match (made up: not reading the game)");
        } else {
            let cap = crate::py::item(cfg, "capture")?;
            let (frame, status) = self.capture.lock().grab(cap, t);
            self.set_status(&status);
            self.st.lock().frame = frame.map(Arc::new);
        }
        self.publish();
        Ok(())
    }

    /// The reader's latest reading into the hub.
    pub fn publish(&self) {
        let r = self.reader.info();
        let reading = r["age"].as_f64().is_some_and(|a| a < 3.0);
        self.hub.publish(json!({"timer": r["timer"], "spec_name": r["spectated"], "reading": reading}));
    }

    /// `Reader._run`.
    fn run_reader(&self) {
        while !self.stop.is_set() {
            let r = self.config.with(|c| c.get("reader").cloned().unwrap_or(Value::Null));
            let ms = match crate::reader::int_or(get(&r, "every_ms"), 250) {
                Ok(n) => n,
                Err(e) => {
                    // (Python: the reader's thread stops on a bad every_ms)
                    self.log.error(format!("The spectator HUD reader stopped: {}", e));
                    return;
                }
            };
            if self.stop.wait(ms.max(100) as f64 / 1000.0) {
                return;
            }
            if !r.get("enabled").map_or(true, truthy) {
                self.reader.set_status("Off");
                continue;
            }
            if self.demo() {
                self.reader.demo();
                continue;
            }
            let Some(frame) = self.frame() else { continue };
            if !self.reader.available() {
                continue;
            }
            let Some(ocr) = self.reader.ocr() else { continue };
            if let Err(e) = self.reader.read(&frame, &r, ocr.as_ref()) {
                // (keep going: the next picture may read)
                self.reader.set_status(format!("Read error: {}", e.repr()));
            }
        }
    }
}
