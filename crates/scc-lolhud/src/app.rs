//! Port of apps/lolhud/lolhud/app.py's `HudApp`: the running app. It polls
//! the game, keeps the latest HUD state, and holds everything the web server
//! (see [`crate::server`]) serves and changes: the draft, the player cams,
//! match time, the GFX Engine link, Custom design.

use crate::cams::{CamHub, Director};
use crate::config::{Config, Dirs};
use crate::cooldowns::CooldownTracker;
use crate::draft::{play_recording, DraftFeed, DraftReader};
use crate::gold::{self, DataDragon};
use crate::matchtime::{self, MatchSync, ReplayClient};
use crate::net;
use crate::ocr::ScreenGold;
use crate::outputs::FileWriter;
use crate::overlay_window::OverlayWindow;
use crate::postgame::{self, PostGameReader};
use crate::py::{self, fnum, round_n};
use crate::source::{DemoSource, LiveClientSource, Source};
use crate::state::{build_state, Extra, SeenObjectives};
use crate::{fearless, profiles};
use parking_lot::{Mutex, RwLock};
use regex::Regex;
use scc_core::log::Log;
use scc_core::pyjson::{dumps, py_str, truthy};
use scc_core::util::{get, now};
use scc_hudbuilder::HudBuilderApp;
use scc_shared::enginelink::{self, EngineLink, Options};
use scc_shared::remoteaccess::{self, WatchStop};
use scc_shared::updater::Updater;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::thread::JoinHandle;

/// Draft overlay looks ("draft profiles"): id -> (name, page in web/).
pub const DRAFT_LAYOUTS: [(&str, &str, &str); 3] = [
    ("europe", "Europe (lol-pick-ban-ui)", "draft.html"),
    ("lec", "LEC", "draft-lec.html"),
    ("scc27", "SCC 2027 (fearless)", "draft-scc27.html"),
];

pub fn draft_page(layout: &str) -> &'static str {
    DRAFT_LAYOUTS.iter().find(|(k, _, _)| *k == layout).unwrap_or(&DRAFT_LAYOUTS[0]).2
}

/// `lan_ip()`: this PC's address on the local network (no traffic is sent).
pub fn lan_ip() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("10.255.255.255:1").ok()?;
    s.local_addr().ok().map(|a| a.ip().to_string())
}

/// `cfg[key]` of a sub-object, or Null.
fn sub<'a>(cfg: &'a Value, a: &str, b: &str) -> &'a Value {
    get(get(cfg, a), b)
}

/// `d.get(key, default)`: the default only when the key is missing.
fn get_or(v: &Value, key: &str, default: Value) -> Value {
    v.get(key).cloned().unwrap_or(default)
}

/// `(x.get(key) or {})`.
fn or_obj(v: Option<&Value>) -> Value {
    match v {
        Some(x) if truthy(x) => x.clone(),
        _ => json!({}),
    }
}

/// `re.sub(r"[^A-Za-z0-9._-]", "_", os.path.basename(name or default))`.
pub fn safe_name(filename: &Value, default: &str, extra_space: bool) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    static RE_SP: OnceLock<Regex> = OnceLock::new();
    let raw = if truthy(filename) { py_str(filename) } else { default.to_string() };
    // (os.path.basename: on Windows "\\" splits too)
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("").to_string();
    let base = if cfg!(windows) { base } else { raw.rsplit('/').next().unwrap_or("").to_string() };
    let re = if extra_space {
        RE_SP.get_or_init(|| Regex::new(r"[^A-Za-z0-9._ -]").unwrap())
    } else {
        RE.get_or_init(|| Regex::new(r"[^A-Za-z0-9._-]").unwrap())
    };
    re.replace_all(&base, "_").into_owned()
}

/// `os.path.splitext(name)[1].lower()`.
pub fn ext_of(name: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    let stem_start = base.len() - base.trim_start_matches('.').len();
    match base[stem_start..].rfind('.') {
        Some(i) => base[stem_start + i..].to_lowercase(),
        None => String::new(),
    }
}

/// `base64.b64decode(data)` (Python's: non-alphabet characters dropped, padding checked).
pub fn b64decode(data: &Value) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let text = match data {
        Value::String(s) => s.clone(),
        other => return Err(format!("argument should be a bytes-like object or ASCII string, not '{}'", py_type(other))),
    };
    if !text.is_ascii() {
        return Err("string argument should contain only ASCII characters".into());
    }
    let clean: String = text.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '/' || *c == '=').collect();
    // (stops at the first padding that ends a quantum, as binascii does)
    let body: String = clean.trim_end_matches('=').chars().filter(|c| *c != '=').collect();
    let n = body.len();
    if n % 4 == 1 {
        return Err(format!(
            "Invalid base64-encoded string: number of data characters ({}) cannot be 1 more than a multiple of 4",
            n
        ));
    }
    let pad = (4 - n % 4) % 4;
    let have_pad = clean.len() - clean.trim_end_matches('=').len();
    if have_pad < pad {
        return Err("Incorrect padding".into());
    }
    base64::engine::general_purpose::STANDARD_NO_PAD.decode(body.as_bytes()).map_err(|e| e.to_string())
}

pub fn py_type(v: &Value) -> &'static str {
    match v {
        Value::Array(_) => "list",
        Value::String(_) => "str",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::Bool(_) => "bool",
        Value::Null => "NoneType",
        Value::Object(_) => "dict",
    }
}

/// The game being played, for telling when it's really over (not the API
/// gone for a moment, or a game left in its first minutes).
#[derive(Default, Clone)]
struct Playing {
    /// when it was first seen: its name for the GFX Engine
    since: f64,
    /// the game's own clock
    clock: f64,
    /// the game said it ended
    ended: bool,
}

/// What a refresh keeps between polls (`_log_changes`' memory and the
/// readers that build_state updates).
struct Core {
    raw: Option<Value>,
    seen_objectives: SeenObjectives,
    cooldowns: CooldownTracker,
    dragon_banner_at: f64,
    /// (the players' fields of the last game, and when it ended)
    last_game: Option<(Map<String, Value>, Option<f64>)>,
    playing: Playing,
    was_connected: Option<bool>,
    last_error: Option<String>,
    seen_unknown: HashSet<String>,
    tower_warned: bool,
}

/// The state the pages read.
pub struct Shown {
    pub state: Value,
    pub updated_at: f64,
    pub fetched_at: f64,
}

/// The web servers (`Server`): http and its https twin.
pub struct Servers {
    pub http: scc_core::http::Server,
    pub https: Option<scc_core::http::Server>,
    pub host: String,
    pub port: u16,
    pub https_port: Option<u16>,
    pub want_https: Option<u16>,
}

impl Servers {
    pub fn stop(&self) {
        self.http.stop();
        if let Some(s) = &self.https {
            s.stop();
        }
    }
}

type DemoThread = (JoinHandle<()>, Arc<AtomicBool>);

pub struct HudApp {
    pub config: Arc<Config>,
    pub dirs: Dirs,
    pub log: Arc<Log>,
    mode: Mutex<String>,
    demo_speed: Mutex<f64>,
    source: Mutex<Box<dyn Source>>,
    pub ddragon: Arc<DataDragon>,
    writer: FileWriter,
    core: Mutex<Core>,
    pub shown: RwLock<Shown>,
    pub screen_gold: Arc<ScreenGold>,
    pub updater: Updater,
    /// the desktop app's HUD-over-the-game window
    pub overlay_window: Mutex<Option<Arc<OverlayWindow>>>,
    /// Custom design: HUD Builder, built in
    pub builder: Mutex<Option<Arc<HudBuilderApp>>>,
    /// an animation the control panel asked to see
    pub preview: Mutex<Value>,
    /// "gfx" runs the HUD; "observer" only shows another PC's HUD over the
    /// game here, so it stops reading the game. None until one is picked.
    role: Mutex<Option<String>>,
    pub cams: CamHub,
    pub director: Arc<Director>,
    gfx_roster: Mutex<(f64, Option<Value>)>,
    pub draft_feed: DraftFeed,
    pub draft_reader: Arc<DraftReader>,
    pub postgame: Arc<PostGameReader>,
    draft_demo: Mutex<Option<DemoThread>>,
    /// the live draft once all ten picks are in (for fearless)
    finished_draft: Mutex<Option<Value>>,
    pub match_sync: MatchSync,
    stopped: Arc<AtomicBool>,
    stop_signal: scc_core::signal::Signal,
    pub engine: Arc<EngineLink>,
    pub server: Mutex<Option<Servers>>,
    pub browser_watch: Mutex<Option<WatchStop>>,
}

impl HudApp {
    /// `HudApp(config, source, mode)`.
    pub fn new(config: Config, dirs: Dirs, source: Option<Box<dyn Source>>, mode: &str) -> Arc<HudApp> {
        let config = Arc::new(config);
        let log = scc_core::log::get(crate::config::FOLDER);
        let cfg = config.get();
        let api_url = py_str(get(&cfg, "api_url"));
        let demo_speed = source.as_ref().and_then(|s| s.speed()).unwrap_or(8.0);
        let source: Box<dyn Source> = source.unwrap_or_else(|| Box::new(LiveClientSource::new(&api_url)));
        let out_dir = config.output_dir();
        let ddragon = DataDragon::new(&out_dir, true);
        let state = build_state(None, &cfg, &dirs, Extra { ddragon: Some(&ddragon), ..Default::default() });
        Arc::new_cyclic(|me: &Weak<HudApp>| {
            let mut updater = Updater::new(dirs.data.clone(), Some(log.clone()));
            updater.name = Some("League HUD".into());
            let w = me.clone();
            let roster: crate::cams::RosterFn = Box::new(move || w.upgrade().and_then(|a| a.director_roster()));
            let w = me.clone();
            let send: crate::cams::SendFn = Box::new(move |focus, seen| match w.upgrade() {
                Some(a) => a.director_send(focus, seen),
                None => Ok(()),
            });
            let director = Director::new(config.clone(), roster, send);
            let w = me.clone();
            *director.enabled.lock() = Box::new(move || {
                w.upgrade()
                    .map(|a| {
                        truthy(&a.config.with(|c| sub(c, "cams", "director").clone()))
                            && matches!(a.role().as_deref(), Some("gfx") | Some("observer"))
                    })
                    .unwrap_or(false)
            });
            let w = me.clone();
            let draft_send: crate::draft::DraftSend = Box::new(move |d| {
                if let Some(a) = w.upgrade() {
                    a.draft_send(d)
                }
            });
            let c = config.clone();
            let paths = move || league_paths(&c);
            let draft_reader = DraftReader::new(draft_send, Box::new(paths.clone()), log.clone());
            let postgame = PostGameReader::new(Box::new(paths), log.clone());
            let (w_snap, w_apply, w_swap) = (me.clone(), me.clone(), me.clone());
            let (c_load, c_save) = (config.clone(), config.clone());
            let opts = Options {
                source: "League HUD".into(),
                game: "lol".into(),
                snapshot: Box::new(move || match w_snap.upgrade() {
                    Some(a) => Ok(a.engine_snapshot()),
                    None => Err("the HUD stopped".into()),
                }),
                apply_global: Box::new(move |g, fetch| match w_apply.upgrade() {
                    Some(a) => a.engine_apply_global(g, fetch),
                    None => Err("the HUD stopped".into()),
                }),
                load: Box::new(move || c_load.key("gfx_engine")),
                save: Box::new(move |d| {
                    let _ = c_save.update(&json!({"gfx_engine": d}));
                }),
                log: None,
                follow: true,
                swap: Some(Box::new(move || {
                    if let Some(a) = w_swap.upgrade() {
                        a.swap_teams(false);
                    }
                })),
            }
            .log_to(log.clone());
            HudApp {
                screen_gold: Arc::new(ScreenGold::new(config.clone(), log.clone(), &dirs.data)),
                writer: FileWriter::new(&out_dir),
                mode: Mutex::new(mode.to_string()),
                demo_speed: Mutex::new(demo_speed),
                source: Mutex::new(source),
                ddragon: ddragon.clone(),
                core: Mutex::new(Core {
                    raw: None,
                    seen_objectives: SeenObjectives::new(),
                    cooldowns: CooldownTracker::new(),
                    dragon_banner_at: 0.0,
                    last_game: None,
                    playing: Playing::default(),
                    was_connected: None,
                    last_error: None,
                    seen_unknown: HashSet::new(),
                    tower_warned: false,
                }),
                shown: RwLock::new(Shown { state, updated_at: 0.0, fetched_at: now() }),
                updater,
                overlay_window: Mutex::new(None),
                builder: Mutex::new(None),
                preview: Mutex::new(Value::Null),
                role: Mutex::new(None),
                cams: CamHub::new(log.clone()),
                director,
                gfx_roster: Mutex::new((0.0, None)),
                draft_feed: DraftFeed::new(),
                draft_reader,
                postgame,
                draft_demo: Mutex::new(None),
                finished_draft: Mutex::new(None),
                match_sync: MatchSync::new(ReplayClient::new(&api_url), log.clone()),
                stopped: Arc::new(AtomicBool::new(false)),
                stop_signal: scc_core::signal::Signal::new(),
                engine: EngineLink::start(opts),
                server: Mutex::new(None),
                browser_watch: Mutex::new(None),
                config,
                dirs,
                log,
            }
        })
    }

    pub fn cfg(&self) -> Value {
        self.config.get()
    }

    pub fn mode(&self) -> String {
        self.mode.lock().clone()
    }

    pub fn demo_speed(&self) -> f64 {
        *self.demo_speed.lock()
    }

    pub fn role(&self) -> Option<String> {
        self.role.lock().clone()
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// `self._stop.wait(secs)`: true when stopped.
    pub fn stop_wait(&self, secs: f64) -> bool {
        let deadline = scc_core::util::monotonic() + secs;
        loop {
            if self.is_stopped() {
                return true;
            }
            let left = deadline - scc_core::util::monotonic();
            if left <= 0.0 {
                return false;
            }
            self.stop_signal.wait(std::time::Duration::from_secs_f64(left));
        }
    }

    /// The port the web server listens on.
    pub fn port(&self) -> u16 {
        if let Some(s) = self.server.lock().as_ref() {
            return s.port;
        }
        scc_core::util::int(&self.config.key("http_port"), 8777) as u16
    }

    /// `set_mode(mode, speed)`: switch between the real game ("live") and a
    /// simulated one ("demo").
    pub fn set_mode(&self, mode: &Value, speed: Option<&Value>) -> Result<(), String> {
        if let Some(sp) = speed.filter(|s| truthy(s)) {
            *self.demo_speed.lock() = py::float_strict(sp)?;
        }
        let m = match mode {
            Value::String(s) if s == "demo" || s == "live" => s.clone(),
            other => return Err(format!("Unknown mode {}", py::repr(other))),
        };
        if m == "demo" {
            let speed = self.demo_speed();
            *self.source.lock() = Box::new(DemoSource::new(speed, 0.0, None));
            self.log.info(format!("Demo game started ({}x speed)", py::fmt_g(speed)));
        } else {
            let url = py_str(&self.config.key("api_url"));
            *self.source.lock() = Box::new(LiveClientSource::new(&url));
            self.log.info("Reading the live game");
        }
        *self.mode.lock() = m;
        self.core.lock().was_connected = None;
        self.refresh(true);
        Ok(())
    }

    /// `refresh(fetch)`: reads the game (when fetch) and builds the HUD's state.
    pub fn refresh(&self, fetch: bool) {
        let fetched = if fetch {
            let raw = self.source.lock().fetch();
            self.shown.write().fetched_at = now(); // when the game reported game_time
            Some(raw)
        } else {
            None
        };
        let last_error = self.source.lock().last_error();
        let live = self.mode() == "live";
        let cfg = self.cfg();
        let mut core = self.core.lock();
        if let Some(raw) = fetched {
            core.raw = raw;
        }
        let (element, seen_at) = self.screen_gold.dragon_spawned();
        if live && seen_at != 0.0 && seen_at != core.dragon_banner_at {
            // A dragon's spawn banner was just read: note it at this game time.
            core.dragon_banner_at = seen_at;
            let game_time = py::float(core.raw.as_ref().and_then(|r| r.get("gameData")).and_then(|g| g.get("gameTime")));
            core.seen_objectives.spawned = Some((element, game_time));
        }
        let (sg, sc, sb) = if live {
            (self.screen_gold.fresh(), self.screen_gold.fresh_counts(), self.screen_gold.fresh_bars())
        } else {
            (None, None, None)
        };
        let Core { raw, seen_objectives, cooldowns, .. } = &mut *core;
        let mut state = build_state(
            raw.as_ref(),
            &cfg,
            &self.dirs,
            Extra {
                ddragon: Some(&self.ddragon),
                screen_gold: sg.as_ref(),
                screen_counts: sc.as_ref(),
                seen_objectives: Some(seen_objectives),
                screen_bars: sb.as_ref(),
                cooldowns: Some(cooldowns),
            },
        );
        state["detail"]["error"] = last_error.clone().map(Value::String).unwrap_or(Value::Null);
        let connected = truthy(get(&state["detail"], "connected"));
        if live && connected && truthy(get(&state["fields"], "P1 NAME")) {
            let players: Map<String, Value> = state["fields"]
                .as_object()
                .map(|f| {
                    f.iter()
                        .filter(|(k, _)| k.starts_with('P') && k.as_bytes().get(1).map(|b| b.is_ascii_digit()).unwrap_or(false))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let clock = py::float(core.raw.as_ref().and_then(|r| r.get("gameData")).and_then(|g| g.get("gameTime")));
            let ended = core
                .raw
                .as_ref()
                .and_then(|r| r["events"]["Events"].as_array())
                .is_some_and(|evs| evs.iter().any(|e| e["EventName"] == "GameEnd"));
            let away = matches!(&core.last_game, Some((_, Some(t))) if now() - t > 600.0);
            if core.playing.since == 0.0 || clock + 30.0 < core.playing.clock || (core.playing.ended && !ended) || away {
                core.playing = Playing { since: now(), ..Default::default() };
            }
            core.playing.clock = clock;
            core.playing.ended = ended;
            core.last_game = Some((players, None));
        } else if let Some((_, ended @ None)) = core.last_game.as_mut() {
            *ended = Some(now());
        }
        if let Some(f) = state["fields"].as_object() {
            self.writer.write(f);
        }
        if fetch {
            self.log_changes(&mut core, &state, last_error);
        }
        drop(core);
        let mut shown = self.shown.write();
        shown.state = state;
        shown.updated_at = now();
    }

    fn log_changes(&self, core: &mut Core, state: &Value, error: Option<String>) {
        let detail = &state["detail"];
        let connected = truthy(get(detail, "connected"));
        if Some(connected) != core.was_connected && !connected {
            self.screen_gold.reset(); // next game starts from scratch
            core.seen_objectives.reset();
            core.cooldowns.reset();
            core.tower_warned = false;
        }
        if Some(connected) != core.was_connected {
            if connected {
                self.log.info(format!("Game connected ({})", py_str(get(&state["fields"], "TIMER"))));
            } else if core.was_connected.is_some() {
                self.log.info("Game disconnected - waiting for the next game");
            }
            core.was_connected = Some(connected);
        }
        if let Some(e) = error.as_ref().filter(|e| !e.is_empty()) {
            if Some(e) != core.last_error.as_ref() {
                self.log.warn(e.clone());
            }
        }
        core.last_error = error;
        let mismatch: Vec<(String, Value, Value)> = get(detail, "tower_check")
            .as_object()
            .map(|o| {
                o.iter()
                    .filter_map(|(t, v)| {
                        let (e, b) = (get_idx(v, 0), get_idx(v, 1));
                        if e != b {
                            Some((t.clone(), e, b))
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !mismatch.is_empty() && !core.tower_warned {
            core.tower_warned = true;
            let parts: Vec<String> = mismatch.iter().map(|(t, e, b)| format!("{} events {} vs bar {}", t, py::repr(e), py::repr(b))).collect();
            self.log.warn(format!(
                "Tower events disagree with the top bar (using the top bar): {}. Tower events seen: {}",
                parts.join(", "),
                py::repr(detail.get("turret_events").unwrap_or(&Value::Null))
            ));
        }
        let unknown = get(detail, "unknown_events").as_array().cloned().unwrap_or_default();
        if unknown.is_empty() {
            return;
        }
        let mut events: Map<String, Value> = Map::new();
        if let Some(list) = core.raw.as_ref().and_then(|r| r.get("events")).and_then(|e| e.get("Events")).and_then(Value::as_array) {
            for e in list {
                let k = e.get("EventName").map(py_str).unwrap_or_else(|| "None".into());
                events.insert(k, e.clone());
            }
        }
        for name in unknown {
            let name = py_str(&name);
            if core.seen_unknown.insert(name.clone()) {
                if name.contains("(team unknown)") {
                    self.log.warn(format!("Couldn't tell which team took: {}", name));
                } else {
                    // Include one example, so the HUD can learn to use it.
                    let ex = events.get(&name).cloned().unwrap_or(json!({}));
                    self.log.warn(format!("New game event not used yet: {} {}", name, dumps(&ex)));
                }
            }
        }
    }

    /// `_gfx_base()` where Python lets the ValueError out: the message.
    fn gfx_base_or_err(&self) -> Result<String, String> {
        let u = self.config.key("observer_url");
        let text = if truthy(&u) { py_str(&u) } else { String::new() };
        crate::overlay_window::gfx_base_url(&text)
    }

    /// Who's playing: from this PC's game, or the GFX PC's on an observer.
    fn director_roster(&self) -> Option<Value> {
        if self.role().as_deref() != Some("observer") {
            return self.shown.read().state["detail"].get("roster").cloned();
        }
        let (at, roster) = self.gfx_roster.lock().clone();
        if now() - at <= 2.0 {
            return roster;
        }
        let roster = self
            .gfx_base_or_err()
            .ok()
            .and_then(|b| net::get_json(&format!("{}/api/state", b), 3.0).ok())
            .and_then(|s| s.get("detail").and_then(|d| d.get("roster")).cloned());
        *self.gfx_roster.lock() = (now(), roster.clone());
        roster
    }

    fn director_send(&self, focus: Value, seen: Value) -> Result<(), String> {
        if self.role().as_deref() == Some("observer") {
            let base = self.gfx_base_or_err().map_err(|e| format!("Couldn't reach the GFX PC: {}", e))?;
            net::post_json(&format!("{}/api/cams/focus", base), &json!({"focus": focus, "seen": seen}), 3.0)
                .map_err(|e| format!("Couldn't reach the GFX PC: {}", e.reason()))?;
        } else {
            self.cams.report(&focus, seen, "screen");
        }
        Ok(())
    }

    /// `director_test()`: one read of the name tags, with a picture of what was found.
    pub fn director_test(&self) -> Value {
        let (focus, seen, image, lines) = match self.director.read_once() {
            Ok(r) => r,
            Err(e) => return json!({"ok": false, "error": e}),
        };
        let mut shot = image.to_rgb();
        for (_, (x, y, w, h)) in &lines {
            shot.rectangle(x - 2.0, y - 2.0, x + w + 2.0, y + h + 2.0, [255, 210, 0], 2);
        }
        for p in &seen {
            let colour = if get(p, "side") == "left" { [49, 195, 146] } else { [227, 71, 90] };
            let (x, y) = (py::float(p.get("x")), py::float(p.get("y")));
            shot.ellipse(x - 14.0, y - 14.0, x + 14.0, y + 14.0, colour, 4);
        }
        let shot = shot.thumbnail(960, 540);
        use base64::Engine;
        let jpg = shot.jpeg(80);
        let texts: Vec<Value> = lines.iter().take(40).map(|(t, _)| json!(t)).collect();
        json!({"ok": true, "focus": focus, "seen": seen, "lines": texts,
               "image": format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(jpg))})
    }

    // --- the draft ------------------------------------------------------

    /// A reading of this PC's champ select: here, or to the GFX PC.
    fn draft_send(&self, draft: Option<Value>) {
        if self.role().as_deref() == Some("observer") {
            let r = self.gfx_base_or_err().and_then(|b| {
                net::post_json(&format!("{}/api/draft/ingest", b), &json!({"draft": draft}), 3.0).map_err(|e| e.reason())
            });
            if let Err(e) = r {
                self.draft_reader.set_status(format!("Couldn't send the draft to the GFX PC: {}", e));
            }
        } else {
            self.push_draft(draft.as_ref(), "this PC");
        }
    }

    /// `push_draft(draft, source)`: a reading of champ select (this PC's or
    /// an observer's). A finished draft goes into the series' fearless
    /// history when the lobby closes.
    pub fn push_draft(&self, draft: Option<&Value>, source: &str) {
        self.draft_feed.push(draft, source, None);
        if source == "demo" {
            return; // (the demo draft isn't part of the series)
        }
        match draft {
            Some(d) => {
                if fearless::complete(Some(d)) {
                    *self.finished_draft.lock() = Some(d.clone());
                } else {
                    let any = ["blue", "red"].iter().any(|side| {
                        get(d, side)
                            .get("picks")
                            .and_then(Value::as_array)
                            .map(|ps| ps.iter().any(|p| py::int(p.get("champion")) != 0))
                            .unwrap_or(false)
                    });
                    if !any {
                        *self.finished_draft.lock() = None; // a new lobby
                    }
                }
            }
            None => {
                let done = self.finished_draft.lock().take();
                if let Some(d) = done {
                    let _ = self.record_fearless(Some(d));
                }
            }
        }
    }

    /// `record_fearless(draft)`: adds a finished draft (default: the latest
    /// one read) to the fearless history.
    pub fn record_fearless(&self, draft: Option<Value>) -> Result<Vec<Value>, String> {
        let draft = draft.or_else(|| self.finished_draft.lock().clone()).or_else(|| self.draft_feed.latest());
        if !fearless::complete(draft.as_ref()) {
            return Err("There's no finished draft to add (all ten champions locked in)".into());
        }
        let cfg = self.cfg();
        let (games, added) = fearless::add(cfg.get("fearless").and_then(|f| f.get("games")), fearless::game_of(draft.as_ref().unwrap(), &cfg));
        if added {
            self.config.update(&json!({"fearless": {"games": games}})).map_err(|e| e.to_string())?;
            let (a, b) = fearless::sides(&cfg);
            self.log.info(format!("Fearless: game {}'s picks kept ({} vs {})", games.len(), a, b));
        }
        Ok(games)
    }

    /// `series_check(before)`: back to 0-0 in the series: a new series, so a
    /// new fearless history.
    pub fn series_check(&self, before: &Value) {
        let cfg = self.cfg();
        let wins = |c: &Value| py::int(sub(c, "left", "wins").into()) + py::int(sub(c, "right", "wins").into());
        if wins(before) > 0 && wins(&cfg) == 0 && truthy(sub(&cfg, "fearless", "games")) {
            let _ = self.config.update(&json!({"fearless": {"games": []}}));
            self.log.info("Fearless: series score back to 0-0, earlier games' picks cleared");
        }
    }

    pub fn set_draft_read(&self, on: bool) -> Result<(), String> {
        self.config.update(&json!({"draft": {"read": on}})).map_err(|e| e.to_string())?;
        self.draft_reader.set_enabled(on);
        self.log.info(if on { "Reading champ select on this PC" } else { "Stopped reading champ select" });
        Ok(())
    }

    pub fn draft_demo_alive(&self) -> bool {
        self.draft_demo.lock().as_ref().map(|(t, _)| !t.is_finished()).unwrap_or(false)
    }

    /// `draft_demo(on)`: play the recorded tournament draft into the feed (or stop it).
    pub fn draft_demo(self: &Arc<Self>, on: bool) {
        if let Some((_, stop)) = self.draft_demo.lock().take() {
            stop.store(true, Ordering::SeqCst);
        }
        if !on {
            self.draft_feed.push(None, "demo", None);
            return;
        }
        let path = self.dirs.web.join("draft").join("demo-draft.json");
        let stop = Arc::new(AtomicBool::new(false));
        self.draft_feed.clear();
        let w = Arc::downgrade(self);
        let st = stop.clone();
        let t = std::thread::Builder::new()
            .name("lol-draft-demo".into())
            .spawn(move || {
                let send = |d: Option<Value>| {
                    if let Some(a) = w.upgrade() {
                        a.draft_feed.push(d.as_ref(), "demo", None);
                    }
                };
                let _ = play_recording(&path, &send, &st, 1.0);
            })
            .expect("thread");
        *self.draft_demo.lock() = Some((t, stop));
        self.log.info("Demo draft started (a recorded tournament draft, about 4 minutes)");
    }

    pub fn draft_delay(&self) -> f64 {
        self.config.with(|c| {
            let d = get(c, "draft");
            if truthy(get(d, "delay_on")) {
                py::float(d.get("delay"))
            } else {
                0.0
            }
        })
    }

    pub fn draft_layout(&self) -> String {
        self.config.with(|c| {
            let l = sub(c, "draft", "layout");
            let l = if truthy(l) { py_str(l) } else { "europe".into() };
            if DRAFT_LAYOUTS.iter().any(|(k, _, _)| *k == l) {
                l
            } else {
                "europe".into()
            }
        })
    }

    fn champ(&self, key: &Value) -> Value {
        let c = if truthy(key) { self.ddragon.champion(key) } else { None };
        c.filter(truthy).unwrap_or_else(|| json!({}))
    }

    /// `draft_view()`: the draft overlay's state: the (delayed) draft with
    /// names and images, the teams and what to show.
    pub fn draft_view(&self) -> Value {
        let cfg = self.cfg();
        let d = or_obj(cfg.get("draft"));
        let mut view = self.draft_feed.view(self.draft_delay());
        let dd = &self.ddragon;
        if truthy(get(&view, "active")) {
            for side in ["blue", "red"] {
                if let Some(picks) = view[side]["picks"].as_array_mut() {
                    for p in picks {
                        p["champion"] = self.champ(&p["champion"]);
                        p["spell1"] = json!(dd.spell_icon(&p["spell1"]));
                        p["spell2"] = json!(dd.spell_icon(&p["spell2"]));
                    }
                }
                if let Some(bans) = view[side]["bans"].as_array_mut() {
                    for b in bans {
                        b["champion"] = self.champ(&b["champion"]);
                    }
                }
            }
        }
        let (blue, red) = if truthy(get(&cfg, "swap_sides")) { ("right", "left") } else { ("left", "right") };
        let adjust = or_obj(d.get("logo_adjust"));
        let team = |side: &str| {
            let t = get(&cfg, side);
            json!({"name": get_or(t, "name", json!("")), "tricode": get_or(t, "tricode", json!("")),
                   "logo": get_or(t, "logo", json!("")), "color": get_or(t, "color", json!("")),
                   "score": get_or(t, "wins", json!(0)), "coach": get_or(&d, &format!("coach_{}", side), json!("")),
                   "logo_adjust": or_obj(adjust.get(side))})
        };
        // The game's patch (Data Dragon 15.20.1 is patch 25.20).
        let version = dd.version();
        let ver: Vec<&str> = version.split('.').collect();
        let patch = if ver.len() > 1 && py::isdigit(ver[0]) && ver[0].parse::<i64>().map(|v| v < 20).unwrap_or(false) {
            format!("{}.{}", ver[0].parse::<i64>().unwrap() + 10, ver[1])
        } else {
            ver.iter().take(2).copied().collect::<Vec<_>>().join(".")
        };
        let fl = or_obj(cfg.get("fearless"));
        let demo = self.draft_demo_alive();
        let champ = |k: &Value| -> Option<Value> { Some(self.champ(k)).filter(truthy) };
        let mut fview = fearless::view(fl.get("games"), &cfg, &champ, demo);
        fview["show"] = get_or(&fl, "show", json!(true));
        let logo = d.get("logo").filter(|l| truthy(l)).cloned().unwrap_or(json!("assets/logos/scc.png"));
        json!({"draft": view, "layout": self.draft_layout(), "best_of": get_or(&cfg, "best_of", json!(3)), "patch": patch,
               "teams": {"blue": team(blue), "red": team(red)},
               // Earlier games' picks by role, from the second game on (the demo shows a sample).
               "fearless": fview,
               "sponsor": get_or(&d, "sponsor", json!("")),
               "logo": logo, "logo_adjust": or_obj(adjust.get("event")),
               "show": {"score": get_or(&d, "score", json!(true)), "coaches": get_or(&d, "coaches", json!(true)),
                        "spells": get_or(&d, "spells", json!(true)), "team_logos": get_or(&d, "team_logos", json!(true)),
                        "champ_names": get_or(&d, "champ_names", json!(true))},
               "fonts": profiles::hud_fonts(&self.dirs, get(&cfg, "profile")),
               // The draft's background loop behind the middle box ("" none).
               "bg": {"on": truthy(get(&d, "bg_video")), "video": get_or(&d, "bg_video", json!("")),
                      "speed": get_or(&d, "bg_speed", fnum(1.0)), "brightness": get_or(&d, "bg_brightness", fnum(1.0)),
                      "tint": get_or(&d, "bg_tint", json!(true))}})
    }

    /// `save_draft_logo(filename, data)`: the tournament logo for the draft
    /// overlay (stored with the team logos).
    pub fn save_draft_logo(&self, filename: &Value, data: &Value) -> Result<(), String> {
        let name = safe_name(filename, "tournament.png", false);
        if ![".png", ".jpg", ".jpeg", ".webp", ".svg"].contains(&ext_of(&name).as_str()) {
            return Err("The logo must be a PNG, JPG, WEBP or SVG".into());
        }
        let folder = self.dirs.logos();
        std::fs::create_dir_all(&folder).map_err(|e| enginelink::py_oserror(&e))?;
        let bytes = b64decode(data)?;
        std::fs::write(folder.join(&name), bytes).map_err(|e| enginelink::py_oserror(&e))?;
        self.config.update(&json!({"draft": {"logo": format!("assets/logos/{}", name)}})).map_err(|e| e.to_string())?;
        self.log.info(format!("Tournament logo for the draft: {}", name));
        Ok(())
    }

    // --- match time -------------------------------------------------------

    /// `sync_all()`: every client (this PC, the GFX PC and its observers) to 0:00.
    pub fn sync_all(&self) -> Result<Value, String> {
        if self.role().as_deref() == Some("observer") {
            let base = self.gfx_base_or_err().map_err(|e| format!("Couldn't reach the GFX PC: {}", e))?;
            let reply = net::post_json(&format!("{}/api/sync", base), &json!({"time": 0, "scope": "all"}), 3.0)
                .map_err(|e| format!("Couldn't reach the GFX PC: {}", e.reason()))?;
            self.match_sync.set_status("Sent to the GFX PC: all clients to 0:00");
            return Ok(reply);
        }
        Ok(self.match_sync.issue(0.0, "all"))
    }

    /// `sync_gfx_to_me()`: observer: the GFX PC's game to this PC's time,
    /// half a second ahead.
    pub fn sync_gfx_to_me(&self) -> Result<Value, String> {
        if self.role().as_deref() != Some("observer") {
            return Err("This is for the Observer Client".into());
        }
        let mine = self.match_sync.mine_plus(0.5)?;
        let base = self.gfx_base_or_err().map_err(|e| format!("Couldn't reach the GFX PC: {}", e))?;
        let reply = net::post_json(&format!("{}/api/sync", base), &json!({"time": fnum(mine), "scope": "gfx"}), 3.0)
            .map_err(|e| format!("Couldn't reach the GFX PC: {}", e.reason()))?;
        if !truthy(get(&reply, "ok")) {
            let st = get(&reply, "status");
            let er = get(&reply, "error");
            return Err(if truthy(st) {
                py_str(st)
            } else if truthy(er) {
                py_str(er)
            } else {
                "The GFX PC couldn't sync".into()
            });
        }
        let status = format!("GFX PC synced to {} (0.5 s ahead of this PC)", matchtime::fmt(mine));
        self.match_sync.set_status(status.clone());
        self.log.info(status);
        Ok(reply)
    }

    /// `enable_replay_api()` + what the handler / Companion do after it.
    pub fn enable_time_control(&self, companion: bool) -> Result<(), String> {
        let changed = matchtime::enable_replay_api(None)?;
        self.match_sync.set_enabled(Some(true));
        if companion {
            self.match_sync.set_status("Time control on: restart the League client if it was just turned on");
            return Ok(());
        }
        match &changed {
            Some(p) => self.log.info(format!("Time control turned on in {}: restart the League client", p.to_string_lossy())),
            None => self.log.info("Time control was already on in League's game.cfg"),
        }
        self.match_sync.set_status(if changed.is_some() {
            "Turned on: restart the League spectator client"
        } else {
            "Already on in League's game.cfg"
        });
        Ok(())
    }

    // --- the SCC GFX Engine -------------------------------------------------

    /// `_engine_snapshot()`: what the GFX Engine gets: the HUD's fields and the series.
    pub fn engine_snapshot(&self) -> Value {
        let cfg = self.cfg();
        let mut fields = self.shown.read().state["fields"].as_object().cloned().unwrap_or_default();
        // After the game: its players again, with the end-of-game damage and gold.
        let game = self.postgame.game.lock().clone();
        let (last, playing) = {
            let core = self.core.lock();
            (core.last_game.clone(), core.playing.clone())
        };
        let end = self.game_end(&cfg, last.as_ref(), &playing, game.as_ref());
        if let (Some(game), Some((players, Some(ended)))) = (game, last) {
            if py::float(game.get("at")) > ended - 5.0 && !truthy(fields.get("P1 NAME").unwrap_or(&Value::Null)) {
                let mut post = players;
                let dec = py::int(cfg.get("gold_decimals"));
                let sep = py_str(get(&cfg, "decimal_separator"));
                if postgame::apply(&mut post, &game, &|g| gold::format_gold(g, dec, &sep)) >= 5 {
                    for (k, v) in post {
                        fields.insert(k, v);
                    }
                }
            }
        }
        let mut series = Map::new();
        for side in ["left", "right"] {
            let t = get(&cfg, side);
            series.insert(
                side.into(),
                json!({"name": get(t, "name"), "short": get(t, "tricode"), "score": py::int(t.get("wins")), "color": get(t, "color")}),
            );
        }
        let bo = get(&cfg, "best_of");
        series.insert("best_of".into(), json!(if truthy(bo) { py::int(Some(bo)) } else { 3 }));
        let mut out = json!({"fields": fields, "series": series});
        if let Some(end) = end {
            out["game_end"] = end;
        }
        out
    }

    /// The last game, once it's over, for the GFX Engine to save (see
    /// scc-gfxengine's gamelog.rs): from the live game's numbers, then with
    /// the end-of-game screen's damage, gold and winner when the client has
    /// them. The game gone without saying it ended counts after 15 minutes
    /// of play (a remake or a restarted lobby doesn't).
    fn game_end(&self, cfg: &Value, last: Option<&(Map<String, Value>, Option<f64>)>, playing: &Playing, post: Option<&Value>) -> Option<Value> {
        let (players, ended) = last?;
        let at = (*ended)?;
        let mut f = players.clone();
        let mut winner = "";
        let mut read = false;
        if let Some(post) = post.filter(|p| py::float(p.get("at")) > at - 5.0) {
            if postgame::apply(&mut f, post, &|g| py::fmt_g(g)) >= 5 {
                winner = postgame::winner(&f, post);
                read = true;
            }
        }
        let left = playing.clock >= 900.0 && now() - at > 60.0;
        if !(playing.ended || read || left) || self.mode() != "live" {
            return None;
        }
        let kills = |from: usize| -> i64 {
            (from..from + 5).map(|n| py::int(Some(&json!(py_str(f.get(&format!("P{} KDA", n)).unwrap_or(&Value::Null)).split('/').next().unwrap_or(""))))).sum()
        };
        let (left, right) = (kills(1), kills(6));
        f.insert("KILLS LEFT".into(), json!(left));
        f.insert("KILLS RIGHT".into(), json!(right));
        Some(json!({"key": format!("{:.0}", playing.since), "at": at, "map": "", "mode": "", "winner": winner,
                    "teams": {"left": get(get(cfg, "left"), "name"), "right": get(get(cfg, "right"), "name")}, "fields": f}))
    }

    /// `_engine_apply_global(g, fetch)`: the GFX Engine's teams (names, short
    /// names, logos) into the HUD.
    pub fn engine_apply_global(&self, g: &Value, fetch: &enginelink::Fetch) -> Result<String, String> {
        let mut changes = Map::new();
        let mut done: Vec<String> = Vec::new();
        for side in ["left", "right"] {
            let t = or_obj(g.get(side));
            let mut team = Map::new();
            if truthy(get(&t, "name")) {
                team.insert("name".into(), t["name"].clone());
            }
            if truthy(get(&t, "short")) {
                team.insert("tricode".into(), json!(py_str(&t["short"]).chars().take(6).collect::<String>()));
            }
            if truthy(get(&t, "logo_url")) {
                let label = [get(&t, "short"), get(&t, "name")].into_iter().find(|v| truthy(v)).map(py_str).unwrap_or_else(|| side.into());
                let r = fetch(&py_str(&t["logo_url"])).and_then(|blob| {
                    enginelink::save_logo_bytes(&self.dirs.logos(), &format!("engine-{}", label), &blob).map_err(|e| enginelink::py_oserror(&e))
                });
                match r {
                    Ok(name) => {
                        team.insert("logo".into(), json!(format!("assets/logos/{}", name)));
                    }
                    Err(e) => self.log.warn(format!("Couldn't fetch the {} logo from the GFX Engine: {}", side, e)),
                }
            }
            // (the series score: Global's is the one shown)
            let score = match t.get("score") {
                None => String::new(),
                Some(v) => py_str(v),
            };
            if !score.is_empty() && score.chars().all(|c| c.is_ascii_digit()) {
                team.insert("wins".into(), json!(score.parse::<i64>().unwrap_or(0)));
            }
            if !team.is_empty() {
                let what = ["name", "tricode"].iter().find_map(|k| team.get(*k).filter(|v| truthy(v)).map(py_str)).unwrap_or_else(|| "logo".into());
                done.push(format!("{}: {}", side, what));
                changes.insert(side.into(), Value::Object(team));
            }
        }
        if let Some(sp) = self.engine_sponsors(g.get("sponsors"), fetch)? {
            done.push(format!("{} sponsor(s)", sp["sponsors"].as_array().map(|a| a.len()).unwrap_or(0)));
            changes.insert("sponsor_box".into(), sp);
        }
        if changes.is_empty() {
            return Err("The engine's Global configuration has no team names or logos yet".into());
        }
        self.config.update(&Value::Object(changes)).map_err(|e| e.to_string())?;
        self.refresh(false);
        Ok(done.join(", "))
    }

    /// `_engine_sponsors(entries, fetch)`: the GFX Engine's sponsors
    /// downloaded into the sponsors folder, as the sponsor box's settings;
    /// None when the engine sends none (the HUD's own sponsors stay).
    fn engine_sponsors(&self, entries: Option<&Value>, fetch: &enginelink::Fetch) -> Result<Option<Value>, String> {
        let Some(list) = entries.and_then(Value::as_array) else { return Ok(None) };
        let (mut paths, mut white, mut secs) = (Vec::new(), Vec::new(), Vec::new());
        static HTTP: OnceLock<Regex> = OnceLock::new();
        let http = HTTP.get_or_init(|| Regex::new(r"^https?://").unwrap());
        for sp in list {
            if !sp.is_object() || !truthy(get(sp, "logo")) {
                continue;
            }
            let logo = py_str(&sp["logo"]);
            let mut url = if truthy(get(sp, "logo_url")) { py_str(&sp["logo_url"]) } else { logo.clone() };
            if !http.is_match(&url) {
                let base = self.engine.url();
                if base.is_empty() {
                    continue;
                }
                url = format!("{}/{}", base, scc_core::util::quote(logo.trim_start_matches('/')));
            }
            let blob = match fetch(&url) {
                Ok(b) => b,
                Err(e) => {
                    self.log.warn(format!("Couldn't fetch the sponsor {} from the GFX Engine: {}", logo, e));
                    continue;
                }
            };
            let file = logo.split('?').next().unwrap_or("");
            let base = file.rsplit('/').next().unwrap_or("");
            let stem = match base.rfind('.') {
                Some(i) if i > 0 && !base[..i].chars().all(|c| c == '.') => &base[..i],
                _ => base,
            };
            let stem = if stem.is_empty() { "sponsor" } else { stem };
            let name = enginelink::save_logo_bytes(&self.dirs.sponsors(), &format!("engine-{}", stem), &blob).map_err(|e| enginelink::py_oserror(&e))?;
            paths.push(json!(format!("sponsors/{}", name)));
            if sp.get("white") != Some(&json!(false)) {
                white.push(json!(format!("sponsors/{}", name)));
            }
            let s = get(sp, "secs");
            let f = if truthy(s) { py::float_strict(s).ok() } else { Some(0.0) };
            if let Some(f) = f {
                secs.push(f.max(1.0));
            }
        }
        if paths.is_empty() {
            return Ok(None);
        }
        let mut out = json!({"sponsors": paths, "white": white});
        if !secs.is_empty() {
            out["seconds"] = fnum((secs.iter().sum::<f64>() / secs.len() as f64).min(60.0)); // the box has one time for all
        }
        Ok(Some(out))
    }

    pub fn swap_teams(&self, engine: bool) {
        let _hold = engine.then(|| self.engine.hold_for_swap());
        let cfg = self.cfg();
        let pin = or_obj(sub(&cfg, "cams", "pin").into());
        let _ = self.config.update(&json!({"left": cfg["right"], "right": cfg["left"],
                                           "cams": {"pin": {"left": get_or(&pin, "right", json!(0)), "right": get_or(&pin, "left", json!(0))}}}));
        self.cams.swap_sides();
        self.log.info("Swapped teams left/right");
        if engine {
            // (connected: the GFX Engine's Global teams swap too, as the HUD follows them)
            self.engine.swap_global();
        }
    }

    pub fn set_role(&self, role: Option<&str>) -> Result<(), String> {
        if !matches!(role, None | Some("gfx") | Some("observer")) {
            return Err(format!("Unknown client: {}", role.unwrap_or("None")));
        }
        let ow = self.overlay_window.lock().clone();
        if let Some(ow) = &ow {
            if role.map(str::to_string) != self.role() && ow.is_open() {
                ow.close();
            }
            ow.clear_url();
        }
        *self.role.lock() = role.map(str::to_string);
        self.screen_gold.paused.store(role == Some("observer"), Ordering::SeqCst);
        if let Some(r) = role {
            self.log.info(format!("{} started", if r == "gfx" { "GFX Controller" } else { "Observer Client" }));
        }
        Ok(())
    }

    /// `run_poller()`.
    pub fn run_poller(self: &Arc<Self>) {
        while !self.is_stopped() {
            if self.role().as_deref() == Some("observer") {
                // the GFX PC reads the game, not this one
                self.stop_wait(1.0);
                continue;
            }
            self.refresh(true);
            let every = py::float(Some(&self.config.key("poll_interval")));
            self.stop_wait(every);
        }
    }

    /// `run_follower(app, stop)`: observer apps keep following the GFX PC's sync commands.
    pub fn run_follower(self: &Arc<Self>) {
        let mut failed = false;
        let mut checked = 0.0;
        while !self.is_stopped() {
            if now() - checked >= 1.0 {
                // this PC's own game time, for the panels (they run it on between reads)
                checked = now();
                self.match_sync.check_local();
            }
            if self.role().as_deref() == Some("observer") && truthy(&self.config.key("observer_url")) {
                match self.gfx_base_or_err().and_then(|b| self.match_sync.follow_once(&b)) {
                    Ok(()) => failed = false,
                    Err(_) => {
                        if !failed {
                            self.match_sync.forget_seen(); // reconnecting: don't replay old commands
                        }
                        failed = true;
                    }
                }
            }
            self.stop_wait(matchtime::POLL_EVERY);
        }
    }

    /// `_builder_snapshot()`: what Custom design reads: what the GFX Engine
    /// gets, with the teams' logos.
    pub fn builder_snapshot(&self) -> Value {
        let mut snap = self.engine_snapshot();
        let cfg = self.cfg();
        for side in ["left", "right"] {
            if let Some(o) = snap["series"][side].as_object_mut() {
                if !o.contains_key("logo") {
                    let l = sub(&cfg, side, "logo");
                    o.insert("logo".into(), if truthy(l) { l.clone() } else { json!("") });
                }
            }
        }
        snap
    }

    pub fn stop(&self) {
        if let Some(w) = self.browser_watch.lock().take() {
            w.set(); // (browser control: stop watching its switch)
        }
        if let Some(b) = self.builder.lock().take() {
            b.stop();
        }
        self.stopped.store(true, Ordering::SeqCst);
        self.stop_signal.bump();
        self.draft_reader.set_enabled(false);
        if let Some((_, s)) = self.draft_demo.lock().as_ref() {
            s.store(true, Ordering::SeqCst);
        }
        self.screen_gold.stop();
        self.director.stop();
        self.postgame.stop();
        self.engine.stop();
        if let Some(s) = self.server.lock().take() {
            s.stop();
        }
    }

    pub fn network_on(&self) -> bool {
        self.config.with(|c| truthy(get(c, "allow_network")))
    }

    /// `app_info()`.
    pub fn app_info(&self, cfg: &Value) -> Value {
        let (port, https) = match self.server.lock().as_ref() {
            Some(s) => (s.port, s.https_port),
            None => (scc_core::util::int(get(cfg, "http_port"), 8777) as u16, None),
        };
        let network = truthy(get(cfg, "allow_network"));
        let lan = if network { lan_ip() } else { None };
        let sg = &self.screen_gold;
        let read_at = sg.read_at();
        let screen = json!({"available": sg.available, "status": sg.status(), "values": sg.fresh(),
                            "age": if read_at != 0.0 { fnum(round_n(now() - read_at, 1)) } else { Value::Null }});
        let cam_host = lan.clone().unwrap_or_else(|| "localhost".into());
        let ow = self.overlay_window.lock().clone();
        let mut draft = json!({"reader": if self.draft_reader.enabled() { self.draft_reader.status() } else { "off".into() },
                               "demo": self.draft_demo_alive(),
                               "layouts": DRAFT_LAYOUTS.iter().map(|(k, n, _)| json!({"id": k, "name": n})).collect::<Vec<_>>(),
                               "fearless": self.fearless_info(cfg)});
        if let (Some(o), Value::Object(info)) = (draft.as_object_mut(), self.draft_feed.info(self.draft_delay())) {
            o.extend(info);
        }
        let mut local = self.match_sync.local();
        let at = local.get("at").map(|a| py::float(Some(a))).unwrap_or_else(now);
        if let Some(o) = local.as_object_mut() {
            o.insert("age".into(), fnum(round_n(now() - at, 3)));
        }
        json!({"mode": self.mode(), "role": self.role(),
               "cam_url": https.map(|h| format!("https://{}:{}/cam", cam_host, h)), "demo_speed": fnum(self.demo_speed()),
               "network": network, "port": port,
               "screen_gold": screen, "update": self.updater.info(),
               "overlay_window": ow.map(|o| o.info()).unwrap_or_else(|| json!({"available": false})),
               "director": self.director.status(),
               "draft": draft,
               "match_time": {"status": self.match_sync.status(), "local": local, "enabled": self.match_sync.enabled()},
               "lan_url": lan.as_ref().map(|l| format!("http://{}:{}", l, port)), "data_dir": self.dirs.data.to_string_lossy(),
               "companion": {"lan": truthy(get(cfg, "companion_lan")), "host": lan_ip().unwrap_or_else(|| "127.0.0.1".into()), "port": port}})
    }

    /// `fearless_info(cfg)`: the fearless history for the control panel:
    /// each game's picks by team.
    pub fn fearless_info(&self, cfg: &Value) -> Value {
        let mut out = Vec::new();
        if let Some(games) = sub(cfg, "fearless", "games").as_array() {
            for g in games {
                let teams: Vec<Value> = g
                    .get("teams")
                    .and_then(Value::as_object)
                    .map(|t| {
                        t.iter()
                            .map(|(k, v)| {
                                let champs: Vec<Value> = v
                                    .as_array()
                                    .map(|a| {
                                        a.iter()
                                            .map(|c| self.ddragon.champion(c).and_then(|x| x.get("square").filter(|s| truthy(s)).cloned()).unwrap_or(json!("")))
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                json!({"key": k, "champs": champs})
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                out.push(json!({"teams": teams}));
            }
        }
        json!({"games": out, "show": get_or(&or_obj(cfg.get("fearless")), "show", json!(true)),
               "finished": fearless::complete(self.finished_draft.lock().as_ref())})
    }

    /// `snapshot()`.
    pub fn snapshot(&self) -> Value {
        let cfg = self.cfg();
        let info = self.app_info(&cfg);
        let shown = self.shown.read();
        let detail = &shown.state["detail"];
        json!({"fields": shown.state["fields"], "detail": detail,
               "cams": self.cams.info(&cfg, detail),
               "updated_at": fnum(shown.updated_at), "config": cfg,
               "profiles_version": profiles::version(), "preview": *self.preview.lock(),
               "output_dir": self.config.output_dir().to_string_lossy(), "app": info,
               // How long ago game_time was read: pages run the clock on from then.
               "game_time_age": fnum(round_n((now() - shown.fetched_at).max(0.0), 3))})
    }

    /// The fields now (`app.snapshot()["fields"]`).
    pub fn fields(&self) -> Map<String, Value> {
        self.shown.read().state["fields"].as_object().cloned().unwrap_or_default()
    }

    /// `save_sponsor(filename, data)`: store an uploaded sponsor logo; it
    /// joins the rotation when the sponsors are saved. Returns its path.
    pub fn save_sponsor(&self, filename: &Value, data: &Value) -> Result<String, String> {
        let mut name = safe_name(filename, "sponsor.png", false);
        let ext = ext_of(&name);
        if ![".png", ".jpg", ".jpeg", ".webp", ".svg", ".gif"].contains(&ext.as_str()) {
            return Err("Sponsor logos must be PNG, JPG, WEBP, GIF or SVG".into());
        }
        let folder = self.dirs.sponsors();
        std::fs::create_dir_all(&folder).map_err(|e| enginelink::py_oserror(&e))?;
        let (base, ext) = {
            let e_len = name.len() - ext_of_raw_len(&name);
            (name[..e_len].to_string(), name[e_len..].to_string())
        };
        let mut n = 1;
        while folder.join(&name).exists() {
            // don't overwrite one in use
            n += 1;
            name = format!("{}-{}{}", base, n, ext);
        }
        let bytes = b64decode(data)?;
        std::fs::write(folder.join(&name), bytes).map_err(|e| enginelink::py_oserror(&e))?;
        Ok(format!("sponsors/{}", name))
    }

    pub fn save_logo(&self, side: &Value, filename: &Value, data: &Value) -> Result<String, String> {
        let name = safe_name(filename, "logo.png", false);
        if ![".png", ".jpg", ".jpeg", ".webp", ".svg"].contains(&ext_of(&name).as_str()) {
            return Err("Logo must be a PNG, JPG, WEBP or SVG".into());
        }
        let folder = self.dirs.logos();
        std::fs::create_dir_all(&folder).map_err(|e| enginelink::py_oserror(&e))?;
        let bytes = b64decode(data)?;
        std::fs::write(folder.join(&name), bytes).map_err(|e| enginelink::py_oserror(&e))?;
        let side_s = py_str(side);
        let mut change = Map::new();
        change.insert(side_s.clone(), json!({"logo": format!("assets/logos/{}", name)}));
        self.config.update(&Value::Object(change)).map_err(|e| e.to_string())?;
        self.log.info(format!("Logo uploaded for the {} team: {}", side_s, name));
        Ok(format!("assets/logos/{}", name))
    }

    /// `save_media(filename, stream, length)`.
    pub fn save_media(&self, filename: &str, body: &[u8], length: u64) -> Result<String, String> {
        let raw = if filename.is_empty() { "background.mp4".to_string() } else { filename.to_string() };
        let name = safe_name(&json!(raw), "background.mp4", true).trim().to_string();
        let name = if name.is_empty() { "background.mp4".to_string() } else { name };
        if ![".mp4", ".webm", ".m4v"].contains(&ext_of(&name).as_str()) {
            return Err("Background video must be an .mp4 or .webm file".into());
        }
        if !(length > 0 && length <= 1024 * 1024 * 1024) {
            return Err("Background video must be under 1 GB".into());
        }
        let folder = self.dirs.media();
        std::fs::create_dir_all(&folder).map_err(|e| enginelink::py_oserror(&e))?;
        let tmp = folder.join(format!("{}.part", name));
        if (body.len() as u64) < length {
            let _ = std::fs::write(&tmp, body);
            return Err("Upload was cut short".into());
        }
        std::fs::write(&tmp, &body[..length as usize]).map_err(|e| enginelink::py_oserror(&e))?;
        std::fs::rename(&tmp, folder.join(&name)).map_err(|e| enginelink::py_oserror(&e))?;
        Ok(format!("media/{}", name))
    }

    pub fn list_logos(&self) -> Vec<String> {
        let mut names = std::collections::BTreeSet::new();
        for folder in [self.dirs.bundled_logos(), self.dirs.logos()] {
            if let Ok(rd) = std::fs::read_dir(&folder) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().into_owned();
                    if !n.starts_with('.') {
                        names.insert(n);
                    }
                }
            }
        }
        names.into_iter().map(|n| format!("assets/logos/{}", n)).collect()
    }

    pub fn host(&self) -> String {
        let cfg = self.cfg();
        if remoteaccess::wants_network() || truthy(get(&cfg, "allow_network")) || truthy(get(&cfg, "companion_lan")) {
            "0.0.0.0".into()
        } else {
            py_str(get(&cfg, "http_host"))
        }
    }

    pub fn open_folder(&self, which: &Value) -> Result<(), String> {
        let path: PathBuf = match which.as_str() {
            Some("output") => self.config.output_dir(),
            Some("logos") => self.dirs.logos(),
            Some("app") => self.dirs.data.clone(),
            Some("sponsors") => self.dirs.sponsors(),
            _ => return Err(py::repr(which)),
        };
        std::fs::create_dir_all(&path).map_err(|e| enginelink::py_oserror(&e))?;
        open_path(&path);
        Ok(())
    }
}

/// The length of `os.path.splitext(name)[1]`.
fn ext_of_raw_len(name: &str) -> usize {
    let stem_start = name.len() - name.trim_start_matches('.').len();
    match name[stem_start..].rfind('.') {
        Some(i) => name.len() - (stem_start + i),
        None => 0,
    }
}

fn get_idx(v: &Value, i: usize) -> Value {
    v.get(i).cloned().unwrap_or(Value::Null)
}

/// `_league_paths()`: the League folder picked in the panel's lockfile.
pub fn league_paths(config: &Config) -> Vec<PathBuf> {
    config.with(|c| {
        let folder = sub(c, "draft", "league_path");
        if truthy(folder) {
            vec![Path::new(&py_str(folder)).join("lockfile")]
        } else {
            Vec::new()
        }
    })
}

/// `os.startfile(path)` / xdg-open.
pub fn open_path(path: &Path) {
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(path).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
}
