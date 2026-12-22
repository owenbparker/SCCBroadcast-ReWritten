//! Port of apps/owhud/owhud/app.py (`HudApp` and the helpers beside it): the
//! teams, the series and the map bans (all set in the control panel), the
//! post-game stats (typed in, read off a screenshot, off the game's
//! scoreboard on screen, or out of the Workshop log), and the link to the
//! GFX Engine. The web server (`make_handler`, `Server`, `start`) is in
//! [`crate::server`].

use crate::config::{self, player, Dirs, STAT_KEYS, STYLES};
use crate::overlay_window::OverlayWindow;
use crate::scoreboard::{self, ReadError};
use crate::{heroes, maps, workshop};
use parking_lot::Mutex;
use regex::Regex;
use scc_core::http::Server;
use scc_core::log::Log;
use scc_core::pyjson::{py_str, truthy};
use scc_core::signal::Signal;
use scc_core::store::JsonStore;
use scc_core::util::get;
use scc_hudbuilder::app::HudBuilderApp;
use scc_shared::boardwatch::BoardWatch;
use scc_shared::enginelink::{self, EngineLink, Options};
use scc_shared::remoteaccess::{self, WatchStop};
use scc_shared::updater::Updater;
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

pub const SOURCE: &str = "Overwatch HUD";
pub const SIDES: [&str; 2] = ["left", "right"];

/// A screenshot reader (`scoreboard.read_bytes`, or the tests' stand-in).
pub type ScreenshotReader = Arc<dyn Fn(&[u8]) -> Result<Value, ReadError> + Send + Sync>;

pub struct HudApp {
    pub config: Arc<JsonStore>,
    pub dirs: Dirs,
    pub log: Arc<Log>,
    /// the desktop app's "Show HUD on game" window (Observer Client)
    pub overlay_window: Mutex<Option<Arc<OverlayWindow>>>,
    /// reads the scoreboard off the game's picture
    pub board: Mutex<Option<Arc<BoardWatch<scc_capture::RgbImage>>>>,
    /// "gfx", "observer" or None (the start screen)
    pub role: Mutex<Option<String>>,
    pub updater: Updater,
    pub server: Mutex<Option<(Server, String)>>,
    /// Custom design: HUD Builder, built in
    pub builder: Mutex<Option<Arc<HudBuilderApp>>>,
    /// `self.version` + `self._cond`.
    pub changes: Signal,
    pub heroes: Arc<heroes::Pictures>,
    pub engine: Arc<EngineLink>,
    /// The last game that ended, for the GFX Engine to save ("game_end",
    /// see scc-gfxengine's gamelog.rs).
    game_end: Mutex<Option<Value>>,
    pub stopped: AtomicBool,
    pub browser_watch: Mutex<Option<WatchStop>>,
    /// `scoreboard.read_bytes` (tests put a stand-in here).
    pub screenshot_reader: Mutex<ScreenshotReader>,
}

/// `str(x or "")`.
pub fn text(v: &Value) -> String {
    if truthy(v) {
        py_str(v)
    } else {
        String::new()
    }
}

fn first_n(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn hex6(s: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"\A#[0-9a-fA-F]{6}\z").unwrap()).is_match(s)
}

fn io(e: std::io::Error) -> String {
    scc_shared::enginelink::py_oserror(&e)
}

/// `os.path.basename`.
pub fn basename(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `max(0, int(float(v or 0)))`, 0 when it isn't a number.
fn stat_num(v: &Value) -> i64 {
    if !truthy(v) {
        return 0;
    }
    match crate::py::to_float(v) {
        Ok(f) if f.is_finite() => (f.trunc() as i64).max(0),
        _ => 0,
    }
}

/// `lan_ip()`: None when there's no network.
pub fn lan_ip() -> Option<String> {
    let ip = scc_core::util::lan_ip();
    if ip == "127.0.0.1" {
        None
    } else {
        Some(ip)
    }
}

/// The host name of a URL (`urlsplit(url).hostname`), lower case.
pub fn hostname(url: &str) -> String {
    let rest = url.split_once("//").map(|x| x.1).unwrap_or("");
    let netloc = rest.split(['/', '?', '#']).next().unwrap_or("");
    let hp = netloc.rsplit_once('@').map(|x| x.1).unwrap_or(netloc);
    let host = if let Some(r) = hp.strip_prefix('[') { r.split(']').next().unwrap_or("") } else { hp.split(':').next().unwrap_or("") };
    host.to_lowercase()
}

impl HudApp {
    /// `HudApp(config)`.
    pub fn new(config: JsonStore, dirs: Dirs) -> Arc<HudApp> {
        let config = Arc::new(config);
        let log = scc_core::log::get(config::FOLDER);
        Arc::new_cyclic(|me: &Weak<HudApp>| {
            let (w_snap, w_apply, w_swap) = (me.clone(), me.clone(), me.clone());
            let (c_load, c_save) = (config.clone(), config.clone());
            let opts = Options {
                source: SOURCE.into(),
                game: "overwatch".into(),
                snapshot: Box::new(move || match w_snap.upgrade() {
                    Some(a) => a.try_engine_snapshot(),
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
            HudApp {
                updater: Updater::new(dirs.data.clone(), Some(log.clone())),
                overlay_window: Mutex::new(None),
                board: Mutex::new(None),
                role: Mutex::new(None),
                server: Mutex::new(None),
                builder: Mutex::new(None),
                game_end: Mutex::new(None),
                changes: Signal::new(),
                heroes: heroes::Pictures::new(dirs.heroes(), log.clone()),
                engine: EngineLink::start(opts),
                stopped: AtomicBool::new(false),
                browser_watch: Mutex::new(None),
                screenshot_reader: Mutex::new(Arc::new(scoreboard::read_bytes)),
                config,
                dirs,
                log,
            }
        })
    }

    pub fn cfg(&self) -> Value {
        self.config.get()
    }

    pub fn port(&self) -> u16 {
        match &*self.server.lock() {
            Some((s, _)) => s.port,
            None => scc_core::util::int(&self.config.key("http_port"), 8785) as u16,
        }
    }

    pub fn role(&self) -> Option<String> {
        self.role.lock().clone()
    }

    fn update(&self, change: Value) -> Result<Value, String> {
        self.config.update(&change).map_err(io)
    }

    // --- the series -----------------------------------------------------------

    /// `map_result(side, delta)`: the left or right team won the map being
    /// played (delta 1), or a draw (side "draw"); delta -1 takes back that
    /// team's last map.
    pub fn map_result(&self, side: &str, delta: i64) -> Result<(), String> {
        let cfg = self.cfg();
        ok_series(&cfg)?;
        let before = maps::series(&cfg);
        let results = maps::set_result(&cfg, side, delta);
        self.update(json!({"map_bans": {"results": results}}))?;
        let after = maps::series(&self.cfg());
        if delta > 0 && truthy(&before["current"]) {
            self.map_ended(&before, side);
        }
        if delta > 0 && truthy(&before["current"]) {
            let what = if side == "draw" { "drawn".to_string() } else { format!("won by {}", py_str(&cfg[side]["name"])) };
            let m = before["maps"].as_array().and_then(|a| a.iter().find(|x| x["no"] == before["current"]).cloned());
            let name = m.as_ref().map(|m| text(&m["map"])).unwrap_or_default();
            let named = if name.is_empty() { String::new() } else { format!(" ({})", name) };
            self.log.info(format!(
                "Map {}{} {}: {}-{}",
                py_str(&before["current"]),
                named,
                what,
                after["score"]["left"],
                after["score"]["right"]
            ));
            if let Some(w) = after["winner"].as_str() {
                self.log.info(format!("{} wins the series", py_str(&cfg[w]["name"])));
            }
        }
        self.changed();
        Ok(())
    }

    /// A map ended (`winner`: "" when only the Workshop log says so yet), for
    /// the GFX Engine to save. The log's end and the result clicked in after
    /// it are the same map's.
    fn map_ended(&self, series: &Value, winner: &str) {
        let now = scc_core::util::now();
        let map = series["maps"].as_array().and_then(|a| a.iter().find(|m| m["no"] == series["current"]).cloned()).unwrap_or(json!({}));
        let mut end = self.game_end.lock();
        if let Some(e) = end.as_mut() {
            if e["winner"] == "" && now - e["at"].as_f64().unwrap_or(0.0) < 1200.0 {
                e["winner"] = json!(winner);
                return;
            }
        }
        *end = Some(json!({"key": format!("{:.0}", now), "at": now, "map": text(get(&map, "map")), "mode": text(get(&map, "mode")), "winner": winner}));
    }

    // --- post-game stats --------------------------------------------------------

    /// `stats(cfg)`: each team's 5 players, cleaned up.
    pub fn stats(&self, cfg: Option<&Value>) -> Value {
        let owned;
        let cfg = match cfg {
            Some(c) => c,
            None => {
                owned = self.cfg();
                &owned
            }
        };
        stats_of(cfg)
    }

    pub fn set_stats(&self, side: Option<&str>, players: &Value) -> Result<(), String> {
        let side = match side {
            Some(s) if SIDES.contains(&s) && players.is_array() => s,
            _ => return Err("send a side and its players".into()),
        };
        let mut st = Map::new();
        st.insert(side.into(), players.clone());
        let clean = stats_of(&json!({"stats": st}))[side].clone();
        self.update(json!({"stats": {side: clean}}))?;
        self.changed();
        Ok(())
    }

    /// `clear_stats(names_too)`: new map: the numbers (and heroes) back to
    /// nothing; the players stay unless names_too.
    pub fn clear_stats(&self, names_too: bool) -> Result<(), String> {
        let cur = self.stats(None);
        let mut new = Map::new();
        for side in SIDES {
            let rows: Vec<Value> = cur[side]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| {
                    let mut q = player();
                    q["name"] = if names_too { json!("") } else { p["name"].clone() };
                    q
                })
                .collect();
            new.insert(side.into(), Value::Array(rows));
        }
        self.update(json!({"stats": new}))?;
        self.log.info("Stats cleared");
        self.changed();
        Ok(())
    }

    fn merged_into_stats(&self, teams: &[Value]) -> Result<Value, String> {
        let (stats, info) = scoreboard::merge(&self.stats(None), teams);
        self.update(json!({"stats": stats}))?;
        Ok(info)
    }

    fn missing_note(info: &Value) -> String {
        let n = info["missing"].as_array().map(|a| a.len()).unwrap_or(0);
        if n > 0 {
            format!(" ({} numbers couldn't be read)", n)
        } else {
            String::new()
        }
    }

    /// `read_screenshot(data_url)`: a scoreboard screenshot (a data: URL)
    /// read into the stats. Returns `{"players", "missing", "swapped"}`.
    pub fn read_screenshot(&self, data_url: &Value) -> Result<Value, String> {
        static R: OnceLock<Regex> = OnceLock::new();
        let re = R.get_or_init(|| Regex::new(r"(?s)\Adata:image/[\w+.-]+;base64,(.+)\z").unwrap());
        let s = match data_url {
            v if !truthy(v) => String::new(),
            Value::String(s) => s.clone(),
            other => return Err(format!("expected string or bytes-like object, got '{}'", crate::py::type_name(other))),
        };
        let Some(m) = re.captures(&s) else { return Err("drop a screenshot (PNG or JPG)".into()) };
        let data = crate::py::b64decode(&json!(m[1].to_string()))?;
        let reader = self.screenshot_reader.lock().clone();
        let found = match reader(&data) {
            Ok(f) => f,
            Err(ReadError::NoOcr) => return Err("reading a screenshot needs Windows' text recognition (type the stats in instead)".into()),
            Err(ReadError::Runtime(e)) => return Err(e),
        };
        let teams: Vec<Value> = found["teams"].as_array().cloned().unwrap_or_default();
        if !teams.iter().any(truthy) {
            return Err("no scoreboard found in that picture (the players' rows: name, E A D DMG H)".into());
        }
        let info = self.merged_into_stats(&teams)?;
        self.log.info(format!("Read {} players' stats from a screenshot{}", info["players"], Self::missing_note(&info)));
        self.changed();
        Ok(info)
    }

    /// `take_board(teams)`: a scoreboard read off the game's picture (twice
    /// the same) into the stats.
    pub fn take_board(&self, teams: &Value) -> Result<String, String> {
        let teams: Vec<Value> = teams.as_array().cloned().unwrap_or_default();
        let info = self.merged_into_stats(&teams)?;
        self.changed();
        Ok(format!("Read {} players' stats off the scoreboard on screen{}", info["players"], Self::missing_note(&info)))
    }

    /// Reading the scoreboard off the screen: on, Windows, the GFX Controller.
    pub fn board_enabled(&self) -> bool {
        cfg!(windows) && self.role().as_deref() == Some("gfx") && truthy(get(&self.config.key("screen_read"), "on"))
    }

    pub fn board_grab(&self) -> (Option<scc_capture::RgbImage>, String) {
        let sr = self.config.key("screen_read");
        let screen = if truthy(get(&sr, "screen")) { crate::py::to_int(&sr["screen"]).unwrap_or(0) } else { 0 };
        scc_shared::screengrab::grab(&text(get(&sr, "window_title")), screen)
    }

    pub fn workshop_folder(&self) -> String {
        workshop::folder(&text(&self.config.key("workshop_dir")))
    }

    /// `read_workshop_log(text, name)`: the last map in a Workshop log (its
    /// text, or else the newest log in the Workshop folder) read into the
    /// stats.
    pub fn read_workshop_log(&self, log_text: Option<&str>, name: &str) -> Result<Value, String> {
        let mut name = name.to_string();
        let m = match log_text {
            None => {
                let folder = self.workshop_folder();
                let Some(path) = workshop::latest(&folder) else {
                    return Err(format!(
                        "no Workshop logs in {} (the lobby host needs the log file turned on: see the note below)",
                        folder
                    ));
                };
                name = basename(&path);
                workshop::read_file(&path).map_err(|e| crate::py::oserror(&e, &path).to_string())?
            }
            Some(t) => workshop::parse(t),
        };
        let shown = if name.is_empty() { "that file" } else { &name };
        let Some(m) = m else { return Err(format!("no match in {} (is it a Workshop log?)", shown)) };
        let players: Vec<Value> = m["players"].as_array().cloned().unwrap_or_default();
        if !players.iter().any(truthy) {
            return Err(format!(
                "{} hasn't got to the end of a round yet in {}: there are no stats in it yet",
                py_str(&m["map"]),
                if name.is_empty() { "that log" } else { &name }
            ));
        }
        let info = self.merged_into_stats(&players)?;
        self.log.info(
            format!("Read {} players' stats ({}) from the Workshop log {}", info["players"], py_str(&m["map"]), name).trim_end().to_string(),
        );
        self.changed();
        let mut out = info.as_object().cloned().unwrap_or_default();
        out.insert("file".into(), json!(name));
        out.insert("map".into(), m["map"].clone());
        out.insert("ended".into(), m["ended"].clone());
        Ok(Value::Object(out))
    }

    /// `watch_workshop()`: with "workshop_auto" on, each map's stats are
    /// read from the Workshop log as soon as the map ends. (Runs until the
    /// app stops.)
    pub fn watch_workshop(self: &Arc<Self>) {
        let w = Arc::downgrade(self);
        let _ = std::thread::Builder::new().name("ow-workshop".into()).spawn(move || {
            type Key = (std::path::PathBuf, String, String);
            let mut seen: Option<(std::path::PathBuf, f64)> = None;
            // None: not started; Some(None): False (no finished map)
            let mut done: Option<Option<Key>> = None;
            loop {
                {
                    let Some(app) = w.upgrade() else { return };
                    if app.stopped.load(Ordering::SeqCst) {
                        return;
                    }
                    let r = (|| -> Result<(), String> {
                        let auto = truthy(&app.config.key("workshop_auto"));
                        let path = if auto { workshop::latest(&app.workshop_folder()) } else { None };
                        let stamp = match &path {
                            Some(p) => Some((
                                p.clone(),
                                std::fs::metadata(p).and_then(|m| m.modified()).map_err(|e| crate::py::oserror(&e, p).to_string())?,
                            )),
                            None => None,
                        };
                        let stamp = stamp.map(|(p, t)| (p, t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)));
                        if stamp.is_some() && stamp != seen {
                            seen = stamp;
                            let p = path.unwrap();
                            let m = workshop::read_file(&p).map_err(|e| crate::py::oserror(&e, &p).to_string())?;
                            let key: Option<Key> = m.as_ref().filter(|m| m["ended"] == true).map(|m| (p.clone(), py_str(&m["map"]), m["score"].to_string()));
                            if key.is_some() && done.is_some() && done.as_ref() != Some(&key) {
                                app.read_workshop_log(None, "")?;
                                app.map_ended(&maps::series(&app.cfg()), "");
                                app.engine.send_now();
                            }
                            if key.is_some() || done.is_none() {
                                // (a map already over when this started isn't read)
                                done = Some(key);
                            }
                        } else if path.is_none() {
                            seen = None;
                            done = None;
                        }
                        Ok(())
                    })();
                    if let Err(e) = r {
                        app.log.info(format!("Workshop log: {}", e));
                    }
                }
                for _ in 0..30 {
                    std::thread::sleep(Duration::from_millis(100));
                    match w.upgrade() {
                        Some(a) if !a.stopped.load(Ordering::SeqCst) => {}
                        _ => return,
                    }
                }
            }
        });
    }

    /// `swap_sides(engine)`: the teams change sides: their names, colours,
    /// logos and records, the maps they've won, Team A and their stats.
    pub fn swap_sides(&self, engine: bool) {
        let _hold = engine.then(|| self.engine.hold_for_swap());
        let cfg = self.cfg();
        let flip = |s: &Value| match s.as_str() {
            Some("left") => json!("right"),
            Some("right") => json!("left"),
            _ => s.clone(),
        };
        let mb = cfg.get("map_bans").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
        let team_a = match mb.get("team_a").and_then(Value::as_str) {
            Some("left") => "right",
            Some("right") => "left",
            _ => "right",
        };
        let results: Vec<Value> = mb.get("results").filter(|v| truthy(v)).and_then(Value::as_array).map(|a| a.iter().map(flip).collect()).unwrap_or_default();
        let cur = self.stats(Some(&cfg));
        let _ = self.update(json!({"left": cfg["right"], "right": cfg["left"],
                                   "map_bans": {"team_a": team_a, "results": results},
                                   "stats": {"left": cur["right"], "right": cur["left"]}}));
        if let Some(e) = self.game_end.lock().as_mut() {
            e["winner"] = flip(&e["winner"]);
        }
        let n = text(&cfg["right"]["name"]);
        self.log.info(format!("Sides swapped: {} on the left", if n.is_empty() { "right team".into() } else { n }));
        self.changed();
        if engine {
            // (connected: the GFX Engine's Global teams swap too, as the HUD follows them)
            self.engine.swap_global();
        }
    }

    pub fn swap_stats(&self) -> Result<(), String> {
        let cur = self.stats(None);
        self.update(json!({"stats": {"left": cur["right"], "right": cur["left"]}}))?;
        self.changed();
        Ok(())
    }

    /// `hero_icon_base()`: where the GFX Engine's outputs find this HUD's
    /// hero pictures: this PC if the engine is on it, else the HUD's address
    /// on the network.
    pub fn hero_icon_base(&self) -> String {
        let port = self.port();
        let url = self.engine.url();
        let host = hostname(&if url.contains("//") { url } else { format!("http://{}", url) });
        let lan = lan_ip();
        if host.is_empty() || host == "localhost" || host == "::1" || host.starts_with("127.") || Some(&host) == lan.as_ref() {
            return format!("http://localhost:{}", port);
        }
        format!("http://{}:{}", lan.unwrap_or_else(|| "localhost".into()), port)
    }

    // --- GFX Controller or Observer Client ----------------------------------------

    /// `set_role(role)`: "gfx" runs the HUD here; "observer" only shows the
    /// GFX PC's HUD over the game on this PC; None is the start screen.
    pub fn set_role(&self, role: &Value) -> Result<(), String> {
        let r = match role {
            Value::Null => None,
            Value::String(s) if s == "gfx" || s == "observer" => Some(s.clone()),
            other => return Err(format!("Unknown client: {}", py_str(other))),
        };
        let ow = self.overlay_window.lock().clone();
        if let Some(ow) = &ow {
            if r != self.role() && ow.is_open() {
                ow.close();
            }
            *ow.url.lock() = None;
        }
        *self.role.lock() = r.clone();
        if let Some(r) = r {
            self.log.info(format!("{} started", if r == "gfx" { "GFX Controller" } else { "Observer Client" }));
        }
        Ok(())
    }

    pub fn info(&self) -> Value {
        let cfg = self.cfg();
        let port = self.port();
        let lan = if truthy(get(&cfg, "allow_network")) { lan_ip() } else { None };
        let ow = self.overlay_window.lock().clone();
        json!({"role": self.role(), "port": port, "lan_url": lan.map(|l| format!("http://{}:{}", l, port)),
               "overlay_window": ow.map(|o| o.info()).unwrap_or(json!({"available": false})),
               "network": truthy(get(&cfg, "allow_network")), "update": self.updater.info(),
               "data_dir": self.dirs.data.to_string_lossy()})
    }

    pub fn snapshot(&self) -> Result<Value, String> {
        let cfg = self.cfg();
        ok_series(&cfg)?;
        let (rules, team_a, pool) = maps::settings(&cfg);
        let mut art = Map::new();
        for m in maps::every_map() {
            art.insert(m.into(), json!(maps::art(&self.dirs, m).0.is_some()));
        }
        let mut pics = Map::new();
        for h in heroes::all() {
            pics.insert(h.into(), json!(heroes::picture(&self.dirs.heroes(), h).is_some()));
        }
        let mut styles = Map::new();
        for (k, v) in STYLES {
            styles.insert(k.to_string(), json!(v));
        }
        let board = self.board.lock().clone();
        Ok(json!({"config": cfg, "app": self.info(), "overlay": self.overlay_of(&cfg), "styles": styles,
               "map_bans": {"rules": rules, "rules_names": maps::rules_json(), "team_a": team_a, "pool": maps::pool_json(&pool),
                            "all_maps": maps::all_maps_json(), "current_pool": maps::current_pool_json(), "modes": maps::mode_names(),
                            "steps": maps::steps(&cfg), "art": art},
               "stats": stats_of(&cfg), "workshop": self.workshop_info(&cfg),
               "screen_read": board.map(|b| b.info()).unwrap_or(json!({"status": "Off", "taken_at": 0})),
               "heroes": {"roles": heroes::roles_json(), "pictures": pics}}))
    }

    fn workshop_info(&self, cfg: &Value) -> Value {
        let set = text(get(cfg, "workshop_dir"));
        let dir = workshop::folder(&set);
        let found = Path::new(&dir).is_dir();
        let path = if found { workshop::latest(&dir) } else { None };
        json!({"folder": dir, "found": found, "set": !set.is_empty(),
               "latest": path.as_ref().map(|p| basename(p)).unwrap_or_default(),
               "latest_time": path.as_ref().map(|p| json!(workshop::getmtime(p))).unwrap_or(json!(0))})
    }

    /// `overlay()`: what the overlay and the map bans graphic show (besides the maps).
    pub fn overlay(&self) -> Result<Value, String> {
        let cfg = self.cfg();
        ok_series(&cfg)?;
        Ok(self.overlay_of(&cfg))
    }

    fn overlay_of(&self, cfg: &Value) -> Value {
        let ser = maps::series(cfg);
        let maps_l = ser["maps"].as_array().cloned().unwrap_or_default();
        let cur = maps_l.iter().find(|m| m["no"] == ser["current"]);
        let kinds = cfg.get("tournament_logo_kinds").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
        let logo_of = |k: &str| {
            let l = enginelink::tournament_logo_of(cfg, kinds.get(k).and_then(Value::as_str).unwrap_or(""));
            if l.is_empty() {
                "assets/logo.png".to_string()
            } else {
                l
            }
        };
        let map_no = if truthy(&ser["current"]) {
            ser["current"].clone()
        } else {
            json!(maps_l.iter().filter(|m| truthy(&m["winner"])).count())
        };
        let mut out = Map::new();
        out.insert("style".into(), cfg["overlay"]["style"].clone());
        out.insert("show".into(), cfg["overlay"].clone());
        out.insert("first_to".into(), ser["first_to"].clone());
        out.insert("map_no".into(), map_no);
        out.insert("map".into(), cur.map(|c| c["map"].clone()).unwrap_or(json!("")));
        out.insert("over".into(), ser["over"].clone());
        out.insert("info".into(), cfg["info"].clone());
        out.insert("logo".into(), json!(logo_of("overlay")));
        out.insert("mapbans_logo".into(), json!(logo_of("mapbans")));
        for side in SIDES {
            let t = &cfg[side];
            let short = if truthy(&t["short"]) { t["short"].clone() } else { t["name"].clone() };
            out.insert(
                side.into(),
                json!({"name": t["name"], "short": short, "logo": t["logo"], "color": t["color"],
                       "record": t["record"], "score": ser["score"][side]}),
            );
        }
        Value::Object(out)
    }

    /// `map_bans()`.
    pub fn map_bans(&self) -> Result<Value, String> {
        let cfg = self.cfg();
        ok_series(&cfg)?;
        let mut v = maps::view(&self.dirs, &cfg);
        if let (Some(o), Value::Object(ov)) = (v.as_object_mut(), self.overlay_of(&cfg)) {
            for (k, x) in ov {
                o.insert(k, x);
            }
            o.insert("bg".into(), cfg["map_bans"].get("bg").cloned().unwrap_or(json!(true)));
        }
        Ok(v)
    }

    // --- the SCC GFX Engine ---------------------------------------------------

    /// `_engine_snapshot()`: what the GFX Engine gets: the teams and the
    /// series as flat fields, and the HUD's pages.
    pub fn engine_snapshot(&self) -> Value {
        self.try_engine_snapshot().unwrap_or_else(|e| json!({"error": e}))
    }

    /// `_engine_snapshot()`, with the error Python raises on a broken series.
    pub fn try_engine_snapshot(&self) -> Result<Value, String> {
        let cfg = self.cfg();
        ok_series(&cfg)?;
        let ser = maps::series(&cfg);
        let maps_l = ser["maps"].as_array().cloned().unwrap_or_default();
        let cur = maps_l.iter().find(|m| m["no"] == ser["current"]);
        let ft = ser["first_to"].as_i64().unwrap_or(3);
        let mut f = Map::new();
        f.insert("first_to".into(), json!(ft));
        f.insert("best_of".into(), json!(2 * ft - 1));
        f.insert("map_number".into(), if truthy(&ser["current"]) { ser["current"].clone() } else { json!("") });
        f.insert("map_name".into(), cur.map(|c| c["map"].clone()).unwrap_or(json!("")));
        f.insert("map_mode".into(), json!(cur.map(|c| maps::mode_name(c["mode"].as_str().unwrap_or(""))).unwrap_or("")));
        f.insert("info".into(), cfg["info"].clone());
        for side in SIDES {
            let t = &cfg[side];
            f.insert(format!("{}_name", side), t["name"].clone());
            f.insert(format!("{}_short", side), t["short"].clone());
            f.insert(format!("{}_record", side), t["record"].clone());
            f.insert(format!("{}_score", side), ser["score"][side].clone());
        }
        for m in &maps_l {
            let no = py_str(&m["no"]);
            f.insert(format!("map{}_name", no), m["map"].clone());
            f.insert(format!("map{}_mode", no), json!(maps::mode_name(m["mode"].as_str().unwrap_or(""))));
            let w = m["winner"].as_str().unwrap_or("");
            let winner = if SIDES.contains(&w) {
                cfg[w]["name"].clone()
            } else if !w.is_empty() {
                json!("Draw")
            } else {
                json!("")
            };
            f.insert(format!("map{}_winner", no), winner);
        }
        let base = self.hero_icon_base();
        let st = stats_of(&cfg);
        for side in SIDES {
            for (n, p) in st[side].as_array().unwrap().iter().enumerate() {
                let k = format!("{}_p{}", side, n + 1);
                let hero = p["hero"].as_str().unwrap_or("");
                f.insert(format!("{}_name", k), p["name"].clone());
                f.insert(format!("{}_hero", k), json!(hero));
                let icon = if !hero.is_empty() && heroes::picture(&self.dirs.heroes(), hero).is_some() {
                    format!("{}/heroes/{}", base, heroes::slug(hero))
                } else {
                    String::new()
                };
                f.insert(format!("{}_hero_icon", k), json!(icon));
                for s in STAT_KEYS {
                    f.insert(format!("{}_{}", k, s), p[s].clone());
                }
            }
        }
        let mut series = Map::new();
        for side in SIDES {
            series.insert(
                side.into(),
                json!({"name": cfg[side]["name"], "short": cfg[side]["short"], "score": ser["score"][side], "color": cfg[side]["color"]}),
            );
        }
        series.insert("best_of".into(), json!(2 * ft - 1));
        let hud = json!({"port": self.port(), "network": truthy(get(&cfg, "allow_network")),
                         "graphics": [{"id": "overlay", "name": "Overlay", "path": "/overlay", "kind": "overlay"},
                                      {"id": "map-bans", "name": "Map bans", "path": "/map-bans?bg=0", "kind": "board", "backdrop": true}]});
        let mut out = json!({"fields": f, "series": series, "hud": hud});
        if let Some(mut end) = self.game_end.lock().clone() {
            // (its scoreboard's often read after the result's clicked in: the
            // stats as they are now, which the engine keeps unless they're the
            // next map's)
            end["teams"] = json!({"left": cfg["left"]["name"], "right": cfg["right"]["name"]});
            end["fields"] = out["fields"].clone();
            out["game_end"] = end;
        }
        Ok(out)
    }

    /// `_engine_apply_global(g, fetch)`: the GFX Engine's teams (names, short
    /// names, colours, logos) and tournament logo into the HUD.
    pub fn engine_apply_global(&self, g: &Value, fetch: &enginelink::Fetch) -> Result<String, String> {
        let mut changes = Map::new();
        let mut done: Vec<String> = Vec::new();
        let got = (|| -> Result<Map<String, Value>, String> {
            let body = fetch(&format!("{}/api/roster/links", self.engine.url()))?;
            let reply = enginelink::loads(&body).map_err(|e| e.to_string())?;
            let sides = reply.get("sides").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
            let mut out = Map::new();
            for s in SIDES {
                let mut names = Vec::new();
                let members = sides.get(s).filter(|v| truthy(v)).and_then(|t| t.get("members")).filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default();
                for m in members {
                    // (m["ign"] or m["name"], as Python looks them up)
                    let ign = m.get("ign").ok_or("'ign'")?;
                    let v = if truthy(ign) { ign.clone() } else { m.get("name").ok_or("'name'")?.clone() };
                    if truthy(&v) {
                        names.push(v);
                    }
                }
                out.insert(s.into(), Value::Array(names));
            }
            Ok(out)
        })();
        let rosters = match got {
            Ok(r) => r,
            Err(e) => {
                self.log.warn(format!("Couldn't fetch the teams' players from the GFX Engine: {}", e));
                Map::new()
            }
        };
        let stats = self.stats(None);
        for side in SIDES {
            if let Some(names) = rosters.get(side).and_then(Value::as_array).filter(|a| !a.is_empty()) {
                let names: Vec<Value> = names.iter().take(5).cloned().collect();
                let rows: Vec<Value> = stats[side]
                    .as_array()
                    .unwrap()
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let mut q = p.clone();
                        q["name"] = names.get(i).cloned().unwrap_or(json!(""));
                        q
                    })
                    .collect();
                let st = changes.entry("stats").or_insert_with(|| json!({}));
                st[side] = Value::Array(rows);
                done.push(format!("{}'s {} players", side, names.len()));
            }
        }
        let logos = self.dirs.logos();
        for side in SIDES {
            let t = g.get(side).filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
            let mut team = Map::new();
            if truthy(get(&t, "name")) {
                team.insert("name".into(), t["name"].clone());
            }
            if truthy(get(&t, "short")) {
                team.insert("short".into(), json!(first_n(&py_str(&t["short"]), 8)));
            }
            if hex6(&text(get(&t, "color"))) {
                team.insert("color".into(), t["color"].clone());
            }
            if truthy(get(&t, "logo_url")) {
                let r = fetch(&py_str(&t["logo_url"]))
                    .and_then(|blob| enginelink::save_logo_bytes(&logos, &format!("engine-{}", side), &blob).map_err(io));
                match r {
                    Ok(name) => {
                        team.insert("logo".into(), json!(format!("logos/{}", name)));
                    }
                    Err(e) => self.log.warn(format!("Couldn't fetch the {} team's logo from the GFX Engine: {}", side, e)),
                }
            }
            if !team.is_empty() {
                let label = team.get("name").filter(|v| truthy(v)).or(team.get("short")).map(py_str).unwrap_or_else(|| "None".into());
                done.push(format!("{}: {}{}", side, label, if team.get("logo").is_some_and(truthy) { " + logo" } else { "" }));
                changes.insert(side.into(), Value::Object(team));
            }
        }
        // (the 1:1 one and the wide one: each graphic shows the one picked for it)
        let lg = self.log.clone();
        let logf = move |m: &str, level: &str| {
            lg.log(m, level);
        };
        let tl = enginelink::take_tournament_logos(g, fetch, &logos, &mut Map::new(), &json!({}), true, Some(&logf));
        if !tl.is_empty() {
            for (k, v) in tl {
                changes.insert(k, v);
            }
            changes.entry("tournament_logo_wide").or_insert(json!(""));
            done.push("tournament logo".into());
        }
        if truthy(get(g, "best_of")) {
            let bo = crate::py::to_int(&g["best_of"]).map_err(|e| e.to_string())?;
            if [3, 5, 7].contains(&bo) {
                changes.insert("first_to".into(), json!((bo + 1) / 2));
            }
        }
        if done.is_empty() {
            return Err("The engine's Global configuration has no team names or logos yet".into());
        }
        self.update(Value::Object(changes))?;
        self.changed();
        Ok(done.join(", "))
    }

    // --- changes ----------------------------------------------------------------

    pub fn wait(&self, timeout: f64) {
        self.changes.wait(Duration::from_secs_f64(timeout));
    }

    pub fn version(&self) -> u64 {
        self.changes.version()
    }

    pub fn changed(&self) {
        self.changes.bump();
        self.engine.send_now();
    }

    /// `_builder_snapshot()`: what Custom design reads: what the GFX Engine
    /// gets, with the teams' logos.
    pub fn builder_snapshot(&self) -> Result<Value, String> {
        let mut snap = self.try_engine_snapshot()?;
        let cfg = self.cfg();
        builder_series(&mut snap, &cfg);
        Ok(snap)
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(w) = self.browser_watch.lock().take() {
            w.set();
        }
        if let Some(b) = self.board.lock().take() {
            b.stop();
        }
        if let Some(b) = self.builder.lock().take() {
            b.stop();
        }
        self.engine.stop();
        if let Some((s, _)) = self.server.lock().take() {
            s.stop();
        }
        self.changes.bump();
    }

    pub fn host(&self) -> String {
        let cfg = self.cfg();
        if remoteaccess::wants_network() || truthy(get(&cfg, "allow_network")) {
            "0.0.0.0".into()
        } else {
            text(get(&cfg, "http_host"))
        }
    }
}

/// The series' settings can be read (else Python's error).
fn ok_series(cfg: &Value) -> Result<(), String> {
    match maps::first_to_error(cfg) {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// `stats(cfg)` on settings: `{"left": [{name, hero, kills...}], "right": [...]}`.
pub fn stats_of(cfg: &Value) -> Value {
    let all = cfg.get("stats").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    let mut out = Map::new();
    for side in SIDES {
        let rows: Vec<Value> = match all.get(side) {
            Some(Value::Array(a)) => a.iter().take(5).cloned().collect(),
            Some(Value::String(s)) if !s.is_empty() => s.chars().take(5).map(|_| json!({})).collect(),
            Some(Value::Object(o)) => o.keys().take(5).map(|_| json!({})).collect(),
            _ => vec![],
        };
        let mut list = Vec::new();
        for i in 0..5 {
            let r = rows.get(i).filter(|r| r.is_object()).cloned().unwrap_or(json!({}));
            let name = first_n(crate::workshop::py_strip(&text(get(&r, "name"))), 40);
            let mut p = Map::new();
            p.insert("name".into(), json!(name));
            p.insert("hero".into(), json!(heroes::find_v(get(&r, "hero"))));
            for k in STAT_KEYS {
                p.insert(k.into(), json!(stat_num(get(&r, k))));
            }
            list.push(Value::Object(p));
        }
        out.insert(side.into(), Value::Array(list));
    }
    Value::Object(out)
}

/// The `_builder_snapshot` series step (each HUD's same code).
pub fn builder_series(snap: &mut Value, cfg: &Value) {
    let mut series = snap.get("series").filter(|v| truthy(v)).and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let m = get(cfg, "match");
    for side in SIDES {
        let team = match cfg.get(side) {
            Some(t) if t.is_object() => t.clone(),
            _ => {
                let t = get(m, side);
                if truthy(t) {
                    t.clone()
                } else {
                    json!({})
                }
            }
        };
        let or_e = |v: &Value| if truthy(v) { v.clone() } else { json!("") };
        let short = [get(&team, "tricode"), get(&team, "short")].into_iter().find(|v| truthy(v)).cloned().unwrap_or(json!(""));
        let mut own = Map::new();
        own.insert("name".into(), or_e(get(&team, "name")));
        own.insert("short".into(), short);
        own.insert("score".into(), if truthy(get(&team, "wins")) { team["wins"].clone() } else { json!(0) });
        own.insert("color".into(), or_e(get(&team, "color")));
        own.insert("logo".into(), or_e(get(&team, "logo")));
        if let Some(Value::Object(theirs)) = series.get(side) {
            for (k, v) in theirs {
                if !(v.is_null() || v == "") {
                    own.insert(k.clone(), v.clone());
                }
            }
        }
        series.insert(side.into(), Value::Object(own));
    }
    if !series.contains_key("best_of") {
        let b = [get(m, "best_of"), get(cfg, "best_of")].into_iter().find(|v| truthy(v)).cloned().unwrap_or(json!(3));
        series.insert("best_of".into(), b);
    }
    snap["series"] = Value::Object(series);
    if snap.get("event").is_none() {
        snap["event"] = if truthy(get(cfg, "event")) { cfg["event"].clone() } else { json!("") };
    }
    if snap.get("stage").is_none() {
        snap["stage"] = if truthy(get(cfg, "stage")) { cfg["stage"].clone() } else { json!("") };
    }
}

/// `save_upload(folder, name, data_url, stamp)`: a picture from the control
/// panel (a data: URL) saved in folder as name (+ a time stamp, so pages
/// showing the old one see a new file) + its type's extension; the name's
/// earlier pictures are removed.
pub fn save_upload(folder: &Path, name: &str, data_url: &Value, stamp: bool) -> Result<String, String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"(?s)\Adata:image/(png|jpeg|webp|svg\+xml);base64,(.+)\z").unwrap());
    let s = match data_url {
        Value::String(s) => s.clone(),
        v if !truthy(v) => String::new(),
        other => return Err(format!("expected string or bytes-like object, got '{}'", crate::py::type_name(other))),
    };
    let Some(m) = re.captures(&s) else { return Err("send a PNG, JPG, WebP or SVG image".into()) };
    let ext = match &m[1] {
        "png" => ".png",
        "jpeg" => ".jpg",
        "webp" => ".webp",
        _ => ".svg",
    };
    std::fs::create_dir_all(folder).map_err(|e| crate::py::oserror(&e, folder).to_string())?;
    let stamped = Regex::new(&format!(r"\A{}-\d+\.\w+\z", regex::escape(name))).unwrap();
    if let Ok(rd) = std::fs::read_dir(folder) {
        let mut names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        for old in names {
            if crate::py::splitext0(&old) == name || (stamp && stamped.is_match(&old)) {
                let p = folder.join(&old);
                std::fs::remove_file(&p).map_err(|e| crate::py::oserror(&e, &p).to_string())?;
            }
        }
    }
    let ms = (scc_core::util::now() * 1000.0) as i64;
    let out = if stamp { format!("{}-{}{}", name, ms, ext) } else { format!("{}{}", name, ext) };
    let p = folder.join(&out);
    // (Python opens the file before decoding: a bad picture leaves it empty)
    std::fs::write(&p, b"").map_err(|e| crate::py::oserror(&e, &p).to_string())?;
    let data = crate::py::b64decode(&json!(m[2].to_string()))?;
    std::fs::write(&p, data).map_err(|e| crate::py::oserror(&e, &p).to_string())?;
    Ok(out)
}
