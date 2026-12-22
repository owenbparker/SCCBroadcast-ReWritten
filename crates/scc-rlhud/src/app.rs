//! Port of apps/rlhud/rlhud/app.py's `HudApp`: the running app: the match
//! (from Rocket League's Stats API, an observer PC, or the demo), and
//! everything the web server (see [`crate::server`]) serves and changes:
//! the series read from the game, stats to CSV, the player cams, the GFX
//! Engine link, its overlay ("Add to a HUD"), the replay stinger and Custom
//! design.

use crate::cams::{cam_links, Hub};
use crate::config::{is_side_colour, side_colour, Config, Dirs};
use crate::csvexport;
use crate::demo::DemoMatch;
use crate::game::GameState;
use crate::look::{self, LookSync};
use crate::overlay_window::OverlayWindow;
use crate::py::{self, fnum};
use crate::replaystinger::ReplayStinger;
use crate::series::SeriesWatch;
use crate::statsapi::{self, StatsClient};
use parking_lot::Mutex;
use regex::Regex;
use scc_core::log::Log;
use scc_core::pyjson::{py_str, truthy};
use scc_core::util::now;
use scc_hudbuilder::HudBuilderApp;
use scc_shared::enginelink::{self, EngineLink, Options};
use scc_shared::remoteaccess::{self, WatchStop};
use scc_shared::updater::Updater;
use scc_rlcsv::CsvExport;
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};

/// observer -> GFX PC
pub const SEND_EVERY: f64 = 1.0 / 30.0;

/// `lan_ip()`: this PC's address on the local network (no traffic is sent).
pub fn lan_ip() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("10.255.255.255:1").ok()?;
    s.local_addr().ok().map(|a| a.ip().to_string())
}

fn sub<'a>(cfg: &'a Value, a: &str, b: &str) -> &'a Value {
    cfg.get(a).and_then(|x| x.get(b)).unwrap_or(&Value::Null)
}

/// `x or ""` of a JSON value.
fn or_blank(v: Option<&Value>) -> Value {
    match v {
        Some(x) if truthy(x) => x.clone(),
        _ => json!(""),
    }
}

/// `int(x or 0)` (0 where Python would raise).
fn int0(v: &Value) -> i64 {
    py::int0(v)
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

struct Reading {
    client: Arc<StatsClient>,
    started: bool,
}

pub struct HudApp {
    pub config: Arc<Config>,
    pub dirs: Dirs,
    pub log: Arc<Log>,
    pub state: Arc<GameState>,
    pub updater: Updater,
    pub server: Mutex<Option<Servers>>,
    /// Custom design: HUD Builder, built in
    pub builder: Mutex<Option<Arc<HudBuilderApp>>>,
    /// "gfx", "observer" or None (the start screen)
    role: Mutex<Option<String>>,
    pub overlay_window: Mutex<Option<Arc<OverlayWindow>>>,
    demo: Mutex<Option<DemoMatch>>,
    /// NEW GERRIT: {"at", "team"}, the control panel's "Preview goal and replay"
    pub preview: Mutex<Value>,
    pub last_source: Mutex<Option<String>>,
    ingest_at: Mutex<f64>,
    reading: Mutex<Reading>,
    ini: Mutex<(Option<Value>, f64)>,
    outbox: Mutex<Vec<(String, Value)>>,
    out_signal: scc_core::signal::Signal,
    stopped: AtomicBool,
    /// `self._cond`: the match or the settings changed
    pub changes: scc_core::signal::Signal,
    pub engine: Arc<EngineLink>,
    /// player webcams (SCC Player Cam, Rocket League mode)
    pub cams: Hub,
    pub look: Arc<LookSync>,
    pub stinger: Arc<ReplayStinger>,
    pub series: SeriesWatch,
    pub csv: CsvExport,
    /// When the match on show ended (0: it hasn't).
    ended_at: Mutex<f64>,
    pub browser_watch: Mutex<Option<WatchStop>>,
    /// the app itself (for callbacks made after `new`)
    me: Weak<HudApp>,
}

impl HudApp {
    /// `HudApp(config, demo)`.
    pub fn new(config: Config, dirs: Dirs, demo: bool) -> Arc<HudApp> {
        let config = Arc::new(config);
        let log = scc_core::log::get(crate::config::FOLDER);
        let cfg = config.get();
        let app = Arc::new_cyclic(|me: &Weak<HudApp>| {
            let (w_snap, w_apply, w_swap) = (me.clone(), me.clone(), me.clone());
            let (c_load, c_save) = (config.clone(), config.clone());
            let opts = Options {
                source: "Rocket League HUD".into(),
                game: "rl".into(),
                snapshot: Box::new(move || match w_snap.upgrade() {
                    Some(a) => Ok(a.engine_snapshot(false, None)),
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
                        a.swap_sides(false);
                    }
                })),
            }
            .log_to(log.clone());
            let engine = EngineLink::start(opts);
            // (a few times a second while the ball is in play, so the engine's boost and clock keep up)
            let w = me.clone();
            engine.set_every_fn(move || {
                let live = w.upgrade().map(|a| matches!(a.state.phase().as_str(), "live" | "countdown" | "goal")).unwrap_or(false);
                if live {
                    0.25
                } else {
                    1.0
                }
            });
            let w = me.clone();
            let changed = move || {
                if let Some(a) = w.upgrade() {
                    a.changed();
                }
            };
            let eng = engine.clone();
            let look = LookSync::start(dirs.data.clone(), Box::new(move || Some(eng.clone())), Box::new(changed.clone()), log.clone());
            let eng = engine.clone();
            let stinger = ReplayStinger::start(config.clone(), dirs.clone(), Box::new(move || Some(eng.clone())), Box::new(changed.clone()), log.clone());
            // Which team is on Blue / Orange, and a won game into the series, read from the game.
            // (the engine's Global swaps too, over the network: that part in the
            // background. The HUD's own sides swap at once, before the message's
            // stats go to CSV, as the Python's swap thread nearly always got to first.)
            let w = me.clone();
            let swap = move || {
                let Some(a) = w.upgrade() else { return };
                let hold = a.engine.hold_for_swap();
                a.swap_sides(false);
                let _ = std::thread::Builder::new().name("auto-swap".into()).spawn(move || {
                    a.engine.swap_global();
                    drop(hold);
                });
            };
            let l = log.clone();
            let eng = engine.clone();
            let series = SeriesWatch::new(
                config.clone(),
                Box::new(swap),
                Box::new(move |m| l.info(m)),
                Box::new(move || if eng.connected() { Some(eng.engine_global()) } else { None }),
                Box::new(changed.clone()),
            );
            // The players' stats into CSV files, as the game sends them (csvexport.rs).
            let csv = csvexport::new(config.clone(), config.path.parent().map(Path::to_path_buf).unwrap_or_else(|| dirs.data.clone()), log.clone(), None);
            let w = me.clone();
            let on_stats: statsapi::OnMessage = Arc::new(move |e, d| match w.upgrade() {
                Some(a) => a.on_stats(e, d),
                None => Ok(()),
            });
            let sa = &cfg["stats_api"];
            let client = StatsClient::new(
                on_stats,
                &py_str(&sa["host"]),
                py::int(&sa["port"]).unwrap_or(statsapi::DEFAULT_PORT),
                sa.get("web_port").map(int0).unwrap_or(statsapi::DEFAULT_WEB_PORT),
                log.clone(),
            );
            HudApp {
                updater: Updater::new(dirs.data.clone(), Some(log.clone())),
                state: Arc::new(GameState::new()),
                server: Mutex::new(None),
                builder: Mutex::new(None),
                role: Mutex::new(None),
                overlay_window: Mutex::new(None),
                demo: Mutex::new(None),
                preview: Mutex::new(Value::Null),
                last_source: Mutex::new(None),
                ingest_at: Mutex::new(0.0),
                reading: Mutex::new(Reading { client, started: false }),
                ini: Mutex::new((None, 0.0)),
                outbox: Mutex::new(Vec::new()),
                out_signal: scc_core::signal::Signal::new(),
                stopped: AtomicBool::new(false),
                changes: scc_core::signal::Signal::new(),
                engine,
                cams: Hub::new(log.clone()),
                look,
                stinger,
                series,
                csv,
                ended_at: Mutex::new(0.0),
                browser_watch: Mutex::new(None),
                me: me.clone(),
                config,
                dirs,
                log,
            }
        });
        if demo {
            app.set_demo(true);
        }
        app
    }

    pub fn cfg(&self) -> Value {
        self.config.get()
    }

    pub fn role(&self) -> Option<String> {
        self.role.lock().clone()
    }

    pub fn demo_on(&self) -> bool {
        self.demo.lock().is_some()
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// The port the web server listens on.
    pub fn port(&self) -> u16 {
        if let Some(s) = self.server.lock().as_ref() {
            return s.port;
        }
        py::int(&self.config.key("http_port")).unwrap_or(8781) as u16
    }

    /// The https port, when https is running.
    pub fn https_port(&self) -> Option<u16> {
        self.server.lock().as_ref().and_then(|s| s.https_port)
    }

    // --- where the match comes from -------------------------------------------------

    /// `on_stats(event, data)`: a message from Rocket League on this PC: used
    /// here (GFX), or sent to the GFX PC (observer).
    pub fn on_stats(&self, event: &str, data: &Value) -> Result<(), String> {
        if self.role().as_deref() == Some("observer") {
            let mut out = self.outbox.lock();
            if event == "UpdateState" {
                // only the latest one is worth sending
                out.retain(|m| m.0 != "UpdateState");
            }
            out.push((event.to_string(), data.clone()));
            drop(out);
            self.out_signal.bump();
            return Ok(());
        }
        if self.demo_on() {
            return Ok(());
        }
        self.feed(event, data, "game")
    }

    /// `feed(event, data, source)`.
    pub fn feed(&self, event: &str, data: &Value, source: &str) -> Result<(), String> {
        *self.last_source.lock() = Some(source.to_string());
        let r = self.state.apply(event, data, None);
        if r.is_ok() && source != "demo" && !self.demo_on() {
            // (the demo match never touches the real series)
            if let Err(e) = self.series.feed(event, data, &self.state) {
                self.log.warn(format!("Couldn't read the sides / series from the game: {}", e));
            }
            if let Err(e) = csvexport::feed(&self.csv, event, data, &self.state) {
                // (never stops the HUD)
                self.log.warn(format!("Stats to CSV: {}", e));
            }
        }
        if r.is_ok() {
            self.changes.bump();
        }
        r
    }

    /// `ingest(messages)`: messages sent here by an observer PC.
    pub fn ingest(&self, messages: &Value) -> Result<(), String> {
        if self.demo_on() {
            return Ok(());
        }
        *self.ingest_at.lock() = now();
        let items: Vec<Value> = match messages {
            Value::Array(a) => a.clone(),
            Value::Object(o) => o.keys().map(|k| json!(k)).collect(),
            Value::String(s) => s.chars().map(|c| json!(c.to_string())).collect(),
            Value::Null | Value::Bool(false) => vec![],
            other => return Err(format!("'{}' object is not iterable", py::type_name(other))),
        };
        for m in items {
            // (`for event, data in messages`)
            let (event, data) = match &m {
                Value::Array(a) if a.len() == 2 => (a[0].clone(), a[1].clone()),
                Value::Array(a) if a.len() < 2 => return Err(format!("not enough values to unpack (expected 2, got {})", a.len())),
                Value::Array(_) => return Err("too many values to unpack (expected 2)".into()),
                Value::String(s) if s.chars().count() == 2 => {
                    let c: Vec<char> = s.chars().collect();
                    (json!(c[0].to_string()), json!(c[1].to_string()))
                }
                Value::String(s) if s.chars().count() < 2 => {
                    return Err(format!("not enough values to unpack (expected 2, got {})", s.chars().count()))
                }
                Value::String(_) => return Err("too many values to unpack (expected 2)".into()),
                other => return Err(format!("cannot unpack non-iterable {} object", py::type_name(other))),
            };
            let ev = match &event {
                Value::String(s) => s.clone(),
                other => py_str(other),
            };
            self.feed(&ev, &data, "observer")?;
        }
        Ok(())
    }

    pub fn set_reading(&self, on: bool) -> Result<(), String> {
        self.config.update(&json!({"stats_api": {"read": on}})).map_err(|e| py_err(&e))?;
        self.apply_reading();
        Ok(())
    }

    /// `_apply_reading()`.
    pub fn apply_reading(&self) {
        let sa = self.config.key("stats_api");
        let web_port = sa.get("web_port").map(int0).unwrap_or(statsapi::DEFAULT_WEB_PORT);
        let host = py_str(&sa["host"]);
        let port = py::int(&sa["port"]).unwrap_or(statsapi::DEFAULT_PORT);
        let read = truthy(&sa["read"]);
        let mut r = self.reading.lock();
        r.client.set_address(&host, port, Some(web_port));
        if read && !r.started {
            r.started = true;
            r.client.start();
            self.log.info("Reading Rocket League (Stats API) on this PC");
        } else if !read && r.started {
            r.client.stop();
            let w = self.me.clone();
            let on_stats: statsapi::OnMessage = Arc::new(move |e, d| match w.upgrade() {
                Some(a) => a.on_stats(e, d),
                None => Ok(()),
            });
            r.client = StatsClient::new(on_stats, &host, port, web_port, self.log.clone());
            r.started = false;
            self.log.info("Stopped reading Rocket League on this PC");
        }
    }

    pub fn set_demo(&self, on: bool) {
        if let Some(d) = self.demo.lock().take() {
            d.stop();
        }
        self.state.reset();
        if on {
            let w = self.me.clone();
            let d = DemoMatch::start(
                Box::new(move |e, data| {
                    if let Some(a) = w.upgrade() {
                        let _ = a.feed(e, data, "demo");
                    }
                }),
                30.0,
                None,
                1.0,
            );
            *self.demo.lock() = Some(d);
            self.log.info("Demo match started");
        } else {
            self.log.info("Demo match stopped");
        }
        self.changes.bump();
    }

    pub fn set_role(&self, role: &Value) -> Result<(), String> {
        let r = match role {
            Value::Null => None,
            Value::String(s) if s == "gfx" || s == "observer" => Some(s.clone()),
            other => return Err(format!("unknown client {}", py::repr(other))),
        };
        *self.role.lock() = r;
        Ok(())
    }

    /// `_send_loop()`: observer client: sends what Rocket League says to the
    /// GFX PC. (It sleeps until there's something to send, then sends at
    /// most every SEND_EVERY, as the Python's 30-a-second loop did.)
    pub fn send_loop(&self) {
        let mut failed: Option<String> = None;
        let mut seen = self.out_signal.version();
        let mut last_send = 0.0;
        while !self.is_stopped() {
            seen = self.out_signal.wait_past(seen, std::time::Duration::from_secs(1));
            if self.is_stopped() {
                return;
            }
            let since = scc_core::util::monotonic() - last_send;
            if since < SEND_EVERY {
                std::thread::sleep(std::time::Duration::from_secs_f64(SEND_EVERY - since));
            }
            if self.role().as_deref() != Some("observer") {
                continue;
            }
            let out = std::mem::take(&mut *self.outbox.lock());
            if out.is_empty() {
                continue;
            }
            let url = py_str(&self.config.key("observer_url"));
            if url.is_empty() || self.config.key("observer_url").is_null() {
                continue;
            }
            last_send = scc_core::util::monotonic();
            let msgs: Vec<Value> = out.into_iter().map(|(e, d)| json!([e, d])).collect();
            let r = crate::overlay_window::gfx_base_url(&url).and_then(|base| post_json(&format!("{}/api/ingest", base), &json!({"messages": msgs}), 3.0));
            match r {
                Ok(()) => {
                    if failed.is_some() {
                        self.log.info("Sending the game to the GFX PC again");
                    }
                    failed = None;
                }
                Err(msg) => {
                    if failed.as_deref() != Some(msg.as_str()) {
                        self.log.warn(format!("Couldn't send the game to the GFX PC ({})", msg));
                    }
                    failed = Some(msg);
                }
            }
        }
    }

    // --- what the pages see -------------------------------------------------------------

    pub fn info(&self) -> Value {
        let cfg = self.cfg();
        let port = self.port();
        let lan = if truthy(cfg.get("allow_network").unwrap_or(&Value::Null)) { lan_ip() } else { None };
        let client = self.reading.lock().client.clone();
        let source = if self.demo_on() {
            json!("demo")
        } else if now() - *self.ingest_at.lock() < 5.0 {
            json!("observer")
        } else if client.connected() {
            json!("game")
        } else {
            Value::Null
        };
        let https = self.https_port();
        let mut stats = client.info().as_object().cloned().unwrap_or_default();
        stats.insert("read".into(), sub(&cfg, "stats_api", "read").clone());
        if let Value::Object(ini) = self.ini_status(false) {
            stats.extend(ini);
        }
        let ow = self.overlay_window.lock().clone();
        json!({"role": self.role(), "port": port, "lan_url": lan.as_ref().map(|l| format!("http://{}:{}", l, port)),
               "https_port": https, "https_url": match (&lan, https) { (Some(l), Some(h)) => json!(format!("https://{}:{}", l, h)), _ => Value::Null },
               "look": self.look.info(),
               "network": truthy(cfg.get("allow_network").unwrap_or(&Value::Null)), "demo": self.demo_on(), "source": source,
               "stats": stats, "update": self.updater.info(), "data_dir": self.dirs.data.to_string_lossy(), "csv": self.csv.info(),
               "overlay_window": ow.map(|o| o.info()).unwrap_or(json!({"available": false}))})
    }

    /// `ini_status(fresh)`: Rocket League's Stats API settings files and
    /// what they say (looked at every few seconds).
    pub fn ini_status(&self, fresh: bool) -> Value {
        let mut c = self.ini.lock();
        if fresh || c.0.is_none() || now() - c.1 > 5.0 {
            *c = (Some(statsapi::ini_status()), now());
        }
        let st = c.0.clone().unwrap_or(Value::Null);
        let files: Vec<Value> = st["files"].as_array().map(|a| a.iter().map(|f| f["path"].clone()).collect()).unwrap_or_default();
        json!({"files": files, "ini": st["files"], "ini_off": st["off"], "ini_ok": st["ok"]})
    }

    pub fn snapshot(&self) -> Value {
        let game = self.state.snapshot(None);
        let cfg = self.cfg();
        let players = self.cam_players(&game, &cfg);
        let mut cams = self.cams_state(&players, &cfg);
        cams["connected"] = Value::Array(self.cams.all_cams(&players));
        json!({"game": game, "config": cfg, "app": self.info(), "logos": self.logos(), "stinger": self.stinger.info(), "cams": cams})
    }

    /// `overlay_state()`: what the overlay pages get (the stream).
    pub fn overlay_state(&self) -> Value {
        let cfg = self.cfg();
        let game = self.state.snapshot(None);
        let players = self.cam_players(&game, &cfg);
        let cams = self.cams_state(&players, &cfg);
        let mut keep = Map::new();
        for k in ["left", "right", "best_of", "event", "stage", "scorebug", "names", "sponsors", "sponsor_seconds", "show", "design"] {
            keep.insert(k.into(), cfg.get(k).cloned().unwrap_or(Value::Null));
        }
        keep.insert("replay_stinger".into(), self.stinger.current());
        let target_cam = self.target_cam(&game, &players, &cams);
        let fields = self.engine_snapshot_of(true, &cfg, &game, &players, &cams)["fields"].take();
        json!({"game": game, "config": keep,
               // (the GFX Engine overlay's data, and who has a cam)
               "fields": fields, "cams": cams,
               "target_cam": target_cam, "now": now(), "demo": self.demo_on(),
               // (NEW GERRIT: the control panel's "Preview goal and replay")
               "preview": self.preview.lock().clone(),
               // (the engine's Global, when connected: the teams' colours, the event)
               "global": self.global_bits()})
    }

    fn global_bits(&self) -> Value {
        if !self.engine.connected() {
            return Value::Null;
        }
        let g = self.engine.engine_global();
        let Some(g) = g.as_object() else { return Value::Null };
        let mut out = Map::new();
        for k in ["event", "stage"] {
            if let Some(v @ Value::String(_)) = g.get(k) {
                out.insert(k.into(), v.clone());
            }
        }
        for side in ["left", "right"] {
            let t = g.get(side).filter(|t| t.is_object()).cloned().unwrap_or(json!({}));
            out.insert(side.into(), json!({"color": or_blank(t.get("color"))}));
        }
        Value::Object(out)
    }

    // --- player cams -------------------------------------------------------------------

    /// `cam_players(game)`: the players in the match, as cams are matched to
    /// them: [{"team": 0|1, "slot": 1.., "name", "also": [the name the HUD shows], "id"}].
    pub fn cam_players(&self, game: &Value, cfg: &Value) -> Vec<Value> {
        let names = cfg.get("names").filter(|n| truthy(n)).cloned().unwrap_or(json!({}));
        let mut out = Vec::new();
        for team in 0..2i64 {
            let mut slot = 0;
            for p in game["players"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
                if !py::eq_int(&p["team"], team) {
                    continue;
                }
                slot += 1;
                let shown = p["name"].as_str().and_then(|n| names.get(n)).cloned();
                out.push(json!({"team": team, "slot": slot, "name": p["name"], "also": [or_blank(shown.as_ref())],
                                "id": or_blank(p.get("id"))}));
            }
        }
        out
    }

    /// `cams_state(game)`: who has a cam: {"publishers": [...], "links": [...], "on"} (cams.hidden left out).
    pub fn cams_state(&self, players: &[Value], cfg: &Value) -> Value {
        let cc = cfg.get("cams").filter(|c| truthy(c)).cloned().unwrap_or(json!({}));
        let hidden: std::collections::HashSet<String> = cc
            .get("hidden")
            .filter(|h| truthy(h))
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|n| py_str(n).to_lowercase()).collect())
            .unwrap_or_default();
        let pubs: Vec<Value> =
            self.cams.publishers(players).into_iter().filter(|p| !hidden.contains(&py_str(&p["riot_id"]).to_lowercase())).collect();
        let links: Vec<Value> = cam_links(cc.get("links").unwrap_or(&Value::Null), players)
            .into_iter()
            .filter(|l| truthy(&l["link"]) && !hidden.contains(&py_str(&l["name"]).to_lowercase()))
            .collect();
        json!({"publishers": pubs, "links": links, "on": cc.get("on") != Some(&json!(false))})
    }

    /// `target_cam(game, cams)`: the spectated player's cam: {"link"} or
    /// {"id"} (a Player Cam), or None.
    pub fn target_cam(&self, game: &Value, players: &[Value], cams: &Value) -> Value {
        let t = &game["target"];
        if !truthy(t) {
            return Value::Null;
        }
        let Some(team) = py::team_of(t.get("team").unwrap_or(&Value::Null)) else { return Value::Null };
        if !truthy(&cams["on"]) {
            return Value::Null;
        }
        let slot = players.iter().find(|p| py::eq_int(&p["team"], team as i64) && p["name"] == t["name"]).map(|p| p["slot"].clone()).unwrap_or(Value::Null);
        let same = |who: &Value| truthy(who) && py::eq_int(&who["team"], team as i64) && py::py_eq(&who["slot"], &slot) && !slot.is_null();
        for l in cams["links"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
            if same(&l["player"]) {
                return json!({"link": l["link"], "name": l["name"]});
            }
        }
        for p in cams["publishers"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
            if same(&p["player"]) {
                return json!({"id": p["id"], "name": p["riot_id"]});
            }
        }
        if self.demo_on() {
            // (the demo match: everyone has a stand-in cam, to see the box work)
            return json!({"demo": true, "name": t["name"]});
        }
        Value::Null
    }

    /// `cam_post(path, body, client)`: webcam messages (also from other PCs on the network).
    pub fn cam_post(&self, path: &str, body: &Value, client: &str) -> Result<Value, String> {
        let text = |k: &str| match body.get(k) {
            Some(v) if truthy(v) => py_str(v),
            _ => String::new(),
        };
        match path {
            "/api/cam/poll" => {
                let id = text("id");
                let mut result = self.cams.poll(&id, body.get("riot_id"), body.get("label"), body.get("wait"), body.get("account"))?;
                if truthy(&result["riot_id"]) {
                    let game = self.state.snapshot(None);
                    let players = self.cam_players(&game, &self.cfg());
                    let player = self
                        .cams
                        .publishers(&players)
                        .into_iter()
                        .find(|p| body.get("id") == Some(&p["id"]))
                        .map(|p| p["player"].clone())
                        .unwrap_or(Value::Null);
                    result["player"] = player;
                }
                Ok(result)
            }
            "/api/cam/send" => {
                let data = body.get("data").cloned().unwrap_or(Value::Null);
                self.cams.send(&text("to"), &text("from"), &data, Some(client))?;
                Ok(json!({"ok": true}))
            }
            "/api/cam/list" => {
                // The cams connected now, for the GFX Engine's Camera Control Room.
                let game = self.state.snapshot(None);
                let players = self.cam_players(&game, &self.cfg());
                let cams: Vec<Value> = self
                    .cams
                    .all_cams(&players)
                    .into_iter()
                    .map(|p| {
                        let who = &p["player"];
                        let (name, team) = if truthy(who) {
                            (who["name"].clone(), json!(if py::eq_int(&who["team"], 0) { "left" } else { "right" }))
                        } else {
                            (json!(""), json!(""))
                        };
                        json!({"id": p["id"], "label": p["label"], "riot_id": p["riot_id"], "player": name, "team": team})
                    })
                    .collect();
                Ok(json!({"game": "rl", "cams": cams}))
            }
            _ => Err(format!("'{}'", path)),
        }
    }

    // --- the SCC GFX Engine -------------------------------------------------------------

    /// `_engine_snapshot(here)`: what the GFX Engine gets: the match as flat
    /// fields, and the series. here: for this HUD's own overlay (pictures and
    /// the cam at this address).
    pub fn engine_snapshot(&self, here: bool, game: Option<Value>) -> Value {
        let cfg = self.cfg();
        let game = game.unwrap_or_else(|| self.state.snapshot(None));
        let players = self.cam_players(&game, &cfg);
        let cams = self.cams_state(&players, &cfg);
        let mut out = self.engine_snapshot_of(here, &cfg, &game, &players, &cams);
        if let Some(end) = self.game_end(&cfg, &game, &out["fields"]) {
            out["game_end"] = end;
        }
        out
    }

    /// The match that's over, for the GFX Engine to save (see scc-gfxengine's
    /// gamelog.rs): from MatchEnded until the next match, with whatever the
    /// game still adds to its stats on the podium.
    fn game_end(&self, cfg: &Value, game: &Value, fields: &Value) -> Option<Value> {
        let winner = py::int(&game["winner"]).filter(|_| !game["winner"].is_null());
        let over = matches!(game["phase"].as_str(), Some("ended" | "podium"));
        let mut at = self.ended_at.lock();
        let side = match winner {
            Some(w @ (0 | 1)) if over && !self.demo_on() => ["left", "right"][w as usize],
            _ => {
                *at = 0.0;
                return None;
            }
        };
        if *at == 0.0 {
            *at = now();
        }
        let guid = self.state.match_guid();
        let key = if guid.is_empty() { format!("{:.0}", *at) } else { guid };
        Some(json!({"key": key, "at": *at, "map": "", "mode": "", "winner": side,
                    "score": {"left": game["teams"][0]["score"], "right": game["teams"][1]["score"]},
                    "teams": {"left": cfg["left"]["name"], "right": cfg["right"]["name"]}, "fields": fields}))
    }

    fn engine_snapshot_of(&self, here: bool, cfg: &Value, game: &Value, cam_players: &[Value], cams: &Value) -> Value {
        static HTTP: OnceLock<Regex> = OnceLock::new();
        let http = HTTP.get_or_init(|| Regex::new(r"^https?://").unwrap());
        let names = cfg.get("names").filter(|n| truthy(n)).cloned().unwrap_or(json!({}));
        let name_of = |n: &Value| -> Option<Value> { n.as_str().and_then(|s| names.get(s)).filter(|v| truthy(v)).cloned() };
        let target = game.get("target").filter(|t| truthy(t)).cloned().unwrap_or(json!({}));
        let has_target = truthy(&target);
        let mut f = Map::new();
        // Pictures and pages as the engine's outputs (on any PC) reach them.
        let port = self.port();
        let ip = if truthy(cfg.get("allow_network").unwrap_or(&Value::Null)) { lan_ip() } else { None };
        let host = ip.clone().unwrap_or_else(|| "127.0.0.1".into());
        let base = if here { String::new() } else { format!("http://{}:{}", host, port) };
        let pic = |rel: &Value| -> Value {
            if truthy(rel) {
                let r = py_str(rel);
                if !http.is_match(&r) {
                    return json!(format!("{}/{}", base, r));
                }
                return rel.clone();
            }
            json!("")
        };
        let empty = Vec::new();
        let all_players = game["players"].as_array().unwrap_or(&empty);
        let mut team_size = 0;
        for (i, side) in ["left", "right"].iter().enumerate() {
            let team = &cfg[*side];
            f.insert(format!("{}_name", side), team["name"].clone());
            f.insert(format!("{}_short", side), team["tricode"].clone());
            f.insert(format!("{}_goals", side), game["teams"][i]["score"].clone());
            f.insert(format!("{}_series", side), json!(int0(&team["wins"])));
            let players: Vec<&Value> = all_players.iter().filter(|p| py::eq_int(&p["team"], i as i64)).collect();
            team_size = team_size.max(players.len());
            for n in 1..=4usize {
                let key = format!("{}_p{}", side, n);
                let Some(p) = players.get(n - 1) else {
                    if n <= 3 {
                        // (an empty row: a 2v2 or 1v1, or no match yet)
                        for k in ["name", "ign", "goals", "assists", "saves", "shots", "score", "demos", "touches", "boost", "spectated", "demolished", "here", "left"] {
                            f.insert(format!("{}_{}", key, k), json!(""));
                        }
                    }
                    continue;
                };
                f.insert(format!("{}_name", key), name_of(&p["name"]).unwrap_or_else(|| p["name"].clone()));
                // (the game's own name: what GFX Engine links its roster by)
                f.insert(format!("{}_ign", key), p["name"].clone());
                for stat in ["goals", "assists", "saves", "shots", "score", "demos", "touches"] {
                    f.insert(format!("{}_{}", key, stat), p[stat].clone());
                }
                f.insert(format!("{}_boost", key), if p["boost"].is_null() { json!("") } else { p["boost"].clone() });
                let spectated = has_target && target.get("name") == Some(&p["name"]) && py::eq_int(target.get("team").unwrap_or(&Value::Null), i as i64);
                f.insert(format!("{}_spectated", key), if spectated { json!(1) } else { json!("") });
                f.insert(format!("{}_demolished", key), if truthy(p.get("demolished").unwrap_or(&Value::Null)) { json!(1) } else { json!("") });
                f.insert(format!("{}_here", key), json!(1));
                // (left the lobby: their last stats stay)
                f.insert(format!("{}_left", key), if truthy(p.get("left").unwrap_or(&Value::Null)) { json!(1) } else { json!("") });
            }
        }
        let clock = int0(&game["clock"]);
        let overtime = truthy(&game["overtime"]);
        f.insert("clock".into(), json!(format!("{}{}:{:02}", if overtime { "+" } else { "" }, clock.div_euclid(60), clock.rem_euclid(60))));
        f.insert("clock_seconds".into(), json!(clock));
        f.insert("overtime".into(), if overtime { json!(1) } else { json!("") });
        let phase = game["phase"].clone();
        f.insert("phase".into(), phase.clone());
        f.insert("live".into(), if phase == "live" { json!(1) } else { json!("") });
        f.insert("replay".into(), if truthy(&game["replay"]) || phase == "replay" { json!(1) } else { json!("") });
        f.insert("team_size".into(), json!(team_size));
        let best_of = cfg.get("best_of").filter(|b| truthy(b)).and_then(py::int).unwrap_or(7);
        f.insert("best_of".into(), json!(best_of));
        f.insert("event".into(), or_blank(cfg.get("event")));
        f.insert("stage".into(), or_blank(cfg.get("stage")));
        let tname = target.get("name").cloned().unwrap_or(Value::Null);
        f.insert("target".into(), name_of(&tname).or_else(|| Some(tname.clone()).filter(truthy)).unwrap_or(json!("")));
        // The spectated player: their stats, their team, their cam.
        let tteam = target.get("team").cloned().unwrap_or(Value::Null);
        let tp = if has_target { all_players.iter().find(|p| p["name"] == tname && py::py_eq(&p["team"], &tteam)) } else { None };
        let side = if has_target { py::team_of(&tteam).map(|t| ["left", "right"][t]) } else { None };
        f.insert("target_side".into(), json!(side.unwrap_or("")));
        for stat in ["goals", "assists", "saves", "shots", "score", "demos", "touches", "speed"] {
            f.insert(format!("target_{}", stat), tp.map(|p| p[stat].clone()).unwrap_or(json!("")));
        }
        f.insert("target_boost".into(), tp.filter(|p| !p["boost"].is_null()).map(|p| p["boost"].clone()).unwrap_or(json!("")));
        f.insert("target_logo".into(), side.map(|s| pic(&cfg[s]["logo"])).unwrap_or(json!("")));
        // (the team's Colour box on Players & Teams, else its side's colour: never Global's)
        f.insert(
            "target_color".into(),
            side.map(|s| if truthy(&cfg[s]["color"]) { cfg[s]["color"].clone() } else { json!(side_colour(s)) }).unwrap_or(json!("")),
        );
        let cam = if tp.is_some() { self.target_cam(game, cam_players, cams) } else { Value::Null };
        f.insert("target_has_cam".into(), if truthy(&cam) { json!(1) } else { json!("") });
        // (one page for whoever is spectated: it switches cams itself, never reloading)
        let https = self.https_port();
        let tc = if here {
            "/spectated-cam".to_string()
        } else {
            match (https, &ip) {
                (Some(h), Some(ip)) => format!("https://{}:{}/spectated-cam", ip, h),
                _ => format!("{}/spectated-cam", base),
            }
        };
        f.insert("target_cam".into(), json!(tc));
        let goal = game.get("goal").filter(|g| truthy(g)).cloned().unwrap_or(json!({}));
        let has_goal = truthy(&goal);
        let scorer = goal.get("scorer").filter(|s| truthy(s)).cloned().unwrap_or(json!({}));
        let assister = goal.get("assister").filter(|s| truthy(s)).cloned().unwrap_or(json!({}));
        let who = |p: &Value| -> Value {
            let n = p.get("name").cloned().unwrap_or(Value::Null);
            name_of(&n).or_else(|| Some(n).filter(truthy)).unwrap_or(json!(""))
        };
        f.insert("goal_scorer".into(), if has_goal { who(&scorer) } else { json!("") });
        f.insert("goal_assister".into(), if has_goal { who(&assister) } else { json!("") });
        f.insert("goal_speed".into(), if has_goal { goal.get("speed").cloned().unwrap_or(json!("")) } else { json!("") });
        let gside = if has_goal { py::team_of(goal.get("team").unwrap_or(&Value::Null)).map(|t| ["left", "right"][t]) } else { None };
        f.insert("goal_side".into(), json!(gside.unwrap_or("")));
        f.insert("ball_speed".into(), game["ball_speed"].clone());
        f.insert("arena".into(), game["arena"].clone());
        f.insert("look_rev".into(), look::current(&self.dirs.data).and_then(|l| l.get("rev").cloned()).unwrap_or(json!("")));
        let mut series = Map::new();
        for side in ["left", "right"] {
            series.insert(side.into(), json!({"name": cfg[side]["name"], "short": cfg[side]["tricode"], "score": int0(&cfg[side]["wins"]),
                                              "color": cfg[side]["color"]}));
        }
        series.insert("best_of".into(), json!(best_of));
        json!({"fields": f, "series": series})
    }

    /// `_engine_apply_global(g, fetch)`: the GFX Engine's teams (names, short
    /// names, logos) and sponsors into the HUD.
    pub fn engine_apply_global(&self, g: &Value, fetch: &enginelink::Fetch) -> Result<String, String> {
        let mut changes = Map::new();
        let mut done: Vec<String> = Vec::new();
        for side in ["left", "right"] {
            let t = g.get(side).filter(|t| truthy(t)).cloned().unwrap_or(json!({}));
            let mut team = Map::new();
            if truthy(t.get("name").unwrap_or(&Value::Null)) {
                team.insert("name".into(), t["name"].clone());
            }
            if truthy(t.get("short").unwrap_or(&Value::Null)) {
                team.insert("tricode".into(), json!(py_str(&t["short"]).chars().take(6).collect::<String>()));
            }
            if truthy(t.get("logo_url").unwrap_or(&Value::Null)) {
                let label = [t.get("short"), t.get("name")].into_iter().flatten().find(|v| truthy(v)).map(py_str).unwrap_or_else(|| side.into());
                let r = fetch(&py_str(&t["logo_url"]))
                    .and_then(|blob| enginelink::save_logo_bytes(&self.dirs.logos(), &format!("engine-{}", label), &blob).map_err(|e| enginelink::py_oserror(&e)));
                match r {
                    Ok(name) => {
                        team.insert("logo".into(), json!(format!("logos/{}", name)));
                    }
                    Err(e) => self.log.warn(format!("Couldn't fetch the {} logo from the GFX Engine: {}", side, e)),
                }
            }
            // (never the team's colour: the RL HUD's Colour boxes are its own,
            // Blue/Orange side colours, kept apart from Global's team colours)
            let score = match t.get("score") {
                None => String::new(),
                Some(v) => py_str(v),
            };
            if !score.is_empty() && score.chars().all(|c| c.is_ascii_digit()) {
                // (the series score: Global's is the one shown)
                team.insert("wins".into(), json!(score.parse::<i64>().unwrap_or(0)));
            }
            if !team.is_empty() {
                let what = ["name", "tricode"].iter().find_map(|k| team.get(*k).filter(|v| truthy(v)).map(py_str)).unwrap_or_else(|| "logo".into());
                done.push(format!("{}: {}", side, what));
                changes.insert(side.into(), Value::Object(team));
            }
        }
        // Its sponsors, in the HUD's sponsor rotation.
        let mut colour: Vec<String> = Vec::new();
        let l = self.log.clone();
        let logf = move |m: &str, level: &str| {
            l.log(m, level);
        };
        let (sponsors, secs) = enginelink::save_sponsors(g, fetch, &self.dirs.sponsors(), "sponsors/", Some(&logf), Some(&mut colour));
        if !sponsors.is_empty() {
            let n = sponsors.len();
            changes.insert("sponsors".into(), json!(sponsors));
            changes.insert("sponsor_colour".into(), json!(colour)); // (kept in their colours, not white)
            if truthy(&secs) {
                changes.insert("sponsor_seconds".into(), secs);
            }
            done.push(format!("{} sponsor{}", n, if n != 1 { "s" } else { "" }));
        }
        if changes.is_empty() {
            return Err("The engine's Global configuration has no team names, logos or sponsors yet".into());
        }
        self.config.update(&Value::Object(changes)).map_err(|e| py_err(&e))?;
        self.changed();
        Ok(done.join(", "))
    }

    /// `swap_sides(engine)`: the teams change sides (blue and orange): their
    /// names, tricodes, regions, logos, colours and games won (a team keeps
    /// its colour, as the engine's Global teams do when they swap).
    pub fn swap_sides(&self, engine: bool) {
        let _hold = engine.then(|| self.engine.hold_for_swap());
        let cfg = self.cfg();
        let mut left = cfg["right"].clone();
        let mut right = cfg["left"].clone();
        // A team on its side's colour (Blue #1BA9F5 / Orange #F26522) takes the
        // colour of the side it's on now; a team's own colour goes with it.
        for (side, team) in [("left", &mut left), ("right", &mut right)] {
            let c = team.get("color").cloned().unwrap_or(Value::Null);
            if is_side_colour(&c) && c != json!(side_colour(side)) {
                if let Some(t) = team.as_object_mut() {
                    t.insert("color".into(), json!(side_colour(side)));
                }
            }
        }
        let _ = self.config.update(&json!({"left": left, "right": right}));
        let rn = &cfg["right"]["name"];
        self.log.info(format!("Sides swapped: {} on blue", if truthy(rn) { py_str(rn) } else { "orange team".into() }));
        self.changed();
        if engine {
            // (connected: the GFX Engine's Global teams swap too, as the HUD follows them;
            // the Colour boxes stay here: RL's side colours never go into Global)
            self.engine.swap_global();
        }
    }

    pub fn changed(&self) {
        self.changes.bump();
    }

    /// `_builder_snapshot()`: what Custom design reads: what the GFX Engine
    /// gets, with the teams' logos.
    pub fn builder_snapshot(&self) -> Value {
        let mut snap = self.engine_snapshot(false, None);
        let cfg = self.cfg();
        let mut series = snap.get("series").filter(|s| truthy(s)).and_then(Value::as_object).cloned().unwrap_or_default();
        for side in ["left", "right"] {
            let team = if cfg.get(side).map(Value::is_object).unwrap_or(false) {
                cfg[side].clone()
            } else {
                cfg.get("match").filter(|m| truthy(m)).and_then(|m| m.get(side)).filter(|t| truthy(t)).cloned().unwrap_or(json!({}))
            };
            let short = [team.get("tricode"), team.get("short")].into_iter().flatten().find(|v| truthy(v)).cloned().unwrap_or(json!(""));
            let mut own = json!({"name": or_blank(team.get("name")), "short": short,
                                 "score": team.get("wins").filter(|w| truthy(w)).cloned().unwrap_or(json!(0)),
                                 "color": or_blank(team.get("color")), "logo": or_blank(team.get("logo"))});
            if let Some(theirs) = series.get(side).filter(|s| truthy(s)).and_then(Value::as_object) {
                for (k, v) in theirs {
                    if !v.is_null() && *v != json!("") {
                        own[k.as_str()] = v.clone();
                    }
                }
            }
            series.insert(side.into(), own);
        }
        if !series.contains_key("best_of") {
            let b = cfg
                .get("match")
                .filter(|m| truthy(m))
                .and_then(|m| m.get("best_of"))
                .filter(|b| truthy(b))
                .or(cfg.get("best_of").filter(|b| truthy(b)))
                .cloned()
                .unwrap_or(json!(3));
            series.insert("best_of".into(), b);
        }
        snap["series"] = Value::Object(series);
        if snap.get("event").is_none() {
            snap["event"] = or_blank(cfg.get("event"));
        }
        if snap.get("stage").is_none() {
            snap["stage"] = or_blank(cfg.get("stage"));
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
        self.out_signal.bump();
        self.reading.lock().client.stop();
        self.engine.stop();
        self.look.stop();
        self.stinger.stop();
        if let Some(d) = self.demo.lock().take() {
            d.stop();
        }
        if let Some(s) = self.server.lock().take() {
            s.stop();
        }
        self.changes.bump();
    }

    /// `host()`: where the server listens.
    pub fn host(&self) -> String {
        let cfg = self.cfg();
        if remoteaccess::wants_network() || truthy(cfg.get("allow_network").unwrap_or(&Value::Null)) {
            "0.0.0.0".into()
        } else {
            py_str(&cfg["http_host"])
        }
    }

    /// `logos()`: the team logos to pick from (built in, then uploaded).
    pub fn logos(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (folder, prefix) in [(self.dirs.web.join("assets").join("logos"), "assets/logos/"), (self.dirs.logos(), "logos/")] {
            if let Ok(rd) = std::fs::read_dir(&folder) {
                let mut names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
                names.sort();
                for n in names {
                    let low = n.to_lowercase();
                    if [".png", ".jpg", ".jpeg", ".webp", ".svg"].iter().any(|e| low.ends_with(e)) {
                        out.push(format!("{}{}", prefix, n));
                    }
                }
            }
        }
        out
    }

    /// `preview_goal(team)` (POST /api/stinger/preview).
    pub fn set_preview(&self, team: &Value) {
        *self.preview.lock() = json!({"at": fnum(now()), "team": if py::py_eq(team, &json!(1)) { 1 } else { 0 }});
        self.changed();
    }
}

/// `str(OSError)`.
pub fn py_err(e: &std::io::Error) -> String {
    enginelink::py_oserror(e)
}

/// POST JSON straight to another PC (never a proxy); an error status is an error.
pub fn post_json(url: &str, body: &Value, timeout: f64) -> Result<(), String> {
    let resp = enginelink::agent()
        .post(url)
        .config()
        .timeout_global(Some(std::time::Duration::from_secs_f64(timeout)))
        .build()
        .header("Content-Type", "application/json")
        .send(scc_core::pyjson::dumps(body).as_bytes());
    match resp {
        Ok(r) => {
            let code = r.status().as_u16();
            if (200..300).contains(&code) {
                Ok(())
            } else {
                Err(ureq::http::StatusCode::from_u16(code).ok().and_then(|s| s.canonical_reason()).unwrap_or("").to_string())
            }
        }
        Err(ureq::Error::Io(io)) if !io.to_string().starts_with("failed to lookup address information") => Err(enginelink::py_oserror(&io)),
        Err(ureq::Error::HostNotFound | ureq::Error::Io(_)) => Err(if cfg!(windows) {
            "[Errno 11001] getaddrinfo failed".into()
        } else {
            "[Errno -2] Name or service not known".into()
        }),
        Err(ureq::Error::Timeout(_)) => Err("timed out".into()),
        Err(ureq::Error::ConnectionFailed) => Err(if cfg!(windows) {
            "[WinError 10061] No connection could be made because the target machine actively refused it".into()
        } else {
            "[Errno 111] Connection refused".into()
        }),
        Err(e) => Err(e.to_string()),
    }
}

/// `save_upload(folder, prefix, name, data_url)`: an uploaded picture (a
/// data: URL) saved as <name>.<ext>; its path for the pages.
pub fn save_upload(folder: &Path, prefix: &str, name: &Value, data_url: &Value) -> Result<String, String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    static STEM: OnceLock<Regex> = OnceLock::new();
    let text = if truthy(data_url) { py_str(data_url) } else { String::new() };
    let re = RE.get_or_init(|| Regex::new(r"(?s)^data:image/(png|jpeg|webp|svg\+xml);base64,(.+)$").unwrap());
    let Some(m) = re.captures(&text) else { return Err("send a PNG, JPG, WebP or SVG image".into()) };
    let ext = match &m[1] {
        "png" => ".png",
        "jpeg" => ".jpg",
        "webp" => ".webp",
        _ => ".svg",
    };
    let raw = if truthy(name) { py_str(name) } else { "logo".to_string() };
    let (stem, _) = crate::replaystinger::splitext(crate::replaystinger::basename(&raw));
    let stem = STEM.get_or_init(|| Regex::new(r"[^A-Za-z0-9 _.-]+").unwrap()).replace_all(&stem, "").trim().to_string();
    let stem = if stem.is_empty() { "logo".to_string() } else { stem };
    std::fs::create_dir_all(folder).map_err(|e| py_err(&e))?;
    let data = py::b64decode(&m[2])?;
    std::fs::write(folder.join(format!("{}{}", stem, ext)), data).map_err(|e| py_err(&e))?;
    Ok(format!("{}{}{}", prefix, stem, ext))
}

/// `open_folder(path)`.
pub fn open_folder(path: &Path) -> Result<(), String> {
    std::fs::create_dir_all(path).map_err(|e| py_err(&e))?;
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
    #[cfg(not(windows))]
    {
        let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        std::process::Command::new(opener).arg(path).spawn().map_err(|e| {
            // (Popen's FileNotFoundError names the program)
            if e.kind() == std::io::ErrorKind::NotFound {
                format!("{}: '{}'", py_err(&e), opener)
            } else {
                py_err(&e)
            }
        })?;
    }
    Ok(())
}
