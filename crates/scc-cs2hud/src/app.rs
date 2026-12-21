//! The CS2 HUD: the game state from CS2's Game State Integration, the
//! observer's setup (CS2 found, files installed, display mode, launch, the
//! console link, joining a match), recordings, and the GFX Engine link.
//!
//! Its pages:
//!
//! ```text
//! /start      pick this PC's role: Observer (runs CS2) or Control
//! /control    the control panel, its pages: Observer setup (#/setup: readiness
//!             checklist, Launch CS2, Join, console), Live data (#/live: every
//!             value the HUD reads), Overview (recordings, players seen, the
//!             log), GFX Engine
//! /observer   -> /control#/setup;  /live -> /control#/live
//! ```
//!
//! CS2 posts its data to `/gsi` (with this PC's token, from the GSI file).

use crate::console::{self, Console};
use crate::gsi::Tracker;
use crate::record::Recorder;
use crate::{cfgfiles, config, launch, steam};
use parking_lot::Mutex;
use scc_core::http::{self, Req, Resp, Server};
use scc_core::log::Log;
use scc_core::pyjson::truthy;
use scc_core::signal::Signal;
use scc_core::store::JsonStore;
use scc_core::util::{get, int, monotonic, s};
use scc_shared::enginelink::{self, EngineLink, Options};
use scc_shared::remoteaccess::{self, WatchStop};
use scc_shared::updater::Updater;
use scc_shared::{appearance, perf};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

pub const SOURCE: &str = "CS2 HUD";
pub const SIDES: [&str; 2] = ["left", "right"];

/// A path -> a redirect ("/...") or the web file it serves.
pub fn page(path: &str) -> Option<&'static str> {
    match path {
        "/" => Some("/start"),
        "/start" => Some("start.html"),
        "/observer" => Some("/control#/setup"),
        "/live" => Some("/control#/live"),
        "/control" => Some("control.html"),
        _ => None,
    }
}

pub struct Cs2App {
    pub config: Arc<JsonStore>,
    pub updater: Updater,
    pub engine: Arc<EngineLink>,
    pub log: Arc<Log>,
    pub data_dir: PathBuf,
    pub web_dir: PathBuf,
    pub tracker: Mutex<Tracker>,
    pub console: Console,
    pub recorder: Arc<Recorder>,
    /// `version += 1; notify_all` on every change (the pages' stream).
    pub changes: Signal,
    /// CS2 was running when its files were (re)written: it must restart to read them.
    restart_needed: AtomicBool,
    /// (is CS2 running, when it was asked) so the checklist doesn't ask Windows on every poll
    running: Mutex<(bool, f64)>,
    /// The engine fields last sent (an update sends again only when they changed).
    sent_fields: Mutex<String>,
    /// steamid -> name, saved in players.json (Phase 2 links them to the teams' players).
    players: Mutex<Value>,
    stopped: Arc<AtomicBool>,
    server: Mutex<Option<(Server, String)>>,
    browser_watch: Mutex<Option<WatchStop>>,
}

fn obj(v: Value) -> Value {
    if v.is_object() {
        v
    } else {
        json!({})
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

impl Cs2App {
    pub fn new(config: JsonStore, data_dir: PathBuf, web_dir: PathBuf) -> Arc<Cs2App> {
        let config = Arc::new(config);
        if s(&config.key("gsi_token")).is_empty() {
            let _ = config.update(&json!({"gsi_token": config::new_token()}));
        } else if !config.path.exists() {
            let _ = config.save();
        }
        let log = scc_core::log::get(config::FOLDER);
        let players = scc_core::safefile::load_json(&data_dir.join("players.json")).filter(Value::is_object).unwrap_or(json!({}));
        Arc::new_cyclic(|me: &Weak<Cs2App>| {
            let (c_load, c_save) = (config.clone(), config.clone());
            let (w_snap, w_apply) = (me.clone(), me.clone());
            let opts = Options {
                source: SOURCE.into(),
                game: "cs2".into(),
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
                swap: Some(Box::new(|| {})), // (the teams are Global's)
            }
            .log_to(log.clone());
            Cs2App {
                config: config.clone(),
                updater: Updater::new(data_dir.clone(), Some(log.clone())),
                engine: EngineLink::start(opts),
                log: log.clone(),
                recorder: Arc::new(Recorder::new(data_dir.join("recordings"))),
                data_dir,
                web_dir,
                tracker: Mutex::new(Tracker::new()),
                console: Console::new(),
                changes: Signal::new(),
                restart_needed: AtomicBool::new(false),
                running: Mutex::new((false, -100.0)),
                sent_fields: Mutex::new(String::new()),
                players: Mutex::new(players),
                stopped: Arc::new(AtomicBool::new(false)),
                server: Mutex::new(None),
                browser_watch: Mutex::new(None),
            }
        })
    }

    pub fn cfg(&self) -> Value {
        self.config.get()
    }

    pub fn port(&self, cfg: &Value) -> u16 {
        if let Some((srv, _)) = self.server.lock().as_ref() {
            return srv.port;
        }
        int(get(cfg, "http_port"), config::PORT as i64) as u16
    }

    fn netcon_port(&self, cfg: &Value) -> u16 {
        int(get(get(cfg, "cs2"), "netcon_port"), 2121).clamp(1, 65535) as u16
    }

    // --- the game data ------------------------------------------------------------

    /// One update from CS2 (`POST /gsi`). Refused (Err) with the wrong token.
    pub fn gsi_post(self: &Arc<Self>, body: &Value) -> Result<(), String> {
        let token = s(get(get(body, "auth"), "token"));
        let want = s(&self.config.key("gsi_token"));
        if want.is_empty() || token != want {
            self.log.log_once(
                "gsi-token",
                "Game data from CS2 with the wrong token was refused: press Install files under Setup and restart CS2",
                "warn",
                60.0,
            );
            return Err("wrong token".into());
        }
        let t = monotonic();
        self.recorder.write(body, t);
        self.feed(body, t);
        Ok(())
    }

    /// Takes one update into the game state (from CS2 or a playback).
    pub fn feed(self: &Arc<Self>, body: &Value, t: f64) {
        let (fed, first) = {
            let mut tr = self.tracker.lock();
            let first = tr.updates == 0;
            (tr.feed(body, t), first)
        };
        if first {
            self.log.info("CS2 is sending game data");
        }
        if let Some(map) = fed.new_map {
            self.log.info(format!("Map: {}", map));
            self.on_new_map();
        }
        if !fed.new_players.is_empty() {
            self.remember_players(&fed.new_players);
        }
        self.changes.bump();
        let fields = self.engine_fields().to_string();
        let mut sent = self.sent_fields.lock();
        if *sent != fields {
            *sent = fields;
            drop(sent);
            self.engine.send_now();
        }
    }

    /// A map loaded: the observer cfg again (map changes can bring CS2's HUD back).
    fn on_new_map(self: &Arc<Self>) {
        let cfg = self.cfg();
        if !truthy(get(get(&cfg, "cs2"), "auto_exec")) || !self.console.connected() {
            return;
        }
        let w = Arc::downgrade(self);
        let port = self.netcon_port(&cfg);
        let _ = std::thread::Builder::new().name("cs2-exec".into()).spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            if let Some(a) = w.upgrade() {
                match a.console.send(port, &format!("exec {}", cfgfiles::OBSERVER_CFG)) {
                    Ok(()) => a.log.info("Observer settings run again for the new map (CS2's HUD hidden)"),
                    Err(e) => a.log.warn(format!("Couldn't run the observer settings: {}", e)),
                }
            }
        });
    }

    fn remember_players(&self, new: &[(String, String)]) {
        let mut p = self.players.lock();
        let mut changed = false;
        for (id, name) in new {
            let entry = p.as_object_mut().unwrap().entry(id.clone()).or_insert_with(|| json!({}));
            if s(get(entry, "name")) != *name {
                entry["name"] = json!(name);
                changed = true;
            }
        }
        if changed {
            let _ = scc_core::safefile::write_json(&self.data_dir.join("players.json"), &p, false, Some(2));
        }
    }

    pub fn live(&self) -> Value {
        self.tracker.lock().model(monotonic())
    }

    // --- the observer's setup ------------------------------------------------------

    fn cs2_dir(&self, cfg: &Value, steam: Option<&std::path::Path>) -> Option<PathBuf> {
        let typed = s(get(get(cfg, "cs2"), "path"));
        if !typed.is_empty() {
            let p = PathBuf::from(&typed);
            return steam::is_cs2(&p).then_some(p);
        }
        steam.and_then(steam::find_cs2)
    }

    fn cs2_running(&self) -> bool {
        let t = monotonic();
        let mut r = self.running.lock();
        if t - r.1 > 3.0 {
            *r = (launch::running(), t);
        }
        r.0
    }

    /// The readiness checklist: `{checks: [{key, label, ok, detail}], ready, ...}`.
    pub fn setup(&self) -> Value {
        let cfg = self.cfg();
        let port = self.port(&cfg);
        let token = s(get(&cfg, "gsi_token"));
        let steam_dir = steam::steam_dir();
        let cs2 = self.cs2_dir(&cfg, steam_dir.as_deref());
        let running = self.cs2_running();
        let files = cs2.as_ref().map(|c| cfgfiles::status(&steam::cfg_dir(c), port, &token)).unwrap_or_default();
        let files_ok = !files.is_empty() && files.iter().all(|f| f["current"] == true);
        let video = steam_dir.as_deref().and_then(steam::video_mode);
        let (status, age) = {
            let tr = self.tracker.lock();
            let t = monotonic();
            (tr.status(t), tr.age(t))
        };
        let typed = s(get(get(&cfg, "cs2"), "path"));
        let mut checks = vec![
            json!({"key": "cs2", "label": "CS2 found", "ok": cs2.is_some(),
                   "detail": match (&cs2, typed.is_empty()) {
                       (Some(c), _) => c.display().to_string(),
                       (None, false) => format!("No CS2 in {} (pick the folder holding the game folder)", typed),
                       (None, true) => if steam_dir.is_some() { "Steam is installed but CS2 isn't in its libraries".to_string() } else { "Steam wasn't found on this PC".to_string() },
                   }}),
            json!({"key": "files", "label": "Game data + observer files installed", "ok": files_ok,
                   "detail": if cs2.is_none() { "Needs CS2 first".to_string() }
                             else if files_ok { format!("{}, {}", cfgfiles::GSI_FILE, cfgfiles::OBSERVER_FILE) }
                             else { "Press Install files".to_string() }}),
            json!({"key": "video", "label": "Display mode lets the HUD show over the game",
                   "ok": video.as_ref().map(|(m, _)| m != "fullscreen"),
                   "detail": match &video {
                       Some((m, _)) if m == "fullscreen" => "CS2 is in Fullscreen: the HUD can't show over it. In CS2: Settings > Video > Display Mode > Fullscreen Windowed".to_string(),
                       Some((m, _)) => format!("CS2 is {}", if m == "windowed" { "Windowed" } else { "Fullscreen Windowed" }),
                       None => "Not known yet (CS2 hasn't saved its video settings on this PC)".to_string(),
                   }}),
        ];
        if self.restart_needed.load(Ordering::SeqCst) && running {
            checks.push(json!({"key": "restart", "label": "Restart CS2", "ok": false,
                               "detail": "The files were installed while CS2 was open: CS2 reads them only when it starts"}));
        }
        checks.push(json!({"key": "data", "label": "Getting game data", "ok": status == "live",
                           "detail": match status {
                               "live" => "All 10 players".to_string(),
                               "player" => "Only this player's data: join as a spectator, CSTV / FACEIT Playcast or a demo to get every player".to_string(),
                               "lost" => format!("Nothing from CS2 for {} s", age.unwrap_or(0.0) as i64),
                               _ => if running { "CS2 is running but sends nothing: install the files and restart CS2".to_string() } else { "Start CS2".to_string() },
                           }}));
        let ready = checks.iter().all(|c| c["ok"] != false);
        let netcon = self.netcon_port(&cfg);
        let extra = s(get(get(&cfg, "cs2"), "launch_options"));
        json!({
            "checks": checks,
            "ready": ready,
            "steam": steam_dir.map(|p| p.display().to_string()),
            "cs2": cs2.as_ref().map(|p| p.display().to_string()),
            "cfg_dir": cs2.as_ref().map(|c| steam::cfg_dir(c).display().to_string()),
            "files": files,
            "video": video.map(|(m, f)| json!({"mode": m, "file": f.display().to_string()})),
            "running": running,
            "console": {"port": netcon, "connected": self.console.connected()},
            "launch_options": launch::options(netcon, &extra, false).join(" "),
            "status": status,
        })
    }

    /// Writes the GSI file and the observer cfgs into CS2's cfg folder.
    pub fn install_files(&self) -> Result<String, String> {
        let cfg = self.cfg();
        let steam_dir = steam::steam_dir();
        let cs2 = self.cs2_dir(&cfg, steam_dir.as_deref()).ok_or("CS2 wasn't found: pick its folder first")?;
        let written = cfgfiles::install(&steam::cfg_dir(&cs2), self.port(&cfg), &s(get(&cfg, "gsi_token"))).map_err(|e| e.to_string())?;
        if written.is_empty() {
            return Ok("The files were already up to date".into());
        }
        let running = launch::running();
        if running {
            self.restart_needed.store(true, Ordering::SeqCst);
        }
        let msg = format!("Installed {} in {}{}", written.join(", "), steam::cfg_dir(&cs2).display(), if running { ". Restart CS2 so it reads them" } else { "" });
        self.log.info(&msg);
        self.changes.bump();
        Ok(msg)
    }

    /// Installs the files (when needed) and starts CS2 ready for the HUD.
    pub fn launch(&self) -> Result<String, String> {
        if self.cs2_running() && launch::running() {
            return Err("CS2 is already running. Close it first to start it with the HUD's settings (the files are read only at start)".into());
        }
        let _ = self.install_files()?;
        self.restart_needed.store(false, Ordering::SeqCst);
        let cfg = self.cfg();
        let steam_dir = steam::steam_dir();
        let cs2 = self.cs2_dir(&cfg, steam_dir.as_deref());
        let args = launch::options(self.netcon_port(&cfg), &s(get(get(&cfg, "cs2"), "launch_options")), false);
        let steam_exe = steam_dir.as_deref().map(steam::steam_exe);
        let exe = cs2.as_deref().map(steam::cs2_exe);
        let msg = launch::launch(steam_exe.as_deref(), exe.as_deref(), &args)?;
        *self.running.lock() = (true, monotonic());
        self.log.info(&msg);
        Ok(msg)
    }

    /// Joins what was pasted in the Join box (through CS2's console).
    pub fn join(&self, text: &str, password: &str) -> Result<Vec<String>, String> {
        let cmds = console::join_commands(text, password)?;
        let port = self.netcon_port(&self.cfg());
        for c in &cmds {
            self.console.send(port, c)?;
        }
        let last: String = text.trim().chars().take(300).collect();
        if !last.to_lowercase().contains("password") {
            let _ = self.config.update(&json!({"join": {"last": last}}));
        }
        let shown: Vec<String> = cmds.iter().map(|c| if c.starts_with("password") { "password \"…\"".to_string() } else { c.clone() }).collect();
        self.log.info(format!("Joining: {}", shown.join("; ")));
        Ok(shown)
    }

    // --- the SCC GFX Engine ----------------------------------------------------------

    fn network(&self, cfg: &Value) -> bool {
        remoteaccess::wants_network() || truthy(get(cfg, "allow_network"))
    }

    /// The "CS2 HUD" table's fields (Phase 1: the match as CS2 has it).
    pub fn engine_fields(&self) -> Value {
        let m = self.live();
        let mut f = Map::new();
        f.insert("status".into(), m["status"].clone());
        f.insert("map".into(), m["map"]["name"].clone());
        f.insert("map_phase".into(), m["map"]["phase"].clone());
        f.insert("round".into(), json!(m["round"]["number"].to_string()));
        f.insert("round_phase".into(), m["round"]["phase"].clone());
        f.insert("bomb".into(), m["bomb"]["state"].clone());
        for side in ["ct", "t"] {
            f.insert(format!("{}_name", side), m["teams"][side]["name"].clone());
            f.insert(format!("{}_score", side), json!(m["teams"][side]["score"].to_string()));
        }
        let observed = s(&m["observed"]);
        let name = m["players"].as_array().and_then(|ps| ps.iter().find(|p| s(&p["steamid"]) == observed)).map(|p| s(&p["name"])).unwrap_or_default();
        f.insert("observed".into(), json!(name));
        Value::Object(f)
    }

    pub fn engine_snapshot(&self) -> Value {
        json!({"fields": self.engine_fields(), "series": {}})
    }

    /// The GFX Engine's teams (names, short names, colours) into the HUD.
    pub fn engine_apply_global(&self, g: &Value, _fetch: &enginelink::Fetch) -> Result<String, String> {
        let mut changes = Map::new();
        let mut done = Vec::new();
        for side in SIDES {
            let t = obj(get(g, side).clone());
            let name = s(get(&t, "name"));
            if !name.is_empty() {
                done.push(format!("{}: {}", side, name));
            }
            changes.insert(side.into(), json!({"name": name, "short": s(get(&t, "short")).chars().take(8).collect::<String>(), "color": s(get(&t, "color"))}));
        }
        if done.is_empty() {
            return Err("The engine's Global configuration has no teams yet".into());
        }
        self.config.update(&Value::Object(changes)).map_err(|e| e.to_string())?;
        self.changes.bump();
        Ok(done.join(", "))
    }

    // --- what the pages see ---------------------------------------------------------

    pub fn info(&self) -> Value {
        let cfg = self.cfg();
        let port = self.port(&cfg);
        let lan = if self.network(&cfg) { Some(scc_core::util::lan_ip()) } else { None };
        json!({"port": port, "lan_url": lan.map(|l| format!("http://{}:{}", l, port)), "network": truthy(get(&cfg, "allow_network")),
               "update": self.updater.info(), "data_dir": self.data_dir.display().to_string(), "engine": self.engine.status()})
    }

    /// The state the control and observer pages show (the game state is /api/live).
    pub fn state(&self) -> Value {
        let mut cfg = self.cfg();
        if let Some(o) = cfg.as_object_mut() {
            o.remove("gsi_token");
        }
        let (status, age, rate, updates, map) = {
            let tr = self.tracker.lock();
            let t = monotonic();
            (tr.status(t), tr.age(t), tr.rate(t), tr.updates, s(get(get(&tr.raw, "map"), "name")))
        };
        let players: Vec<Value> = self.players.lock().as_object().map(|m| m.iter().map(|(id, p)| json!({"steamid": id, "name": p["name"]})).collect()).unwrap_or_default();
        json!({
            "config": cfg, "app": self.info(), "game": "cs2",
            "data": {"status": status, "age": age, "rate": round1(rate), "updates": updates, "map": map},
            "console": {"connected": self.console.connected(), "port": self.netcon_port(&self.cfg())},
            "recording": self.recorder.recording(), "playing": self.recorder.playing(),
            "recordings": self.recorder.list(), "players": players,
        })
    }

    // --- changes ------------------------------------------------------------------------

    pub fn wait(&self, timeout: f64) {
        self.changes.wait(Duration::from_secs_f64(timeout));
    }

    pub fn version(&self) -> u64 {
        self.changes.version()
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.recorder.stop_playing();
        let _ = self.recorder.stop();
        if let Some(w) = self.browser_watch.lock().take() {
            w.set();
        }
        self.console.close();
        self.engine.stop();
        if let Some((srv, _)) = self.server.lock().take() {
            srv.stop();
        }
        self.changes.bump();
    }

    pub fn host(&self) -> String {
        let cfg = self.cfg();
        if self.network(&cfg) {
            "0.0.0.0".into()
        } else {
            s(get(&cfg, "http_host"))
        }
    }

    pub fn set_network(self: &Arc<Self>, on: bool) -> std::io::Result<()> {
        self.config.update(&json!({"allow_network": on}))?;
        self.restart_server();
        self.log.info(if on { "Other PCs on the network can now reach the HUD" } else { "The HUD is now only reachable from this PC" });
        self.changes.bump();
        Ok(())
    }

    // --- the web server -------------------------------------------------------------------

    fn bind(self: &Arc<Self>, host: &str, port: u16) -> std::io::Result<Server> {
        let w = Arc::downgrade(self);
        http::serve(
            host,
            port,
            Arc::new(move |req: Req| match w.upgrade() {
                Some(app) => app.handle(req),
                None => Resp::error("the HUD stopped", 503),
            }),
        )
    }

    /// Starts the web server (an error when the port is taken). When the port
    /// changed since the GSI file was written, the file is brought up to date.
    pub fn start_server(self: &Arc<Self>) -> std::io::Result<u16> {
        let port = int(get(&self.cfg(), "http_port"), config::PORT as i64) as u16;
        let host = self.host();
        let server = self.bind(&host, port)?;
        let port = server.port;
        *self.server.lock() = Some((server, host));
        let w = Arc::downgrade(self);
        *self.browser_watch.lock() = Some(remoteaccess::watch(
            move || {
                if let Some(a) = w.upgrade() {
                    a.restart_server();
                }
            },
            2.0,
        ));
        // (files installed before: kept up to date with this port and token)
        let cfg = self.cfg();
        if let Some(cs2) = self.cs2_dir(&cfg, steam::steam_dir().as_deref()) {
            let st = cfgfiles::status(&steam::cfg_dir(&cs2), port, &s(get(&cfg, "gsi_token")));
            if st.iter().any(|f| f["installed"] == true) && st.iter().any(|f| f["current"] == false) {
                if let Err(e) = self.install_files() {
                    self.log.warn(format!("Couldn't update CS2's files: {}", e));
                }
            }
        }
        self.log.info(format!("CS2 HUD {} running - observer setup http://localhost:{}/observer", self.updater.current, port));
        Ok(port)
    }

    fn restart_server(self: &Arc<Self>) {
        let host = self.host();
        let mut slot = self.server.lock();
        let Some((old, old_host)) = slot.take() else { return };
        if old_host == host {
            *slot = Some((old, old_host));
            return;
        }
        let port = old.port;
        old.stop();
        drop(old);
        for _ in 0..100 {
            match self.bind(&host, port) {
                Ok(srv) => {
                    *slot = Some((srv, host));
                    return;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(30)),
            }
        }
        self.log.error(format!("Couldn't listen on port {} again ({})", port, host));
    }

    pub fn handle(self: &Arc<Self>, mut req: Req) -> Resp {
        if req.method == "OPTIONS" {
            return Resp::options();
        }
        // (CS2's own posts come first: many a second, no cookies to check)
        if req.method == "POST" && req.path == "/gsi" {
            if !req.is_local() && !truthy(get(&self.cfg(), "allow_network")) {
                return Resp::error("game data only from this PC", 403);
            }
            return match req.json() {
                Ok(b) => match self.gsi_post(&b) {
                    Ok(()) => Resp::text("", "text/plain"),
                    Err(e) => Resp::error(e, 403),
                },
                Err(e) => Resp::error(e, 400),
            };
        }
        if req.method == "GET" || req.method == "POST" {
            let allow = truthy(get(&self.cfg(), "allow_network"));
            if let Some(r) = remoteaccess::handle(&mut req, allow) {
                return r;
            }
        }
        match req.method.as_str() {
            "GET" => self.do_get(&req),
            "POST" => self.do_post(&req),
            _ => Resp::error("Unsupported method", 501),
        }
    }

    fn do_get(self: &Arc<Self>, req: &Req) -> Resp {
        if let Some(r) = appearance::handle(req, &self.data_dir) {
            return r;
        }
        let mut path = req.path.clone();
        if let Some(target) = page(&path) {
            if target.starts_with('/') {
                return Resp::redirect(target);
            }
            path = format!("/{}", target);
        }
        match path.as_str() {
            "/api/state" => return Resp::json(&self.state()),
            "/api/live" => return Resp::json(&self.live()),
            "/api/raw" => {
                let mut raw = self.tracker.lock().raw.clone();
                if let Some(o) = raw.as_object_mut() {
                    o.remove("auth");
                }
                return Resp::json(&raw);
            }
            "/api/setup" => return Resp::json(&self.setup()),
            "/api/console" => return Resp::json(&json!({"connected": self.console.connected(), "lines": self.console.lines(80)})),
            "/api/stream" => return self.stream(),
            "/api/engine" => return Resp::json(&self.engine.status()),
            "/api/log" => {
                let after = req.q("after").and_then(|a| a.trim().parse::<u64>().ok()).unwrap_or(0);
                return Resp::json(&json!({"lines": self.log.since(after)}));
            }
            _ => {}
        }
        let rel = scc_core::util::unquote(&path);
        match scc_core::paths::safe_join(&self.web_dir, rel.trim_start_matches('/')) {
            Some(full) if full.is_file() => Resp::file(&full),
            _ => Resp::not_found(),
        }
    }

    /// Server-sent events: the game state, at most 10 times a second.
    fn stream(self: &Arc<Self>) -> Resp {
        let w = Arc::downgrade(self);
        Resp::sse(move |tx| {
            let mut last = u64::MAX;
            let mut sent = 0.0f64;
            loop {
                let Some(app) = w.upgrade() else { return };
                if app.stopped.load(Ordering::SeqCst) {
                    return;
                }
                let v = app.version();
                let t = monotonic();
                if v != last || t - sent >= 2.0 {
                    last = v;
                    sent = t;
                    if !tx.event(&app.live()) {
                        return;
                    }
                }
                if tx.closed() {
                    return;
                }
                drop(app);
                std::thread::sleep(Duration::from_millis(100));
            }
        })
        .set_header("Connection", "close")
    }

    fn do_post(self: &Arc<Self>, req: &Req) -> Resp {
        let path = req.path.as_str();
        if let Some(r) = appearance::handle(req, &self.data_dir) {
            return r;
        }
        if !req.is_local() {
            return Resp::error("settings can only be changed on the HUD's own PC", 403);
        }
        let r = (|| -> Result<Value, String> {
            let body = obj(req.json()?);
            if path.starts_with("/api/engine/") {
                return match self.engine.handle("POST", path, &body) {
                    None => Err("not found".into()),
                    Some(Ok(v)) => Ok(v),
                    Some(Err(e)) => Err(e.to_string()),
                };
            }
            let msg = |m: String| json!({"ok": true, "message": m});
            match path {
                "/api/setup/install" => Ok(msg(self.install_files()?)),
                "/api/setup/path" => {
                    let p = s(get(&body, "path")).trim().trim_matches('"').to_string();
                    if !p.is_empty() && !steam::is_cs2(&PathBuf::from(&p)) {
                        return Err("That folder isn't CS2's (it should hold the game folder, e.g. ...\\steamapps\\common\\Counter-Strike Global Offensive)".into());
                    }
                    self.config.update(&json!({"cs2": {"path": p}})).map_err(|e| e.to_string())?;
                    self.changes.bump();
                    Ok(self.setup())
                }
                "/api/setup/options" => {
                    let mut c = Map::new();
                    if let Some(o) = body.get("launch_options") {
                        c.insert("launch_options".into(), json!(s(o).chars().filter(|c| !c.is_control()).take(300).collect::<String>()));
                    }
                    if let Some(p) = body.get("netcon_port") {
                        let p = int(p, 0);
                        if !(1024..=65535).contains(&p) {
                            return Err("The console port must be 1024-65535".into());
                        }
                        c.insert("netcon_port".into(), json!(p));
                    }
                    if let Some(a) = body.get("auto_exec") {
                        c.insert("auto_exec".into(), json!(truthy(a)));
                    }
                    self.config.update(&json!({"cs2": c})).map_err(|e| e.to_string())?;
                    self.changes.bump();
                    Ok(self.setup())
                }
                "/api/launch" => Ok(msg(self.launch()?)),
                "/api/join" => Ok(json!({"ok": true, "sent": self.join(&s(get(&body, "text")), &s(get(&body, "password")))?})),
                "/api/console" => {
                    let cmd = s(get(&body, "cmd"));
                    self.console.send(self.netcon_port(&self.cfg()), &cmd)?;
                    Ok(json!({"ok": true}))
                }
                "/api/observer" => {
                    let on = truthy(get(&body, "on"));
                    let cfg = if on { cfgfiles::OBSERVER_CFG } else { "scc_observer_off" };
                    self.console.send(self.netcon_port(&self.cfg()), &format!("exec {}", cfg))?;
                    Ok(msg(if on { "CS2's HUD hidden".into() } else { "CS2's HUD back".into() }))
                }
                "/api/record" => {
                    if truthy(get(&body, "on")) {
                        let name = self.recorder.start(monotonic()).map_err(|e| e.to_string())?;
                        self.log.info(format!("Recording the game data to {}", name));
                        Ok(msg(name))
                    } else {
                        let (name, n) = self.recorder.stop().ok_or("Not recording")?;
                        self.log.info(format!("Recording saved: {} ({} updates)", name, n));
                        Ok(msg(format!("{} ({} updates)", name, n)))
                    }
                }
                "/api/replay" => {
                    let file = s(get(&body, "file"));
                    if file.is_empty() {
                        self.recorder.stop_playing();
                        return Ok(msg("Playback stopped".into()));
                    }
                    let w = Arc::downgrade(self);
                    self.recorder.play(&file, scc_core::util::float(get(&body, "speed"), 1.0), self.stopped.clone(), move |b| {
                        if let Some(a) = w.upgrade() {
                            a.feed(b, monotonic());
                        }
                    })?;
                    self.log.info(format!("Playing back {}", file));
                    Ok(msg(format!("Playing {}", file)))
                }
                "/api/start" => {
                    let mut c = Map::new();
                    if let Some(l) = body.get("last") {
                        let l = s(l);
                        if !["", "observer", "control"].contains(&l.as_str()) {
                            return Err("role must be observer or control".into());
                        }
                        c.insert("last".into(), json!(l));
                    }
                    if let Some(a) = body.get("auto") {
                        c.insert("auto".into(), json!(truthy(a)));
                    }
                    self.config.update(&json!({"start": c})).map_err(|e| e.to_string())?;
                    Ok(json!({"ok": true}))
                }
                "/api/network" => {
                    self.set_network(truthy(get(&body, "on"))).map_err(|e| e.to_string())?;
                    Ok(self.state())
                }
                "/api/update/check" => {
                    self.updater.check();
                    Ok(self.state())
                }
                _ => Err("not found".into()),
            }
        })();
        match r {
            Ok(v) => Resp::json(&v),
            Err(e) if e == "not found" => Resp::not_found(),
            Err(e) => Resp::error(e, 400),
        }
    }
}

/// What the app keeps of a running CS2 HUD.
pub struct Part {
    pub app: Arc<Cs2App>,
}

impl scc_core::part::PartApp for Part {
    fn port(&self) -> u16 {
        let cfg = self.app.cfg();
        self.app.port(&cfg)
    }
    fn version(&self) -> String {
        self.app.updater.current.clone()
    }
    fn busy(&self) -> Option<String> {
        self.app.updater.busy()
    }
    fn stop(&self) {
        self.app.stop();
    }
    fn perf(&self) -> Value {
        perf::report(Some("cs2"), false)
    }
}
