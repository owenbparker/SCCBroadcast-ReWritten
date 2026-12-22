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
//! /overlay    the HUD over the game (1920x1080, see-through): OBS browser
//!             source, the GFX Engine's "In-game HUD (CS2 HUD)", and this PC's
//!             Show HUD on game window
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
pub const OVERLAY_ID: &str = "cs2hud-overlay";

trait IfEmpty {
    fn if_empty(self, other: &str) -> String;
}
impl IfEmpty for String {
    fn if_empty(self, other: &str) -> String {
        if self.is_empty() {
            other.to_string()
        } else {
            self
        }
    }
}

/// "de_dust2" -> "Dust2" (the name the map bans graphic shows).
pub fn nice_map(map: &str) -> String {
    let n = map.trim_start_matches("de_").trim_start_matches("cs_");
    let mut c = n.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// A path -> a redirect ("/...") or the web file it serves.
pub fn page(path: &str) -> Option<&'static str> {
    match path {
        "/" => Some("/start"),
        "/start" => Some("start.html"),
        "/observer" => Some("/control#/setup"),
        "/live" => Some("/control#/live"),
        "/control" => Some("control.html"),
        "/overlay" => Some("overlay.html"),
        "/scoreboard" => Some("scoreboard.html"),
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
    /// The radar's map data (numbers + pictures), per map, read once.
    pub radar: crate::radar::Radar,
    radar_cache: Mutex<std::collections::HashMap<String, Value>>,
    /// HLAE mode's WebSocket server (the script in CS2 connects to it).
    hlae: Mutex<Option<crate::hlae::Bridge>>,
    hlae_token: Arc<Mutex<String>>,
    /// (map, round -> "left"/"right" that won it), noted as each round ends
    /// (so halftime side changes don't move past rounds).
    round_log: Mutex<(String, std::collections::BTreeMap<i64, String>)>,
    /// The last game that ended, for the GFX Engine to save ("game_end",
    /// see scc-gfxengine's gamelog.rs).
    game_end: Mutex<Option<Value>>,
    pub director: Mutex<crate::director::Director>,
    /// When the camera was last moved by the auto observer.
    last_auto: Mutex<f64>,
    /// Player cams (the SCC Player Cam app, Counter-Strike 2 mode: by in-game name).
    pub cams: scc_codhud::cams::Hub,
}

fn obj(v: Value) -> Value {
    if v.is_object() {
        v
    } else {
        json!({})
    }
}

/// A played map with its two sides turned round: its winner, its players and
/// each of `pairs`.
fn turn_round(map: &mut Value, pairs: &[(&str, &str)]) {
    let Some(o) = map.as_object_mut() else { return };
    for (a, b) in pairs {
        let (l, r) = (o.get(*a).cloned().unwrap_or_default(), o.get(*b).cloned().unwrap_or_default());
        o.insert((*a).into(), r);
        o.insert((*b).into(), l);
    }
    let w = match o.get("winner").and_then(Value::as_str) {
        Some("left") => "right",
        Some("right") => "left",
        _ => "",
    };
    o.insert("winner".into(), json!(w));
    if let Some(p) = o.get("players").filter(|p| p.is_object()) {
        let p = json!({"left": p["right"], "right": p["left"]});
        o.insert("players".into(), p);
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
        let players = scc_core::safefile::read_settings(&data_dir.join("players.json")).unwrap_or(json!({}));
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
                radar: crate::radar::Radar::new(&data_dir),
                radar_cache: Mutex::new(Default::default()),
                hlae: Mutex::new(None),
                round_log: Mutex::new(Default::default()),
                game_end: Mutex::new(None),
                director: Mutex::new(crate::director::Director::new()),
                last_auto: Mutex::new(-100.0),
                cams: scc_codhud::cams::Hub::new(log.clone()),
                hlae_token: Arc::new(Mutex::new(String::new())),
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
            let hlae = self.hlae_connected();
            let mut tr = self.tracker.lock();
            let first = tr.updates == 0;
            tr.hlae_kills = hlae;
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
        self.capture_lineups(false);
        self.note_rounds();
        self.check_map_end();
        self.direct(t);
        self.changes.bump();
        let fields = self.engine_fields().to_string();
        let mut sent = self.sent_fields.lock();
        if *sent != fields {
            *sent = fields;
            drop(sent);
            self.engine.send_now();
        }
    }

    /// Keeps the link to CS2's console up while CS2 runs, so the settings run
    /// on every map and the auto observer works without a command typed first.
    fn keep_console(w: &std::sync::Weak<Cs2App>) {
        let mut waited = 0;
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let Some(a) = w.upgrade() else { return };
            if a.stopped.load(Ordering::SeqCst) {
                return;
            }
            waited += 1;
            if waited < 12 {
                continue;
            }
            waited = 0;
            let playing = a.tracker.lock().age(monotonic()).map(|t| t < 10.0).unwrap_or(false);
            if a.console.connected() || !(playing || a.cs2_running()) {
                continue;
            }
            if a.console.open(a.netcon_port(&a.cfg())).is_ok() {
                a.log.info("Connected to CS2's console");
                a.on_new_map();
            }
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
        if truthy(get(get(&cfg, "hlae"), "on")) {
            let h = self.hlae_state(&cfg);
            let found = !h["found"].is_null();
            checks.push(json!({"key": "hlae", "label": "HLAE (exact kill feed, smooth radar)", "ok": found && (h["connected"] == true || !running),
                               "detail": if !found { "HLAE wasn't found: pick your HLAE folder, or turn HLAE mode off".to_string() }
                                         else if h["connected"] == true { "Connected to CS2".to_string() }
                                         else if running { "CS2 is running without the HLAE bridge: start CS2 with Launch CS2 (works on CSTV, demos and servers with tv_secure_bypass 1). The kill feed comes from game data meanwhile".to_string() }
                                         else { "Launch CS2 starts it through HLAE".to_string() }}));
        }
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
            "launch_options": launch::options(netcon, &extra, truthy(get(get(&cfg, "hlae"), "on"))).join(" "),
            "hlae": self.hlae_state(&cfg),
            "status": status,
        })
    }

    /// Writes the GSI file and the observer cfgs into CS2's cfg folder.
    pub fn install_files(&self) -> Result<String, String> {
        let cfg = self.cfg();
        let steam_dir = steam::steam_dir();
        let cs2 = self.cs2_dir(&cfg, steam_dir.as_deref()).ok_or("CS2 wasn't found: pick its folder first")?;
        let mut written = cfgfiles::install(&steam::cfg_dir(&cs2), self.port(&cfg), &s(get(&cfg, "gsi_token"))).map_err(|e| e.to_string())?;
        if truthy(get(get(&cfg, "hlae"), "on")) {
            let dir = steam::cfg_dir(&cs2);
            let js = dir.join(crate::hlae::SCRIPT_FILE);
            for (path, text) in [(js.clone(), crate::hlae::script(&s(get(&cfg, "gsi_token")))), (dir.join(crate::hlae::CFG_FILE), crate::hlae::cfg(&js))] {
                if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
                    scc_core::safefile::write_text(&path, &text, true).map_err(|e| e.to_string())?;
                    written.push(path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string());
                }
            }
        }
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
        let hlae_on = truthy(get(get(&cfg, "hlae"), "on"));
        let mut args = launch::options(self.netcon_port(&cfg), &s(get(get(&cfg, "cs2"), "launch_options")), hlae_on);
        let steam_exe = steam_dir.as_deref().map(steam::steam_exe);
        let exe = cs2.as_deref().map(steam::cs2_exe);
        let msg = if hlae_on {
            let dir = self.hlae_dir(&cfg).ok_or("HLAE mode is on but HLAE wasn't found (turn it off, or pick your HLAE folder)")?;
            let cs2_exe = exe.filter(|e| e.is_file()).ok_or("cs2.exe wasn't found: set CS2's folder under Setup")?;
            args.push("+exec".into());
            args.push(crate::hlae::CFG_FILE.trim_end_matches(".cfg").into());
            let hl = crate::hlae::exe_in(&dir).unwrap_or_default();
            let a = crate::hlae::launch_args(&dir, &cs2_exe, &args);
            std::process::Command::new(&hl).current_dir(&dir).args(&a).spawn().map_err(|e| format!("Couldn't start HLAE: {e}"))?;
            format!("Starting CS2 through HLAE with {}", args.join(" "))
        } else {
            launch::launch(steam_exe.as_deref(), exe.as_deref(), &args)?
        };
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
        let sides = self.sides(&m);
        let players = m["players"].as_array().cloned().unwrap_or_default();
        if let Some(p) = players.iter().find(|p| s(&p["steamid"]) == observed) {
            for k in ["kills", "assists", "deaths", "health", "armor", "money", "round_kills"] {
                f.insert(format!("observed_{k}"), json!(p[k].to_string()));
            }
            f.insert("observed_adr".into(), json!(format!("{:.0}", p["adr"].as_f64().unwrap_or(0.0))));
            f.insert("observed_weapon".into(), json!(s(&p["active"])));
        }
        for side in SIDES {
            let gs = s(&sides[side]);
            f.insert(format!("{}_side", side), json!(gs));
            f.insert(format!("{}_score", side), json!(m["teams"][gs.as_str()]["score"].to_string()));
            let mine: Vec<&Value> = players.iter().filter(|p| s(&p["side"]) == gs).take(5).collect();
            let sum = |k: &str| mine.iter().map(|p| p[k].as_i64().unwrap_or(0)).sum::<i64>();
            f.insert(format!("{side}_money"), json!(sum("money").to_string()));
            f.insert(format!("{side}_equipment"), json!(sum("equip_value").to_string()));
            f.insert(format!("{side}_alive"), json!(mine.iter().filter(|p| p["alive"] == true).count().to_string()));
            for (i, p) in mine.iter().enumerate() {
                let n = i + 1;
                f.insert(format!("{side}_p{n}_name"), json!(s(&p["name"])));
                f.insert(format!("{side}_p{n}_kills"), json!(p["kills"].to_string()));
                f.insert(format!("{side}_p{n}_deaths"), json!(p["deaths"].to_string()));
                f.insert(format!("{side}_p{n}_assists"), json!(p["assists"].to_string()));
                f.insert(format!("{side}_p{n}_steamid"), json!(s(&p["steamid"])));
                for k in ["hs_pct", "mvps"] {
                    f.insert(format!("{side}_p{n}_{k}"), json!(p[k].as_f64().map(|v| format!("{v:.0}")).unwrap_or_default()));
                }
                f.insert(format!("{side}_p{n}_adr"), json!(format!("{:.0}", p["adr"].as_f64().unwrap_or(0.0))));
            }
        }
        let r = &m["round"];
        let win = s(&r["win_team"]);
        f.insert("round_winner".into(), json!(if win.is_empty() { String::new() } else if s(&sides["left"]) == win { "left".into() } else { "right".to_string() }));
        f.insert("round_win_how".into(), m["round_wins"].as_array().and_then(|a| a.last()).map(|w| w["how"].clone()).unwrap_or(json!("")));
        f.insert("bomb_timer".into(), json!(if s(&m["bomb"]["state"]) == "planted" { format!("{:.0}", m["bomb"]["countdown"].as_f64().unwrap_or(0.0)) } else { String::new() }));
        Value::Object(f)
    }

    pub fn engine_snapshot(&self) -> Value {
        let cfg = self.cfg();
        let hud = json!({"port": self.port(&cfg), "network": self.network(&cfg),
                         "graphics": [{"id": "hud", "name": "In-game HUD", "path": "/overlay", "kind": "overlay"},
                                      {"id": "scoreboard", "name": "CS2 scoreboard", "path": "/scoreboard", "kind": "board", "backdrop": true},
                                      {"id": "postgame", "name": "CS2 post-game stats", "path": "/scoreboard?post=1", "kind": "board", "backdrop": true}]});
        let ser = get(&cfg, "series");
        let series = json!({"left": {"score": int(get(ser, "left"), 0)}, "right": {"score": int(get(ser, "right"), 0)}, "best_of": int(get(ser, "best_of"), 3)});
        let mut out = json!({"fields": self.engine_fields(), "series": series, "hud": hud, "map_bans": self.veto_snapshot(&cfg)});
        if let Some(end) = self.game_end.lock().clone() {
            out["game_end"] = end;
        }
        out
    }

    /// The map that just ended, as the engine saves it. The same map counted
    /// again (the sides swapped or the maps reset after it) is the same game.
    fn note_game_end(&self, cfg: &Value, map: &str, l: i64, r: i64, winner: &str) {
        let now = scc_core::util::now();
        let mut end = self.game_end.lock();
        let same = end.as_ref().filter(|e| {
            let (a, b) = (e["score"]["left"].as_i64(), e["score"]["right"].as_i64());
            s(&e["map"]) == map && (a, b).min((b, a)) == (Some(l), Some(r)).min((Some(r), Some(l))) && now - e["at"].as_f64().unwrap_or(0.0) < 1800.0
        });
        let (key, at) = match same {
            Some(e) => (s(&e["key"]), e["at"].as_f64().unwrap_or(now)),
            None => (format!("{map}-{}", now as i64), now),
        };
        *end = Some(json!({"key": key, "at": at, "map": map, "mode": "", "score": {"left": l, "right": r}, "winner": winner,
                           "teams": {"left": s(get(get(cfg, "left"), "name")), "right": s(get(get(cfg, "right"), "name"))},
                           "fields": self.engine_fields()}));
    }

    // --- which CS2 team is which Global team -------------------------------------------

    /// `{"left": "ct" | "t", "right": ..., "how": "lineups" | "names" | "default"}`:
    /// the CS2 side each Global team is on now. By the players (the lineups
    /// taken at go live), else by the team names CS2 has, else CT on the left.
    pub fn sides(&self, m: &Value) -> Value {
        let cfg = self.cfg();
        let sc = get(&cfg, "sides");
        let ids = |k: &str| -> Vec<String> { get(sc, k).as_array().map(|a| a.iter().map(s).collect()).unwrap_or_default() };
        let (left_ids, right_ids) = (ids("left"), ids("right"));
        let players = m["players"].as_array().cloned().unwrap_or_default();
        let count = |list: &[String], side: &str| players.iter().filter(|p| s(&p["side"]) == side && list.contains(&s(&p["steamid"]))).count() as i64;
        let mut how = "default";
        let mut left_ct = true;
        let score = count(&left_ids, "ct") - count(&left_ids, "t") + count(&right_ids, "t") - count(&right_ids, "ct");
        if score != 0 {
            how = "lineups";
            left_ct = score > 0;
        } else {
            let gl = s(get(get(&cfg, "left"), "name")).to_lowercase();
            let gls = s(get(get(&cfg, "left"), "short")).to_lowercase();
            let gr = s(get(get(&cfg, "right"), "name")).to_lowercase();
            let is = |team: &str, n: &str, sh: &str| !team.is_empty() && (team == n || (!sh.is_empty() && team == sh));
            let ct = s(&m["teams"]["ct"]["name"]).to_lowercase();
            let tt = s(&m["teams"]["t"]["name"]).to_lowercase();
            if is(&ct, &gl, &gls) || is(&tt, &gr, "") {
                how = "names";
            } else if is(&tt, &gl, &gls) || is(&ct, &gr, "") {
                how = "names";
                left_ct = false;
            }
        }
        if truthy(get(sc, "swap")) {
            left_ct = !left_ct;
        }
        let (l, r) = if left_ct { ("ct", "t") } else { ("t", "ct") };
        json!({"left": l, "right": r, "how": how})
    }

    /// A map ended (CS2's gameover): +1 to the winner's series score and the
    /// map into the maps played. Once per map.
    fn check_map_end(&self) {
        let m = self.live();
        if s(&m["status"]) != "live" {
            return;
        }
        let phase = s(&m["map"]["phase"]);
        if phase != "gameover" {
            // (a new map, or the same one again, has begun)
            let begun = phase == "warmup" || (phase == "live" && m["map"]["round"].as_i64().unwrap_or(0) <= 1);
            if begun && !s(&self.config.key("map_counted")).is_empty() {
                let _ = self.config.update(&json!({"map_counted": ""}));
            }
            return;
        }
        let sides = self.sides(&m);
        let score = |w: &str| m["teams"][s(&sides[w]).as_str()]["score"].as_i64().unwrap_or(0);
        let (l, r) = (score("left"), score("right"));
        // (the higher score first: the same end whichever team is on the left)
        let key = format!("{}:{}-{}", s(&m["map"]["name"]), l.max(r), l.min(r));
        if l == r || s(&self.config.key("map_counted")) == key {
            return;
        }
        let winner = if l > r { "left" } else { "right" };
        let cfg = self.cfg();
        self.note_game_end(&cfg, &s(&m["map"]["name"]), l, r, winner);
        let mut maps = get(&cfg, "maps_played").as_array().cloned().unwrap_or_default();
        maps.push(json!({"map": s(&m["map"]["name"]), "left": l, "right": r, "winner": winner,
                         "left_name": s(get(get(&cfg, "left"), "name")), "right_name": s(get(get(&cfg, "right"), "name")),
                         "players": self.postgame_players(&m, &sides)}));
        let mut ch = json!({"maps_played": maps, "map_counted": key});
        let ser = get(&cfg, "series");
        if truthy(get(ser, "auto")) {
            let now = int(get(ser, winner), 0) + 1;
            ch["series"] = json!({winner: now});
            self.log.info(format!("Map over: {} {}-{}; series {} now {}", s(&m["map"]["name"]), l, r, winner, now));
        } else {
            self.log.info(format!("Map over: {} {}-{}", s(&m["map"]["name"]), l, r));
        }
        if let Err(e) = self.config.update(&ch) {
            self.log.warn(format!("Couldn't save the map result: {e}"));
        }
        self.engine.send_now();
    }

    /// The Swap sides button: which CS2 team is Global's left one, turned
    /// round. On the end screen, the map just counted was the other team's.
    pub fn swap_by_hand(&self) -> std::io::Result<()> {
        let m = self.live();
        let cfg = self.cfg();
        let mut ch = json!({"sides": {"swap": !truthy(get(get(&cfg, "sides"), "swap"))}});
        let mut maps = get(&cfg, "maps_played").as_array().cloned().unwrap_or_default();
        let mut turned = None;
        let over = s(&m["status"]) == "live" && s(&m["map"]["phase"]) == "gameover" && !s(get(&cfg, "map_counted")).is_empty();
        if let Some(last) = maps.last_mut().filter(|l| over && l["map"] == m["map"]["name"]) {
            let was = s(&last["winner"]);
            // (the scores and players change teams; the teams' names stay)
            turn_round(last, &[("left", "right")]);
            let now = s(&last["winner"]);
            let ser = get(&cfg, "series");
            if truthy(get(ser, "auto")) && SIDES.contains(&was.as_str()) {
                ch["series"] = json!({was.as_str(): (int(get(ser, &was), 0) - 1).max(0), now.as_str(): int(get(ser, &now), 0) + 1});
            }
            turned = Some((last["left"].as_i64().unwrap_or(0), last["right"].as_i64().unwrap_or(0), now));
            ch["maps_played"] = Value::Array(maps);
        }
        self.config.update(&ch)?;
        if let Some((l, r, winner)) = turned {
            // (the GFX Engine's saved game is put right too)
            self.note_game_end(&self.cfg(), &s(&m["map"]["name"]), l, r, &winner);
        }
        self.log.info("Sides swapped by hand");
        Ok(())
    }

    /// The players' post-game lines: `{left: [...], right: [...]}`, best first.
    pub fn postgame_players(&self, m: &Value, sides: &Value) -> Value {
        let mut out = Map::new();
        for w in SIDES {
            let side = s(&sides[w]);
            let mut ps: Vec<Value> = m["players"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|p| s(&p["side"]) == side)
                .map(|p| json!({"steamid": p["steamid"], "name": p["name"], "kills": p["kills"], "assists": p["assists"], "deaths": p["deaths"],
                                "adr": p["adr"], "hs_pct": p["hs_pct"], "mvps": p["mvps"], "multi": p["multi"], "score": p["score"]}))
                .collect();
            ps.sort_by(|a, b| b["kills"].as_i64().cmp(&a["kills"].as_i64()).then(b["adr"].as_f64().partial_cmp(&a["adr"].as_f64()).unwrap_or(std::cmp::Ordering::Equal)));
            out.insert(w.into(), Value::Array(ps));
        }
        Value::Object(out)
    }

    // --- player cams ------------------------------------------------------------------------

    /// The players as the cams see them: `[{team: left|right, slot: 1-5, name, also: [FACEIT nickname]}]`.
    pub fn cam_players(&self) -> Vec<Value> {
        let m = self.live();
        let sides = self.sides(&m);
        let known = self.players.lock().clone();
        let mut out = Vec::new();
        for w in SIDES {
            let side = s(&sides[w]);
            let mine: Vec<Value> = m["players"].as_array().cloned().unwrap_or_default().into_iter().filter(|p| s(&p["side"]) == side).collect();
            for (i, p) in mine.iter().enumerate() {
                let also: Vec<Value> = [&known[s(&p["steamid"]).as_str()]["faceit"]].into_iter().filter(|v| truthy(v)).cloned().collect();
                out.push(json!({"team": w, "slot": i + 1, "name": p["name"], "steamid": p["steamid"], "also": also}));
            }
        }
        out
    }

    /// The cams on the overlay: `[{id, riot_id (their name), player: {team, slot, name}}]`.
    pub fn cam_publishers(&self) -> Vec<Value> {
        self.cams.publishers(&self.cam_players(), get(get(&self.cfg(), "cams"), "assign"))
    }

    fn cam_post(&self, path: &str, body: &Value, client: &str) -> Result<Value, String> {
        let s_or = |v: &Value| if truthy(v) { s(v) } else { String::new() };
        match path {
            "/api/cam/poll" => {
                let wait = scc_shared::cams::wait_secs(body.get("wait"), 20.0)?;
                let mut r = self.cams.poll(&s_or(get(body, "id")), body.get("riot_id"), body.get("label"), wait)?;
                if truthy(&r["riot_id"]) {
                    let id = get(body, "id");
                    r["player"] = self.cam_publishers().into_iter().find(|p| p["id"] == *id).map(|p| p["player"].clone()).unwrap_or(Value::Null);
                    if truthy(&r["player"]) {
                        let team = s(&r["player"]["team"]);
                        r["player"]["team_name"] = get(get(&self.cfg(), &team), "name").clone();
                    }
                }
                self.changes.bump();
                Ok(r)
            }
            "/api/cam/send" => self.cams.send(&s_or(get(body, "to")), &s_or(get(body, "from")), get(body, "data"), Some(client)).map(|_| json!({"ok": true})),
            _ => {
                let cfg = self.cfg();
                let cams: Vec<Value> = self
                    .cams
                    .all_cams(&self.cam_players(), get(get(&cfg, "cams"), "assign"))
                    .into_iter()
                    .map(|p| {
                        let who = if truthy(&p["player"]) { p["player"].clone() } else { json!({}) };
                        let team = get(get(&cfg, &s(&who["team"])), "short").clone();
                        let name = [&who["name"], &p["riot_id"]].into_iter().find(|v| truthy(v)).cloned().unwrap_or(json!("No name yet"));
                        json!({"id": p["id"], "label": p["label"], "riot_id": p["riot_id"], "team": team, "name": name})
                    })
                    .collect();
                Ok(json!({"game": "cs2", "cams": cams}))
            }
        }
    }

    // --- observer suggestions ---------------------------------------------------------------

    pub fn suggestions(&self) -> Vec<Value> {
        let m = self.live();
        self.director.lock().suggest(&m, monotonic())
    }

    /// Puts CS2's camera on a player (by Steam ID, name or observer slot).
    pub fn watch(&self, who: &Value) -> Result<String, String> {
        let m = self.live();
        let players = m["players"].as_array().cloned().unwrap_or_default();
        let w = s(who);
        let p = players
            .iter()
            .find(|p| s(&p["steamid"]) == w || (!w.is_empty() && s(&p["name"]) == w) || (who.is_number() && p["slot"] == *who))
            .ok_or("That player isn't in the game")?;
        let cmd = crate::director::watch_command(&s(&p["name"])).ok_or("That player has no name")?;
        self.console.send(self.netcon_port(&self.cfg()), &cmd)?;
        Ok(format!("Watching {}", s(&p["name"])))
    }

    /// The auto observer: after an update, moves the camera when someone is clearly worth more.
    fn direct(&self, t: f64) {
        let m = self.live();
        self.director.lock().update(&m, t);
        let cfg = self.cfg();
        let d = get(&cfg, "director");
        if !truthy(get(d, "auto")) || !self.console.connected() {
            return;
        }
        let hold = get(d, "hold").as_f64().unwrap_or(6.0).max(2.0);
        if t - *self.last_auto.lock() < hold {
            return;
        }
        let list = self.director.lock().suggest(&m, t);
        let Some(best) = list.first() else { return };
        if best["watched"] == true {
            return;
        }
        let cur = list.iter().find(|x| x["watched"] == true).and_then(|x| x["score"].as_f64()).unwrap_or(0.0);
        if best["score"].as_f64().unwrap_or(0.0) - cur < 20.0 {
            return;
        }
        *self.last_auto.lock() = t;
        match self.watch(&best["steamid"]) {
            Ok(_) => self.log.info(format!("Auto observer: {} ({})", s(&best["name"]), best["why"].as_array().map(|w| w.iter().map(s).collect::<Vec<_>>().join(", ")).unwrap_or_default())),
            Err(e) => self.log.warn(format!("Auto observer: {e}")),
        }
    }

    // --- health -------------------------------------------------------------------------------

    /// What's working: `[{key, label, ok, detail}]` (ok: true / false / null = not needed).
    pub fn health(&self) -> Value {
        let cfg = self.cfg();
        let t = monotonic();
        let (status, age, rate) = {
            let tr = self.tracker.lock();
            (tr.status(t), tr.age(t), tr.rate(t))
        };
        let hlae_on = truthy(get(get(&cfg, "hlae"), "on"));
        let eng = self.engine.status();
        let m = self.live();
        let radar = if s(&m["map"]["name"]).is_empty() { Value::Null } else { self.radar_info("") };
        let list = vec![
            json!({"key": "data", "label": "Game data", "ok": status == "live",
                   "detail": match status { "live" => format!("{rate}/s"), "player" => "Only one player's data (not spectating)".into(),
                                            "lost" => format!("Nothing for {} s", age.unwrap_or(0.0) as i64), _ => "Waiting for CS2".into() }}),
            json!({"key": "console", "label": "CS2 console link", "ok": self.console.connected(),
                   "detail": if self.console.connected() { "Connected".to_string() } else { "Not connected (Launch CS2 from the HUD for Join, auto observer and the HUD-hiding settings)".into() }}),
            json!({"key": "hlae", "label": "HLAE", "ok": if hlae_on { json!(self.hlae_connected()) } else { Value::Null },
                   "detail": if !hlae_on { "Off (kill feed from game data)".to_string() } else if self.hlae_connected() { "Connected".into() } else { "Not connected".into() }}),
            json!({"key": "engine", "label": "GFX Engine", "ok": if truthy(&eng["url"]) { json!(eng["ok"] == true) } else { Value::Null },
                   "detail": if truthy(&eng["url"]) { format!("{} {}", s(&eng["name"]), if eng["ok"] == true { "connected" } else { "not answering" }) } else { "Not paired".into() }}),
            json!({"key": "radar", "label": "Radar", "ok": if radar.is_null() { Value::Null } else { json!(radar["scale"].is_number()) },
                   "detail": if radar.is_null() { "No map yet".to_string() } else { format!("{}: {}", s(&radar["map"]), s(&radar["source"])) }}),
            json!({"key": "overlay", "label": "HUD on game", "ok": if truthy(get(get(&cfg, "overlay_window"), "open")) { json!(self.overlay_window_open()) } else { Value::Null },
                   "detail": if self.overlay_window_open() { "Shown".to_string() } else { "Not shown on this PC".into() }}),
        ];
        let ok = list.iter().all(|c| c["ok"] != false);
        json!({"ok": ok, "checks": list})
    }

    /// Bitfocus Companion / Stream Deck: the variables.
    pub fn companion(&self) -> Value {
        let m = self.live();
        let sides = self.sides(&m);
        let cfg = self.cfg();
        let sug = self.suggestions();
        let observed = m["players"].as_array().and_then(|ps| ps.iter().find(|p| p["steamid"] == m["observed"])).map(|p| s(&p["name"])).unwrap_or_default();
        json!({"variables": {
            "map": s(&m["map"]["name"]), "round": m["round"]["number"], "phase": s(&m["round"]["phase_name"]),
            "left_score": m["teams"][s(&sides["left"]).as_str()]["score"], "right_score": m["teams"][s(&sides["right"]).as_str()]["score"],
            "left_side": sides["left"], "right_side": sides["right"], "watched": observed,
            "best": sug.first().map(|x| s(&x["name"])).unwrap_or_default(),
            "auto_observer": truthy(get(get(&cfg, "director"), "auto")),
        }, "actions": ["swap_sides", "watch_best", "watch (name or slot)", "auto_observer (on)", "show (part, on)", "cs2_hud (on)", "scoreboard (on)"]})
    }

    /// The veto in the GFX Engine's map bans shape.
    pub fn veto_snapshot(&self, cfg: &Value) -> Value {
        let v = get(cfg, "veto");
        let a = if s(get(v, "team_a")) == "right" { "right" } else { "left" };
        let b = if a == "left" { "right" } else { "left" };
        let side = |t: &str| match t { "a" => a, "b" => b, _ => "" };
        let mut out = Map::new();
        out.insert("team_a".into(), json!(a));
        for form in ["bo1", "bo3"] {
            let steps: Vec<Value> = get(v, form)
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .take(7)
                .map(|st| json!({"action": s(get(st, "action")), "team": side(&s(get(st, "team"))), "map": s(get(st, "map")),
                                 "side": s(get(st, "side")), "side_team": side(&s(get(st, "side_team")))}))
                .collect();
            out.insert(form.into(), Value::Array(steps));
        }
        let played = get(cfg, "maps_played").as_array().cloned().unwrap_or_default();
        let series: Vec<Value> = played
            .iter()
            .map(|m| json!({"name": crate::app::nice_map(&s(get(m, "map"))), "winner": get(m, "winner"),
                            "score": {"left": get(m, "left"), "right": get(m, "right")}}))
            .collect();
        out.insert("current".into(), json!((series.len() + 1).min(5)));
        out.insert("series".into(), Value::Array(series));
        Value::Object(out)
    }

    /// A map's art for the map bans graphic (`/map-art/<Name>`): the game's
    /// loading screen picture, else the radar picture.
    pub fn map_art(&self, name: &str) -> Option<PathBuf> {
        let map = crate::radar::safe_map(&format!("de_{}", name.trim().to_lowercase().replace(' ', "")))?;
        let dir = self.radar.dir().to_path_buf();
        let art = dir.join(format!("art_{map}.png"));
        if art.is_file() {
            return Some(art);
        }
        let cfg = self.cfg();
        if let Some(cs2) = self.cs2_dir(&cfg, steam::steam_dir().as_deref()) {
            if let Ok(v) = crate::vpk::Vpk::open(&cs2.join("game").join("csgo").join("pak01_dir.vpk")) {
                for p in [format!("panorama/images/map_icons/screenshots/1080p/{map}.vtex_c"), format!("panorama/images/map_icons/screenshots/720p/{map}.vtex_c")] {
                    if let Ok(png) = v.read(&p).map_err(|e| e.to_string()).and_then(|b| crate::vtex::decode(&b).map_err(|e| e.to_string())).and_then(|i| crate::vtex::to_png(&i).map_err(|e| e.to_string())) {
                        let _ = std::fs::create_dir_all(&dir);
                        if std::fs::write(&art, png).is_ok() {
                            return Some(art);
                        }
                    }
                }
            }
        }
        let info = self.radar_info(&map);
        let img = s(&info["levels"][0]["image"]);
        img.strip_prefix("radar/").map(|r| dir.join(r)).filter(|p| p.is_file())
    }

    /// Notes the screen side that won each round seen ending.
    fn note_rounds(&self) {
        let m = self.live();
        let map = s(&m["map"]["name"]);
        let sides = self.sides(&m);
        let mut log = self.round_log.lock();
        if log.0 != map {
            *log = (map, Default::default());
        }
        let last = m["map"]["round"].as_i64().unwrap_or(0);
        for w in m["round_wins"].as_array().cloned().unwrap_or_default() {
            let r = w["round"].as_i64().unwrap_or(0);
            // Only the round that just ended is sure to be on today's sides.
            if r >= last && r > 0 && !log.1.contains_key(&r) {
                let screen = if s(&sides["left"]) == s(&w["side"]) { "left" } else { "right" };
                log.1.insert(r, screen.into());
            }
        }
    }

    /// Each finished round: `{round, winner: left|right, how, half}`. Rounds
    /// ended before the HUD saw them are put by halves (MR12, overtime MR3).
    pub fn round_history(&self, m: &Value, sides: &Value) -> Value {
        fn half(r: i64) -> i64 {
            if r <= 12 { 0 } else if r <= 24 { 1 } else { 2 + (r - 25) / 3 }
        }
        let now = m["round"]["number"].as_i64().unwrap_or(1);
        let log = self.round_log.lock();
        let list: Vec<Value> = m["round_wins"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|w| {
                let r = w["round"].as_i64().unwrap_or(0);
                let winner = log.1.get(&r).cloned().unwrap_or_else(|| {
                    let same = half(r) % 2 == half(now) % 2;
                    let left_side = s(&sides["left"]);
                    let left_then = if same { left_side } else if left_side == "ct" { "t".into() } else { "ct".into() };
                    if left_then == s(&w["side"]) { "left".into() } else { "right".into() }
                });
                json!({"round": r, "winner": winner, "how": w["how"], "side": w["side"], "half": half(r)})
            })
            .collect();
        Value::Array(list)
    }

    /// Takes the lineups (who is on each Global side) from the game now:
    /// by force, or by itself once a live map has players on both sides and
    /// no lineups are kept yet.
    pub fn capture_lineups(&self, force: bool) -> bool {
        let cfg = self.cfg();
        let sc = get(&cfg, "sides");
        let have = |k: &str| get(sc, k).as_array().map(|a| !a.is_empty()).unwrap_or(false);
        if !force && (have("left") || have("right")) {
            return false;
        }
        let m = self.live();
        if !force && (s(&m["status"]) != "live" || s(&m["map"]["phase"]) != "live") {
            return false;
        }
        let players = m["players"].as_array().cloned().unwrap_or_default();
        let on = |side: &str| -> Vec<Value> { players.iter().filter(|p| s(&p["side"]) == side).map(|p| p["steamid"].clone()).collect() };
        let (ct, t) = (on("ct"), on("t"));
        if ct.is_empty() || t.is_empty() {
            return false;
        }
        let sides = self.sides(&m);
        let (l, r) = if s(&sides["left"]) == "ct" { (ct, t) } else { (t, ct) };
        let _ = self.config.update(&json!({"sides": {"left": l, "right": r, "swap": false}}));
        self.log.info(format!("Lineups taken: {} on the left, {} on the right (they're followed through halftime)",
                              s(get(get(&cfg, "left"), "name")).if_empty("the CT team"), s(get(get(&cfg, "right"), "name")).if_empty("the T team")));
        true
    }

    /// The overlay's state: the game state with each Global team's side,
    /// the teams as Global has them, and the parts shown.
    pub fn overlay_state(&self) -> Value {
        let mut m = self.live();
        let cfg = self.cfg();
        m["sides"] = self.sides(&m);
        m["history"] = self.round_history(&m, &m["sides"]);
        m["series"] = get(&cfg, "series").clone();
        m["maps_played"] = json!(get(&cfg, "maps_played").as_array().map(|a| a.iter().map(|x| { let mut x = x.clone(); if let Some(o) = x.as_object_mut() { o.remove("players"); } x }).collect::<Vec<_>>()).unwrap_or_default());
        m["postgame"] = self.postgame_players(&m, &m["sides"]);
        m["cams"] = Value::Array(self.cam_publishers());
        m["global"] = json!({"left": get(&cfg, "left"), "right": get(&cfg, "right")});
        m["show"] = get(&cfg, "show").clone();
        m
    }

    // --- the HUD over the game on this PC ----------------------------------------------

    // --- HLAE mode ------------------------------------------------------------------------

    pub fn hlae_dir(&self, cfg: &Value) -> Option<PathBuf> {
        let typed = s(get(get(cfg, "hlae"), "path"));
        let dirs = if typed.is_empty() { vec![crate::config::bundled_hlae()] } else { vec![PathBuf::from(typed)] };
        dirs.into_iter().find(|d| crate::hlae::exe_in(d).is_some())
    }

    pub fn hlae_connected(&self) -> bool {
        self.hlae.lock().as_ref().map(|b| b.stats.connected.load(Ordering::Relaxed)).unwrap_or(false)
    }

    /// Starts the bridge's WebSocket server (once).
    pub fn start_hlae_bridge(self: &Arc<Self>) {
        let mut slot = self.hlae.lock();
        if slot.is_some() {
            return;
        }
        *self.hlae_token.lock() = s(get(&self.cfg(), "gsi_token"));
        let w = Arc::downgrade(self);
        let cb: Arc<dyn Fn(Value) + Send + Sync> = Arc::new(move |m: Value| {
            if let Some(a) = w.upgrade() {
                a.on_hlae(m);
            }
        });
        match crate::hlae::Bridge::start(crate::hlae::PORT, self.hlae_token.clone(), cb) {
            Ok(b) => *slot = Some(b),
            Err(e) => self.log.warn(format!("HLAE bridge couldn't start on port {}: {}", crate::hlae::PORT, e)),
        }
    }

    fn on_hlae(&self, m: Value) {
        let t = monotonic();
        match m["type"].as_str().unwrap_or("") {
            "hello" => {
                self.tracker.lock().hlae_kills = true;
                self.log.info("HLAE: CS2's bridge connected (exact kill feed + smooth radar)");
            }
            "pos" => {
                if let Some(ps) = m["players"].as_array() {
                    self.tracker.lock().set_positions(ps, t);
                    self.changes.bump();
                }
            }
            "event" => {
                if m["name"] == "player_hurt" {
                    let a = s(&m["ids"]["attacker"]["steamid"]);
                    self.director.lock().hurt_event(&a, t);
                    return;
                }
                let kill = {
                    let tr = self.tracker.lock();
                    crate::hlae::kill_from_event(&m, &|id| tr.side_of(id))
                };
                if let Some(k) = kill {
                    let mut tr = self.tracker.lock();
                    tr.hlae_kills = true;
                    tr.add_kill(k, t);
                    drop(tr);
                    self.changes.bump();
                }
            }
            _ => {}
        }
    }

    pub fn hlae_state(&self, cfg: &Value) -> Value {
        let dir = self.hlae_dir(cfg);
        let b = self.hlae.lock();
        let (conn, msgs, last) = b
            .as_ref()
            .map(|b| (b.stats.connected.load(Ordering::Relaxed), b.stats.messages.load(Ordering::Relaxed), *b.stats.last.lock()))
            .unwrap_or((false, 0, 0.0));
        json!({"on": truthy(get(get(cfg, "hlae"), "on")), "path": s(get(get(cfg, "hlae"), "path")),
               "found": dir.as_ref().map(|d| d.display().to_string()), "bundled": s(get(get(cfg, "hlae"), "path")).is_empty(),
               "connected": conn, "messages": msgs, "age": if last > 0.0 { json!(((monotonic() - last) * 10.0).round() / 10.0) } else { Value::Null }})
    }

    // --- the radar's map data ------------------------------------------------------------

    /// The radar description of `map` (the current map when empty).
    pub fn radar_info(&self, map: &str) -> Value {
        let map = if map.is_empty() { s(get(get(&self.live(), "map"), "name")) } else { map.to_string() };
        let Some(map) = crate::radar::safe_map(&map) else {
            return json!({"map": "", "levels": [], "source": "none"});
        };
        if let Some(v) = self.radar_cache.lock().get(&map) {
            return v.clone();
        }
        let cfg = self.cfg();
        let cs2 = self.cs2_dir(&cfg, steam::steam_dir().as_deref());
        let v = self.radar.info(&map, cs2.as_deref());
        match s(&v["source"]).as_str() {
            "game" => self.log.info(format!("Radar: {map} read from the game files")),
            "built-in" => self.log.warn(format!("Radar: {map} uses built-in numbers ({})", s(&v["problem"]))),
            _ => self.log.warn(format!("Radar: no map data for {map} ({})", s(&v["problem"]))),
        }
        if !s(&v["problem"]).is_empty() && s(&v["source"]) == "game" {
            self.log.warn(format!("Radar: {map}: {}", s(&v["problem"])));
        }
        self.radar_cache.lock().insert(map, v.clone());
        v
    }

    /// Reads the map again from the game files (and forgets custom numbers).
    pub fn radar_refresh(&self, map: &str) -> Value {
        if let Some(m) = crate::radar::safe_map(map) {
            let _ = std::fs::remove_file(self.radar.dir().join(format!("{m}.json")));
            self.radar_cache.lock().remove(&m);
        }
        self.changes.bump();
        self.radar_info(map)
    }

    /// A picture of the user's own for a map level (PNG/JPEG/WebP, as a data URL or base64).
    pub fn radar_picture(&self, map: &str, level: &str, data: &str) -> Result<Value, String> {
        use base64::Engine;
        let m = crate::radar::safe_map(map).ok_or("Pick a map")?;
        let level = crate::radar::safe_map(if level.is_empty() { "default" } else { level }).ok_or("Bad level")?;
        let name = if level == "default" { format!("{m}.png") } else { format!("{m}_{level}.png") };
        let path = self.radar.dir().join("custom").join(&name);
        if data.is_empty() {
            let _ = std::fs::remove_file(&path);
        } else {
            let b64 = data.split_once(',').map(|x| x.1).unwrap_or(data);
            let bytes = base64::engine::general_purpose::STANDARD.decode(b64.trim()).map_err(|_| "The picture can't be read")?;
            let img = image::load_from_memory(&bytes).map_err(|e| format!("The picture can't be read: {e}"))?;
            std::fs::create_dir_all(path.parent().unwrap_or(&path)).map_err(|e| e.to_string())?;
            img.save_with_format(&path, image::ImageFormat::Png).map_err(|e| e.to_string())?;
        }
        self.radar_cache.lock().remove(&m);
        self.changes.bump();
        Ok(self.radar_info(&m))
    }

    pub fn monitors(&self) -> Vec<scc_core::window::Rect> {
        scc_core::window::host().map(|h| h.monitors()).unwrap_or_default()
    }

    /// Opens (or moves) the see-through, click-through HUD window over the game.
    pub fn open_overlay_window(&self) -> Result<(), String> {
        let host = scc_core::window::host().ok_or("The HUD over the game needs the SCC Broadcast Engine window (it isn't running with one)")?;
        let cfg = self.cfg();
        let mons = host.monitors();
        let i = int(get(get(&cfg, "overlay_window"), "screen"), 0).max(0) ;
        let rect = mons.get(i as usize).or(mons.first()).copied();
        host.open(scc_core::window::WindowSpec {
            id: OVERLAY_ID.into(),
            title: "SCC CS2 HUD - on top of the game".into(),
            url: format!("http://127.0.0.1:{}/overlay?window=1", self.port(&cfg)),
            rect,
            screen: Some(i),
            size: (1920, 1080),
            overlay: true,
            click_through: true,
            resizable: false,
            on_top: true,
            background: None,
        });
        Ok(())
    }

    pub fn close_overlay_window(&self) {
        if let Some(h) = scc_core::window::host() {
            h.close(OVERLAY_ID);
        }
    }

    pub fn overlay_window_open(&self) -> bool {
        scc_core::window::host().map(|h| h.is_open(OVERLAY_ID)).unwrap_or(false)
    }

    /// The GFX Engine's teams (names, short names, colours, logos) into the
    /// HUD. New teams: the old lineups are forgotten (taken again at go live).
    pub fn engine_apply_global(&self, g: &Value, fetch: &enginelink::Fetch) -> Result<String, String> {
        let mut changes = Map::new();
        let mut done = Vec::new();
        let cfg = self.cfg();
        let logos = self.data_dir.join("logos");
        let mut new_teams = false;
        for side in SIDES {
            let t = obj(get(g, side).clone());
            let name = s(get(&t, "name"));
            if !name.is_empty() {
                done.push(format!("{}: {}", side, name));
            }
            if name.to_lowercase() != s(get(get(&cfg, side), "name")).to_lowercase() {
                new_teams = true;
            }
            let short = s(get(&t, "short")).chars().take(8).collect::<String>();
            let mut logo = String::new();
            if truthy(get(&t, "logo_url")) {
                let label = if short.is_empty() { name.clone() } else { short.clone() };
                match fetch(&s(get(&t, "logo_url"))).and_then(|blob| {
                    enginelink::save_logo_bytes(&logos, &format!("engine-{}-{}", side, if label.is_empty() { side.to_string() } else { label }), &blob)
                        .map_err(|e| enginelink::py_oserror(&e))
                }) {
                    Ok(n) => logo = format!("logos/{}", n),
                    Err(e) => self.log.warn(format!("Couldn't fetch the {} logo from the GFX Engine: {}", side, e)),
                }
            }
            changes.insert(side.into(), json!({"name": name, "short": short, "color": s(get(&t, "color")), "logo": logo}));
            if let Some(sc) = get(&t, "score").as_i64().or_else(|| s(get(&t, "score")).parse().ok()) {
                changes.entry("series").or_insert_with(|| json!({}))[side] = json!(sc);
            }
        }
        if let Some(bo) = get(g, "best_of").as_i64() {
            changes.entry("series").or_insert_with(|| json!({}))["best_of"] = json!(bo);
        }
        if done.is_empty() {
            return Err("The engine's Global configuration has no teams yet".into());
        }
        // The same two teams the other way round: a swap, not new teams.
        let name = |v: &Value, side: &str| s(get(get(v, side), "name")).to_lowercase();
        let (l, r) = (name(&cfg, "left"), name(&cfg, "right"));
        let swapped = new_teams && !l.is_empty() && !r.is_empty() && name(g, "left") == r && name(g, "right") == l;
        if swapped {
            self.global_swapped(&cfg, &mut changes);
        } else if new_teams {
            changes.insert("sides".into(), json!({"left": [], "right": [], "swap": false}));
            changes.insert("maps_played".into(), json!([]));
            changes.insert("map_counted".into(), json!(""));
        }
        let live = self.live();
        let was = s(&self.sides(&live)["left"]);
        self.config.update(&Value::Object(changes)).map_err(|e| e.to_string())?;
        if swapped && s(&live["status"]) == "live" && s(&self.sides(&live)["left"]) == was {
            // (no lineups and no team names to go by: the teams still change screen sides)
            let swap = truthy(get(get(&self.cfg(), "sides"), "swap"));
            self.config.update(&json!({"sides": {"swap": !swap}})).map_err(|e| e.to_string())?;
        }
        self.changes.bump();
        Ok(done.join(", "))
    }

    /// Global's two teams changed sides: everything kept per side goes with them.
    fn global_swapped(&self, cfg: &Value, changes: &mut Map<String, Value>) {
        let sc = get(cfg, "sides");
        changes.insert("sides".into(), json!({"left": get(sc, "right"), "right": get(sc, "left")}));
        let mut maps = get(cfg, "maps_played").as_array().cloned().unwrap_or_default();
        for m in &mut maps {
            turn_round(m, &[("left", "right"), ("left_name", "right_name")]);
        }
        changes.insert("maps_played".into(), Value::Array(maps));
        let team_a = if s(get(get(cfg, "map_bans"), "team_a")) == "right" { "left" } else { "right" };
        changes.insert("map_bans".into(), json!({"team_a": team_a}));
        let ser = get(cfg, "series");
        let new = changes.entry("series").or_insert_with(|| json!({}));
        for (side, other) in [("left", "right"), ("right", "left")] {
            if new.get(side).is_none() {
                new[side] = json!(int(get(ser, other), 0)); // (Global has no score: ours goes with the team)
            }
        }
        for w in self.round_log.lock().1.values_mut() {
            *w = if w == "left" { "right".into() } else { "left".into() };
        }
        self.log.info("The teams changed sides in Global: the lineups, maps and round history go with them");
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
            if let Some(f) = o.get_mut("faceit").and_then(Value::as_object_mut) {
                let has = f.get("api_key").map(|k| !s(k).is_empty()).unwrap_or(false);
                f.remove("api_key");
                f.insert("has_key".into(), json!(has));
            }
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
            "sides": self.sides(&self.live()),
            "overlay_window": {"open": self.overlay_window_open(), "available": scc_core::window::host().is_some(),
                               "screens": self.monitors().iter().map(|r| json!([r.0, r.1, r.2, r.3])).collect::<Vec<_>>()},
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
        self.close_overlay_window();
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
        self.start_hlae_bridge();
        let w = Arc::downgrade(self);
        scc_core::guard::spawn("cs2-console-link", self.log.clone(), move || Cs2App::keep_console(&w));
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
        if truthy(get(get(&cfg, "overlay_window"), "open")) {
            let w = Arc::downgrade(self);
            // (the window loop may still be starting)
            let _ = std::thread::Builder::new().name("cs2-overlay-window".into()).spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                if let Some(a) = w.upgrade() {
                    if let Err(e) = a.open_overlay_window() {
                        a.log.warn(e);
                    }
                }
            });
        }
        self.log.info(format!("CS2 HUD {} running - observer setup http://localhost:{}/observer", self.updater.current, port));
        self.log.info(format!("Game HUD overlay (OBS browser source, 1920x1080): http://localhost:{}/overlay", port));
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
            "/api/overlay" => return Resp::json(&self.overlay_state()),
            "/api/suggest" => return Resp::json(&json!({"list": self.suggestions(), "auto": truthy(get(get(&self.cfg(), "director"), "auto"))})),
            "/api/health" => return Resp::json(&self.health()),
            "/api/companion" => return Resp::json(&self.companion()),
            "/api/radar" => return Resp::json(&self.radar_info(req.q("map").as_deref().unwrap_or(""))),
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
        let rel = rel.trim_start_matches('/');
        if let Some(n) = rel.strip_prefix("map-art/") {
            return match self.map_art(n) {
                Some(p) => Resp::file(&p),
                None => Resp::not_found(),
            };
        }
        let found = if let Some(r) = rel.strip_prefix("logos/") {
            scc_core::paths::safe_join(&self.data_dir.join("logos"), r)
        } else if let Some(r) = rel.strip_prefix("radar/") {
            scc_core::paths::safe_join(self.radar.dir(), r)
        } else {
            scc_core::paths::safe_join(&self.web_dir, rel)
        };
        match found {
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
                    if !tx.event(&app.overlay_state()) {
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
        if ["/api/cam/poll", "/api/cam/send", "/api/cam/list"].contains(&path) {
            // Player cams, from the players' PCs (needs "Let other PCs reach the HUD").
            let r = req.json().and_then(|b| self.cam_post(path, &obj(b), &req.client));
            return match r {
                Ok(v) => Resp::json(&v),
                Err(e) => Resp::error(&e, 400),
            };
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
                "/api/sides" => {
                    match s(get(&body, "do")).as_str() {
                        "swap" => {
                            self.swap_by_hand().map_err(|e| e.to_string())?;
                        }
                        "capture" => {
                            if !self.capture_lineups(true) {
                                return Err("Needs players on both sides first".into());
                            }
                        }
                        "clear" => {
                            self.config.update(&json!({"sides": {"left": [], "right": [], "swap": false}})).map_err(|e| e.to_string())?;
                            self.log.info("Lineups forgotten: taken again when the map goes live");
                        }
                        _ => return Err("do must be swap, capture or clear".into()),
                    }
                    self.changes.bump();
                    self.engine.send_now();
                    Ok(self.state())
                }
                "/api/watch" => {
                    let who = body.get("steamid").or(body.get("name")).or(body.get("slot")).cloned().unwrap_or(Value::Null);
                    Ok(msg(self.watch(&who)?))
                }
                "/api/director" => {
                    let mut c = Map::new();
                    if let Some(v) = body.get("auto") {
                        c.insert("auto".into(), json!(truthy(v)));
                    }
                    if let Some(v) = body.get("hold") {
                        c.insert("hold".into(), json!(int(v, 6).clamp(2, 60)));
                    }
                    self.config.update(&json!({"director": c})).map_err(|e| e.to_string())?;
                    Ok(json!({"list": self.suggestions(), "auto": truthy(get(get(&self.cfg(), "director"), "auto"))}))
                }
                "/api/companion" => {
                    let on = body.get("on").map(truthy);
                    match s(get(&body, "action")).as_str() {
                        "swap_sides" => {
                            self.swap_by_hand().map_err(|e| e.to_string())?;
                            self.changes.bump();
                            self.engine.send_now();
                        }
                        "watch_best" => {
                            let best = self.suggestions().first().map(|x| x["steamid"].clone()).ok_or("Nobody to watch")?;
                            self.watch(&best)?;
                        }
                        "watch" => {
                            let who = body.get("name").or(body.get("slot")).cloned().unwrap_or(Value::Null);
                            self.watch(&who)?;
                        }
                        "auto_observer" => {
                            let now = truthy(get(get(&self.cfg(), "director"), "auto"));
                            self.config.update(&json!({"director": {"auto": on.unwrap_or(!now)}})).map_err(|e| e.to_string())?;
                        }
                        "show" => {
                            let part = s(get(&body, "part"));
                            if !["top", "sides", "spec", "feed", "radar", "econ", "win", "cams"].contains(&part.as_str()) {
                                return Err("part must be top, sides, spec, feed, radar, econ or win".into());
                            }
                            let now = truthy(get(get(&self.cfg(), "show"), &part));
                            self.config.update(&json!({"show": {part: on.unwrap_or(!now)}})).map_err(|e| e.to_string())?;
                            self.changes.bump();
                        }
                        "cs2_hud" => {
                            let cfg = if on.unwrap_or(false) { "scc_observer_off" } else { cfgfiles::OBSERVER_CFG };
                            self.console.send(self.netcon_port(&self.cfg()), &format!("exec {cfg}"))?;
                        }
                        "scoreboard" => {
                            // CS2's own scoreboard on the observer's screen (+showscores / -showscores).
                            let c = if on.unwrap_or(true) { "+showscores" } else { "-showscores" };
                            self.console.send(self.netcon_port(&self.cfg()), c)?;
                        }
                        a => return Err(format!("Unknown action {a:?}")),
                    }
                    Ok(self.companion())
                }
                "/api/veto" => {
                    let mut c = Map::new();
                    if let Some(v) = body.get("team_a") {
                        c.insert("team_a".into(), json!(if s(v) == "right" { "right" } else { "left" }));
                    }
                    if let Some(v) = body.get("form") {
                        c.insert("form".into(), json!(if s(v) == "bo1" { "bo1" } else { "bo3" }));
                    }
                    if let Some(v) = body.get("pool").and_then(Value::as_array) {
                        let pool: Vec<Value> = v.iter().map(|x| json!(s(x).trim().chars().take(30).collect::<String>())).filter(|x| x != "").take(12).collect();
                        c.insert("pool".into(), Value::Array(pool));
                    }
                    for form in ["bo1", "bo3"] {
                        if let Some(v) = body.get(form).and_then(Value::as_array) {
                            let pick = |x: &Value, ok: &[&str]| { let t = s(x); if ok.contains(&t.as_str()) { t } else { String::new() } };
                            let steps: Vec<Value> = v.iter().take(7).map(|st| {
                                let a = pick(get(st, "action"), &["ban", "pick", "decider"]);
                                let action = if a.is_empty() { "ban".to_string() } else { a };
                                json!({
                                "action": action,
                                "team": pick(get(st, "team"), &["a", "b"]),
                                "map": s(get(st, "map")).chars().take(30).collect::<String>(),
                                "side": pick(get(st, "side"), &["attack", "defence"]),
                                "side_team": pick(get(st, "side_team"), &["a", "b"]),
                            })}).collect();
                            c.insert(form.into(), Value::Array(steps));
                        }
                    }
                    if truthy(get(&body, "clear")) {
                        let cfg = self.cfg();
                        for form in ["bo1", "bo3"] {
                            let steps: Vec<Value> = get(get(&cfg, "veto"), form).as_array().cloned().unwrap_or_default().into_iter()
                                .map(|mut st| { st["map"] = json!(""); st["side"] = json!(""); st["side_team"] = json!(""); st }).collect();
                            c.insert(form.into(), Value::Array(steps));
                        }
                    }
                    self.config.update(&json!({"veto": c})).map_err(|e| e.to_string())?;
                    self.engine.send_now();
                    Ok(self.state())
                }
                "/api/faceit" => {
                    if let Some(k) = body.get("api_key") {
                        self.config.update(&json!({"faceit": {"api_key": s(k).trim()}})).map_err(|e| e.to_string())?;
                    }
                    let text = s(get(&body, "match"));
                    if text.trim().is_empty() {
                        return Ok(self.state());
                    }
                    let id = crate::faceit::match_id(&text).ok_or("That isn't a FACEIT match link")?;
                    let cfg = self.cfg();
                    let m = crate::faceit::fetch(&id, &s(get(get(&cfg, "faceit"), "api_key")))?;
                    let info = crate::faceit::teams_of(&m);
                    let teams = &info["teams"];
                    let li = crate::faceit::left_index(teams, &s(get(get(&cfg, "left"), "name")), &s(get(get(&cfg, "right"), "name")));
                    let ids = |i: usize| -> Vec<Value> { teams[i]["players"].as_array().cloned().unwrap_or_default().iter().map(|p| p["steamid"].clone()).collect() };
                    let (l, r) = (ids(li), ids(1 - li));
                    if l.is_empty() || r.is_empty() {
                        return Err("FACEIT gave no Steam IDs for this match's players".into());
                    }
                    // Players: FACEIT nicknames kept with their Steam IDs.
                    {
                        let mut p = self.players.lock();
                        for t in teams.as_array().cloned().unwrap_or_default() {
                            for pl in t["players"].as_array().cloned().unwrap_or_default() {
                                let e = p.as_object_mut().unwrap().entry(s(&pl["steamid"])).or_insert_with(|| json!({}));
                                e["faceit"] = pl["nickname"].clone();
                                e["team"] = t["name"].clone();
                                if s(get(e, "name")).is_empty() {
                                    e["name"] = pl["name"].clone();
                                }
                            }
                        }
                        let _ = scc_core::safefile::write_json(&self.data_dir.join("players.json"), &p, true, Some(2));
                    }
                    self.config.update(&json!({"sides": {"left": l, "right": r, "swap": false}, "faceit": {"match": id, "teams": teams}})).map_err(|e| e.to_string())?;
                    self.log.info(format!("FACEIT match {}: {} on the left, {} on the right (lineups from FACEIT)", id, s(&teams[li]["name"]), s(&teams[1 - li]["name"])));
                    self.changes.bump();
                    self.engine.send_now();
                    let mut st = self.state();
                    st["faceit_match"] = info;
                    Ok(st)
                }
                "/api/series" => {
                    let mut c = Map::new();
                    for k in ["left", "right", "best_of"] {
                        if let Some(v) = body.get(k) {
                            let n = int(v, -1);
                            if !(0..=9).contains(&n) {
                                return Err(format!("{k} must be 0-9"));
                            }
                            c.insert(k.into(), json!(n));
                        }
                    }
                    if let Some(v) = body.get("auto") {
                        c.insert("auto".into(), json!(truthy(v)));
                    }
                    let mut ch = json!({"series": c});
                    if truthy(get(&body, "reset_maps")) {
                        ch["maps_played"] = json!([]);
                    }
                    self.config.update(&ch).map_err(|e| e.to_string())?;
                    self.changes.bump();
                    self.engine.send_now();
                    Ok(self.state())
                }
                "/api/hlae" => {
                    let mut c = Map::new();
                    if let Some(v) = body.get("on") {
                        c.insert("on".into(), json!(truthy(v)));
                    }
                    if let Some(v) = body.get("path") {
                        let p = s(v).trim().to_string();
                        if !p.is_empty() && crate::hlae::exe_in(std::path::Path::new(&p)).is_none() {
                            return Err(format!("No HLAE.exe in {p}"));
                        }
                        c.insert("path".into(), json!(p));
                    }
                    self.config.update(&json!({"hlae": c})).map_err(|e| e.to_string())?;
                    if truthy(get(get(&self.cfg(), "hlae"), "on")) {
                        let _ = self.install_files();
                    }
                    self.changes.bump();
                    Ok(json!({"setup": self.setup(), "hlae": self.hlae_state(&self.cfg())}))
                }
                "/api/radar/refresh" => Ok(self.radar_refresh(&s(get(&body, "map")))),
                "/api/radar/picture" => self.radar_picture(&s(get(&body, "map")), &s(get(&body, "level")), &s(get(&body, "data"))),
                "/api/show" => {
                    let mut c = Map::new();
                    for k in ["top", "sides", "spec", "feed", "radar", "econ", "win", "cams"] {
                        if let Some(v) = body.get(k) {
                            c.insert(k.into(), json!(truthy(v)));
                        }
                    }
                    self.config.update(&json!({"show": c})).map_err(|e| e.to_string())?;
                    self.changes.bump();
                    Ok(self.state())
                }
                "/api/overlay-window" => {
                    if let Some(sc) = body.get("screen") {
                        self.config.update(&json!({"overlay_window": {"screen": int(sc, 0).max(0)}})).map_err(|e| e.to_string())?;
                    }
                    let open = body.get("open").map(truthy).unwrap_or_else(|| self.overlay_window_open());
                    if open {
                        self.open_overlay_window()?;
                    } else {
                        self.close_overlay_window();
                    }
                    self.config.update(&json!({"overlay_window": {"open": open}})).map_err(|e| e.to_string())?;
                    Ok(self.state())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_that_ends_goes_to_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let app = Cs2App::new(config::open(&dir.path().join("config.json")), dir.path().to_path_buf(), config::web_dir());
        let mut g = crate::gsi::tests::sample();
        app.feed(&g, monotonic());
        assert!(app.engine_snapshot().get("game_end").is_none());
        g["map"]["phase"] = json!("gameover");
        g["map"]["team_ct"]["score"] = json!(13);
        app.feed(&g, monotonic());
        let end = app.engine_snapshot()["game_end"].clone();
        assert_eq!(end["map"], "de_mirage");
        let win = s(&end["winner"]);
        assert_eq!(end["score"][win.as_str()], 13);
        assert!(end["fields"].as_object().unwrap().iter().any(|(k, v)| k.ends_with("_steamid") && v == "76561198000000002"));
        app.feed(&g, monotonic());
        assert_eq!(app.engine_snapshot()["game_end"]["key"], end["key"]); // (one game)
        // Swap sides on the end screen: the same game, won by the other team.
        app.swap_by_hand().unwrap();
        let after = app.engine_snapshot()["game_end"].clone();
        assert_eq!((&after["key"], &after["score"]["left"], &after["score"]["right"]), (&end["key"], &end["score"]["right"], &end["score"]["left"]));
        assert_ne!(after["winner"], end["winner"]);
    }
}
