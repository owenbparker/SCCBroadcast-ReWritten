//! Port of apps/codhud/codhud/scanner.py: the scanner: reads the game's
//! picture over and over, and keeps what the overlay needs (is the CoD
//! caster HUD up, who's spectated, the players' names) in a Hub the overlay
//! pages listen to. The name, post-game and game flow readers' threads
//! (their `start()` / `_run()`) run here too, from the scanner's pictures.

use crate::capture::{smooth_reference, Capture};
use crate::config::{Config, Dirs};
use crate::demo::ScreenshotDemo;
use crate::detect::{self, HudDebounce};
use crate::gameflow::GameFlowReader;
use crate::names::{best_match, NameReader};
use crate::postgame::{PostgameReader, ScoreboardSaver};
use crate::py::PyErr;
use parking_lot::{Condvar, Mutex};
use scc_core::log::Log;
use scc_core::pyjson::truthy;
use scc_core::util::{get, monotonic, now};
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
        let state = json!({"hud": "off", "spectated": vec![false; 8], "names": vec![""; 8], "spec": -1, "spec_name": ""});
        Hub { st: Mutex::new((0, state)), cv: Condvar::new() }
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

    /// `hub.state.get("hud")`.
    pub fn hud(&self) -> String {
        self.st.lock().1["hud"].as_str().unwrap_or("").to_string()
    }
}

/// `spectated_row(spec, names, card)`: whose row is the spectated player's:
/// the one row lit up, else the row whose name is on the player card; -1
/// when neither tells.
pub fn spectated_row(spec: &[bool], names: &[String], card: &str) -> i64 {
    let lit: Vec<usize> = spec.iter().enumerate().filter(|(_, on)| **on).map(|(i, _)| i).collect();
    if lit.len() == 1 {
        return lit[0] as i64;
    }
    best_match(card, names).map_or(-1, |i| i as i64)
}

struct Shared {
    demo: bool,
    paused: bool,
    frame: Option<Arc<Image>>,
    raw_frame: Option<Arc<Image>>,
    status: String,
    raw: &'static str,
    colours: Value,
    fps: f64,
    last_status: Option<String>,
}

struct Source {
    capture: Capture,
    game: ScreenshotDemo,
    debounce: HudDebounce,
}

/// `Scanner`.
pub struct Scanner {
    pub config: Arc<Config>,
    pub hub: Arc<Hub>,
    pub names: Arc<NameReader>,
    pub postgame: Arc<PostgameReader>,
    pub gameflow: Arc<GameFlowReader>,
    dirs: Dirs,
    st: Mutex<Shared>,
    src: Mutex<Source>,
    stop: Event,
    log: Arc<Log>,
}

impl Scanner {
    pub fn new(config: Arc<Config>, hub: Arc<Hub>, demo: bool, dirs: Dirs, log: Arc<Log>) -> Arc<Scanner> {
        let saver = if demo { None } else { Some(ScoreboardSaver::new(dirs.scoreboards(), log.clone())) };
        let names = Arc::new(NameReader::new(log.clone()));
        Self::with_readers(config, hub, demo, dirs.clone(), log.clone(), names, Arc::new(PostgameReader::new(saver, log.clone())), Arc::new(GameFlowReader::new(&dirs.web, Some(&dirs.data), log)))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_readers(
        config: Arc<Config>,
        hub: Arc<Hub>,
        demo: bool,
        dirs: Dirs,
        log: Arc<Log>,
        names: Arc<NameReader>,
        postgame: Arc<PostgameReader>,
        gameflow: Arc<GameFlowReader>,
    ) -> Arc<Scanner> {
        Arc::new(Scanner {
            config,
            hub,
            names,
            postgame,
            gameflow,
            st: Mutex::new(Shared {
                demo,
                paused: false,
                frame: None,
                raw_frame: None,
                status: "Starting".into(),
                raw: "off",
                colours: json!([null, null, null]),
                fps: 0.0,
                last_status: None,
            }),
            src: Mutex::new(Source { capture: Capture::new(), game: ScreenshotDemo::new(&dirs.web), debounce: HudDebounce::new() }),
            dirs,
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

    /// For the HUD window check (the build's): the demo HUD never hides.
    pub fn set_demo_hides(&self, on: bool) {
        self.src.lock().game.hides = on;
    }

    /// `set_demo(on)`.
    pub fn set_demo(&self, on: bool) {
        {
            let mut src = self.src.lock();
            src.game = ScreenshotDemo::new(&self.dirs.web);
            src.debounce = HudDebounce::new();
        }
        self.st.lock().demo = on;
        self.names.clear();
        self.log.info(if on { "Demo match started" } else { "Reading the game" });
    }

    /// `start()`: the scanner's thread and the readers'.
    pub fn start(self: &Arc<Self>) {
        crate::capture::make_dpi_aware();
        let me = self.clone();
        std::thread::Builder::new().name("scanner".into()).spawn(move || me.run()).expect("thread");
        let me = self.clone();
        std::thread::Builder::new().name("names".into()).spawn(move || me.run_names()).expect("thread");
        let me = self.clone();
        std::thread::Builder::new().name("postgame".into()).spawn(move || me.run_postgame()).expect("thread");
        let me = self.clone();
        std::thread::Builder::new().name("gameflow".into()).spawn(move || me.run_gameflow()).expect("thread");
    }

    pub fn stop(&self) {
        self.stop.set();
    }

    /// `postgame_frame()`: the picture for the end-of-game scoreboard reader:
    /// scaled to 1080p smoothly from the game's own size (the numbers keep
    /// their shape).
    pub fn postgame_frame(&self) -> Option<Arc<Image>> {
        let (frame, raw) = {
            let s = self.st.lock();
            let raw = if s.demo || s.paused { None } else { s.raw_frame.clone() };
            (s.frame.clone(), raw)
        };
        match (raw, &frame) {
            (Some(raw), Some(_)) => Some(Arc::new(smooth_reference(&raw))),
            _ => frame,
        }
    }

    /// `_map_no()`: which map of the series this is: the maps won so far, plus one.
    pub fn map_no(&self) -> Result<i64, PyErr> {
        let cfg = self.config.get();
        let m = crate::py::item(&cfg, "match")?;
        let wins = |side: &str| -> Result<i64, PyErr> {
            let w = get(crate::py::item(m, side)?, "wins");
            if truthy(w) {
                crate::py::to_int(w)
            } else {
                Ok(0)
            }
        };
        Ok(wins("left")? + wins("right")? + 1)
    }

    /// `info()`.
    pub fn info(&self) -> Value {
        let state = self.hub.state();
        let s = self.st.lock();
        let (demo, status, raw, colours, fps) = (s.demo, s.status.clone(), s.raw, s.colours.clone(), s.fps);
        drop(s);
        json!({"demo": demo, "status": status, "hud": state["hud"], "raw": raw, "colours": colours,
            "fps": crate::py_round1(fps), "spectated": state["spectated"], "spec": state["spec"],
            "names": self.names.info(), "postgame": self.postgame.info(), "gameflow": self.gameflow.info()})
    }

    pub fn status(&self) -> String {
        self.st.lock().status.clone()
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
                // keep going: one bad read mustn't stop the overlay
                self.set_status(&format!("Read error: {}", e.repr()));
            }
            frames += 1;
            if t0 - counted_at >= 1.0 {
                self.st.lock().fps = frames as f64 / (t0 - counted_at);
                frames = 0;
                counted_at = t0;
            }
            let p = get(get(&cfg, "capture"), "poll_ms");
            let ms = if truthy(p) { crate::py::to_int(p).unwrap_or(33) } else { 33 };
            let poll = ms.max(5) as f64 / 1000.0;
            self.stop.wait((poll - (monotonic() - t0)).max(0.003));
        }
    }

    /// `step(cfg, now)`: one picture read.
    pub fn step(&self, cfg: &Value, t: f64) -> Result<(), PyErr> {
        let demo = self.demo();
        let mut src = self.src.lock();
        let (frame, status) = if demo {
            match src.game.grab(t) {
                Ok((f, s)) => (Some(f), s),
                Err(e) => {
                    drop(src);
                    return Err(PyErr::new("FileNotFoundError", e.to_string()));
                }
            }
        } else {
            let (f, s) = src.capture.grab(get(cfg, "capture"), t);
            (f.map(Arc::new), s)
        };
        let raw_frame = src.capture.raw.clone();
        drop(src);
        self.set_status(&status);
        {
            let mut s = self.st.lock();
            s.frame = frame.clone();
            s.raw_frame = raw_frame;
        }
        let (raw, colours): (&'static str, Value) = match &frame {
            None => ("off", json!([null, null, null])),
            Some(f) => {
                let det = crate::py::item(cfg, "detector")?;
                let enabled = det.get("enabled").map_or(true, truthy);
                let (r, c) = detect::hud_reading(f, cfg)?;
                (if enabled { r } else { "on" }, json!(c))
            }
        };
        {
            let mut s = self.st.lock();
            s.raw = raw;
            s.colours = colours;
        }
        let hud = self.src.lock().debounce.feed(raw, t);
        let spec = match &frame {
            Some(f) if hud == "on" => detect::spectated(f, cfg)?,
            _ => vec![false; 8],
        };
        let (names, card) = self.names.names();
        let row = if hud == "on" { spectated_row(&spec, &names, &card) } else { -1 };
        let spec_name = if row >= 0 && !names[row as usize].is_empty() {
            names[row as usize].clone()
        } else if hud == "on" {
            card
        } else {
            String::new()
        };
        self.hub.publish(json!({"hud": hud, "spectated": spec, "names": names, "spec": row, "spec_name": spec_name}));
        Ok(())
    }

    /// `NameReader._run`.
    fn run_names(&self) {
        while !self.stop.wait(crate::names::READ_EVERY) {
            let cfg = self.config.get();
            if !get(&cfg, "names").get("enabled").map_or(true, truthy) {
                continue;
            }
            if self.demo() && !self.names.available() {
                self.names.set_demo();
                continue;
            }
            let frame = self.frame();
            let hud = self.hub.hud();
            let Some(frame) = frame else { continue };
            if hud != "on" || !self.names.available() {
                continue;
            }
            let Some(ocr) = self.names.ocr() else { continue };
            if let Err(e) = self.names.read(&frame, &cfg, ocr.as_ref()) {
                // (keep going: the next picture may read)
                self.names.set_status(format!("Read error: {}", e.repr()));
            }
        }
    }

    /// `PostgameReader._run`.
    fn run_postgame(&self) {
        while !self.stop.wait(crate::postgame::READ_EVERY) {
            let cfg = self.config.get();
            if !get(&cfg, "postgame").get("enabled").map_or(true, truthy) {
                continue;
            }
            let hud = self.hub.hud();
            let t = now();
            if !self.postgame.tick_hud(&hud, t) {
                continue;
            }
            let Some(frame) = self.postgame_frame() else { continue };
            if let Err(e) = self.postgame.look(&frame, get(&cfg, "match"), self.names.as_ref(), t) {
                // (keep going: the next picture may read)
                self.postgame.set_status(format!("Read error: {}", e));
            }
        }
    }

    /// `GameFlowReader._run`.
    fn run_gameflow(&self) {
        while !self.stop.is_set() {
            let fast = self.gameflow.state() == "countdown";
            self.stop.wait(if fast { 0.1 } else { 0.5 });
            let cfg = self.config.get();
            let map_no = match self.map_no() {
                Ok(n) => n,
                Err(e) => {
                    self.gameflow.set_status(format!("Read error: {}", e.repr()));
                    continue;
                }
            };
            let g = get(&cfg, "gameflow");
            self.gameflow.tick(g, map_no, &self.names, self.frame(), &self.hub.hud());
        }
    }
}
