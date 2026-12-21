//! Port of apps/r6hud/r6hud/app.py (`HudApp` and the helpers beside it):
//! the running app: the scanner reading the spectator HUD, the cam links,
//! the map veto, the round score and sides, the post-game stats (match
//! replays, the scoreboard on screen, typed in), the link to the GFX Engine.
//! The web server (`make_handler`, `Server`, `TlsServer`, `start`) is in
//! [`crate::server`].

use crate::cams::cam_links;
use crate::config::{defaults, Config, Dirs};
use crate::mapbans::{self, Art};
use crate::names::same_player;
use crate::overlay_window::OverlayWindow;
use crate::py::{self, PyErr};
use crate::reader::{self, int_or};
use crate::scanner::{Hub, Scanner};
use crate::stats::{self, Stats};
use crate::{py_iter, scoreboard};
use image::ImageEncoder;
use parking_lot::Mutex;
use regex::Regex;
use scc_core::log::Log;
use crate::py_str;
use scc_core::pyjson::{dumps, truthy};
use scc_core::util::{get, now};
use scc_hudbuilder::app::HudBuilderApp;
use scc_shared::boardwatch::BoardWatch;
use scc_shared::enginelink::{self, EngineLink, Event, Options};
use scc_shared::remoteaccess::{self, WatchStop};
use scc_shared::updater::Updater;
use scc_valreader::pil::Image;
use serde_json::{json, Map, Value};
use std::sync::{Arc, OnceLock, Weak};

pub const SOURCE: &str = "R6 HUD";
pub const SIDES: [&str; 2] = ["left", "right"];

/// What the Python kept as the app's own attributes.
#[derive(Default)]
pub struct AppState {
    /// side -> the GFX Engine's roster of the side's team ({"team", "found", "members"})
    pub roster: Map<String, Value>,
    /// what of the engine's Global information is in the HUD (logo addresses...)
    pub applied: Map<String, Value>,
    /// when the match was last changed here (Global waits a moment before overriding it)
    pub local_change: f64,
    /// the engine whose Global information the HUD has taken in (while following)
    pub synced: Option<String>,
}

pub struct HudApp {
    pub config: Arc<Config>,
    pub dirs: Dirs,
    pub log: Arc<Log>,
    pub hub: Arc<Hub>,
    pub scanner: Arc<Scanner>,
    pub stats: Arc<Stats>,
    /// reads Siege's scoreboard off the game's picture (scc_shared::boardwatch)
    pub board: Mutex<Option<Arc<BoardWatch<Arc<Image>>>>>,
    /// the desktop app's "Show HUD on screen" window
    pub overlay_window: Mutex<Option<Arc<OverlayWindow>>>,
    /// "gfx", "observer" (shows the GFX PC's HUD over the game) or None (the start screen)
    pub role: Mutex<Option<String>>,
    pub updater: Updater,
    pub server: Mutex<Option<crate::server::Servers>>,
    /// Custom design: HUD Builder, built in
    pub builder: Mutex<Option<Arc<HudBuilderApp>>>,
    pub engine: Arc<EngineLink>,
    pub st: Mutex<AppState>,
    /// (`with self._lock` in set_rounds)
    rounds_lock: Mutex<()>,
    /// The last map that ended: (its number in the series, when).
    map_ended: Mutex<Option<(i64, f64)>>,
    pub stop_ev: Event,
    pub browser_watch: Mutex<Option<WatchStop>>,
}

fn hex6(c: &Value) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r"\A#[0-9a-fA-F]{6}\z").unwrap());
    c.as_str().filter(|c| r.is_match(c)).map(str::to_uppercase).unwrap_or_default()
}

fn colour(cfg: &Value, global: &str, own: &str) -> String {
    let o = get(cfg, "overlay");
    if truthy(get(o, "global_colour")) {
        let g = hex6(get(o, global));
        if !g.is_empty() {
            return g;
        }
    }
    let c = hex6(get(o, own));
    if !c.is_empty() {
        return c;
    }
    defaults()["overlay"][own].as_str().unwrap_or("").to_string()
}

/// `primary_colour(cfg)`: the HUD's primary colour (the top bar's accents):
/// the GFX Engine's Global primary colour when set to follow it.
pub fn primary_colour(cfg: &Value) -> String {
    colour(cfg, "global_accent", "colour")
}

/// `secondary_colour(cfg)`: the HUD's secondary colour (the top bar's background).
pub fn secondary_colour(cfg: &Value) -> String {
    colour(cfg, "global_accent2", "colour2")
}

/// `op_icon(name)`: an operator's picture on this HUD (ops/<name>.png), ""
/// when it has none.
pub fn op_icon(dirs: &Dirs, name: &Value) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r"[^a-z0-9]").unwrap());
    let t = if truthy(name) { py_str(name) } else { String::new() };
    let t = t.to_lowercase().replace(['ä', 'ã'], "a");
    let s = r.replace_all(&t, "").into_owned();
    if !s.is_empty() && dirs.web.join("ops").join(format!("{s}.png")).is_file() {
        format!("ops/{s}.png")
    } else {
        String::new()
    }
}

/// `x or ""` for a JSON value.
pub fn or_empty(v: &Value) -> Value {
    if truthy(v) {
        v.clone()
    } else {
        json!("")
    }
}

/// `int(x or 0)` with Python's errors.
pub fn int_or0(v: &Value) -> Result<i64, PyErr> {
    int_or(v, 0)
}

/// `os.path.basename` (posix; on Windows a backslash too).
pub fn basename(p: &str) -> &str {
    let cut = if cfg!(windows) { p.rfind(['/', '\\']) } else { p.rfind('/') };
    match cut {
        Some(i) => &p[i + 1..],
        None => p,
    }
}

/// `os.path.splitext(p)[0]` of a basename.
pub fn stem_of(p: &str) -> &str {
    let Some(dot) = p.rfind('.') else { return p };
    // (leading dots don't start an extension)
    if p[..dot].chars().all(|c| c == '.') {
        return p;
    }
    &p[..dot]
}

fn io_err(e: std::io::Error, path: &std::path::Path) -> PyErr {
    py::oserror(&e, path)
}

fn s_or(v: &Value) -> String {
    if truthy(v) {
        py_str(v)
    } else {
        String::new()
    }
}

/// `best_of or 3` of the match settings.
fn best_of(cfg: &Value) -> Value {
    let b = get(get(cfg, "match"), "best_of");
    if truthy(b) {
        b.clone()
    } else {
        json!(3)
    }
}

/// The format of a best of (`mapbans.fmt(bo)`).
fn fmt_of(cfg: &Value) -> u8 {
    mapbans::fmt(&best_of(cfg))
}

impl HudApp {
    /// `HudApp(config, demo)`.
    pub fn new(config: Config, dirs: Dirs, demo: bool) -> Arc<HudApp> {
        let config = Arc::new(config);
        let log = scc_core::log::get(crate::config::FOLDER);
        let hub = Arc::new(Hub::new());
        let scanner = Scanner::new(config.clone(), hub.clone(), demo, log.clone());
        Self::build(config, dirs, log, hub, scanner)
    }

    /// With a scanner of the caller's (tests: stubbed text recognition).
    pub fn build(config: Arc<Config>, dirs: Dirs, log: Arc<Log>, hub: Arc<Hub>, scanner: Arc<Scanner>) -> Arc<HudApp> {
        scoreboard::set_font(&dirs.web);
        let stats = Arc::new(Stats::new(dirs.stats_path(), dirs.resources.clone(), dirs.data.clone(), log.clone()));
        let app = Arc::new_cyclic(|me: &Weak<HudApp>| {
            let (w_snap, w_apply) = (me.clone(), me.clone());
            let (c_load, c_save) = (config.clone(), config.clone());
            let opts = Options {
                source: SOURCE.into(),
                game: "r6".into(),
                snapshot: Box::new(move || match w_snap.upgrade() {
                    Some(a) => a.engine_snapshot().map_err(|e| e.to_string()),
                    None => Err("the HUD stopped".into()),
                }),
                apply_global: Box::new(move |g, fetch| match w_apply.upgrade() {
                    Some(a) => a.engine_apply_global(g, fetch, true).map_err(|e| e.to_string()),
                    None => Err("the HUD stopped".into()),
                }),
                load: Box::new(move || c_load.key("gfx_engine")),
                save: Box::new(move |d| {
                    let _ = c_save.update(&json!({"gfx_engine": d}));
                }),
                log: None,
                // (follows Global its own way: `follow`)
                follow: false,
                swap: None,
            }
            .log_to(log.clone());
            HudApp {
                updater: Updater::new(dirs.data.clone(), Some(log.clone())),
                stats: stats.clone(),
                board: Mutex::new(None),
                overlay_window: Mutex::new(None),
                role: Mutex::new(None),
                server: Mutex::new(None),
                builder: Mutex::new(None),
                engine: EngineLink::start(opts),
                st: Mutex::new(AppState::default()),
                rounds_lock: Mutex::new(()),
                map_ended: Mutex::new(None),
                stop_ev: Event::default(),
                browser_watch: Mutex::new(None),
                config,
                dirs,
                log,
                hub,
                scanner,
            }
        });
        let w = Arc::downgrade(&app);
        *app.scanner.reader.on_score.lock() = Some(Box::new(move |l, r| {
            if let Some(a) = w.upgrade() {
                a.read_score(l, r);
            }
        }));
        let (hub, engine) = (app.hub.clone(), app.engine.clone());
        *app.stats.on_change.lock() = Some(Box::new(move || {
            hub.touch();
            engine.send_now();
        }));
        app
    }

    pub fn cfg(&self) -> Value {
        self.config.get()
    }

    pub fn art(&self) -> Art<'_> {
        Art { dirs: &self.dirs }
    }

    pub fn port(&self) -> u16 {
        match &*self.server.lock() {
            Some(s) => s.port,
            None => scc_core::util::int(&self.config.key("http_port"), 8786) as u16,
        }
    }

    pub fn role(&self) -> Option<String> {
        self.role.lock().clone()
    }

    // --- the scoreboard read off the game's picture -----------------------------

    /// `board_map(cfg)`: which map a scoreboard on screen is for, and its
    /// rounds so far: the map being played; once it's over (its score
    /// recorded), that one.
    pub fn board_map(&self, cfg: Option<&Value>) -> Result<(i64, i64), PyErr> {
        let own;
        let cfg = match cfg {
            Some(c) => c,
            None => {
                own = self.cfg();
                &own
            }
        };
        let g = self.game_state(Some(cfg))?;
        let rounds = g["left"].as_i64().unwrap_or(0) + g["right"].as_i64().unwrap_or(0);
        if truthy(get(get(cfg, "game"), "recorded")) || g["over"] == true {
            let done: Vec<Value> = mapbans::maps(cfg, fmt_of(cfg)).into_iter().filter(|m| m["done"] == true).collect();
            if let Some(last) = done.last() {
                return Ok((last["n"].as_i64().unwrap_or(1), rounds));
            }
        }
        let n = g["map_n"].as_i64().unwrap_or(0);
        Ok((if n != 0 { n } else { 1 }, rounds))
    }

    /// `board_enabled()`.
    pub fn board_enabled(&self) -> bool {
        let screen = self.config.with(|c| get(c, "postgame").get("screen").map_or(true, truthy));
        cfg!(windows) && screen && !self.scanner.demo() && !self.scanner.paused()
    }

    /// `board_grab()`.
    pub fn board_grab(&self) -> (Option<Arc<Image>>, String) {
        match self.scanner.frame() {
            Some(f) => (Some(f), String::new()),
            None => (None, self.scanner.status()),
        }
    }

    /// `board_read(image)`.
    pub fn board_read(&self, image: &Image) -> Result<Value, String> {
        let order = scoreboard::order_of(&self.config.with(|c| get(get(c, "postgame"), "board_cols").clone()));
        let rgb = image.rgb_pixels();
        let grey = scc_shared::ocrtable::to_gray(&rgb, image.width as u32, image.height as u32);
        scoreboard::read_screen(&grey, &order).map_err(|e| format!("OSError({})", py::repr_str(&e)))
    }

    /// `take_board(teams)`.
    pub fn take_board(&self, teams: &Value) -> Result<String, PyErr> {
        let (n, rounds) = self.board_map(None)?;
        self.stats.read_board(teams, &self.rosters(), &json!(n), rounds)
    }

    /// `_builder_snapshot()`: what Custom design reads: what the GFX Engine
    /// gets, with the teams' logos.
    pub fn builder_snapshot(&self) -> Result<Value, PyErr> {
        let mut snap = self.engine_snapshot()?;
        let cfg = self.cfg();
        let mut series = snap.get("series").filter(|v| truthy(v)).and_then(|v| v.as_object().cloned()).unwrap_or_default();
        for side in SIDES {
            let team = py::item(py::item(&cfg, "match")?, side)?;
            let mut own = Map::new();
            own.insert("name".into(), or_empty(get(team, "name")));
            own.insert("short".into(), or_empty(get(team, "tricode")));
            own.insert("score".into(), if truthy(get(team, "wins")) { team["wins"].clone() } else { json!(0) });
            own.insert("color".into(), or_empty(get(team, "color")));
            own.insert("logo".into(), or_empty(get(team, "logo")));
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
            series.insert("best_of".into(), best_of(&cfg));
        }
        let o = snap.as_object_mut().unwrap();
        o.insert("series".into(), Value::Object(series));
        if !o.contains_key("event") {
            o.insert("event".into(), or_empty(get(&cfg, "event")));
        }
        Ok(snap)
    }

    pub fn stop(&self) {
        if let Some(w) = self.browser_watch.lock().take() {
            w.set(); // (browser control: stop watching its switch)
        }
        if let Some(b) = self.builder.lock().take() {
            b.stop();
        }
        self.stop_ev.set();
        self.scanner.stop();
        if let Some(b) = self.board.lock().take() {
            b.stop();
        }
        self.stats.stop();
        self.engine.stop();
        if let Some(s) = self.server.lock().take() {
            s.stop();
        }
    }

    pub fn host(&self) -> String {
        let cfg = self.cfg();
        if remoteaccess::wants_network() || truthy(get(&cfg, "allow_network")) {
            "0.0.0.0".into()
        } else {
            let h = get(&cfg, "http_host");
            if h.is_string() {
                py_str(h)
            } else {
                "127.0.0.1".into()
            }
        }
    }

    // --- the match ------------------------------------------------------------

    /// `changed_match(changes)`: the match changed here (wins, a name...): it
    /// goes to the engine at once, and the engine's Global information
    /// doesn't undo it meanwhile.
    pub fn changed_match(&self, changes: &Value) -> Result<(), PyErr> {
        self.st.lock().local_change = now();
        self.config.update(&json!({"match": changes})).map_err(|e| io_err(e, &self.config.path))?;
        self.changed_config();
        self.engine.send_now();
        Ok(())
    }

    /// `swap_sides()`: the teams change sides: their names, short names,
    /// logos, colours and series scores (in the GFX Engine's Global
    /// information too, when it's connected), the round score, and the map
    /// veto's Team A, results and picks.
    pub fn swap_sides(&self) -> Result<(), PyErr> {
        let cfg = self.cfg();
        let m = py::item(&cfg, "match")?.clone();
        let (connected, url) = (self.engine.connected(), self.engine.url());
        if connected && !url.is_empty() {
            let r = (|| -> Result<(), String> {
                let body = enginelink::http_get(&format!("{}/api/global", url), 5.0).map_err(|e| e.reason())?;
                let text = String::from_utf8_lossy(&body);
                let v = scc_core::pyjson::loads(&text).map_err(|e| scc_core::pyjson::loads_error(&text).unwrap_or_else(|| e.to_string()))?;
                let g = v.get("global").filter(|x| truthy(x)).cloned().unwrap_or(json!({}));
                let keys = ["name", "short", "logo", "color", "score", "game"];
                let pick = |s: &str| -> Value {
                    let t = get(&g, s);
                    Value::Object(keys.iter().filter_map(|k| t.get(*k).map(|v| (k.to_string(), v.clone()))).collect())
                };
                let (left, right) = (pick("left"), pick("right"));
                enginelink::http_post(&format!("{}/api/global", url), &json!({"global": {"left": right, "right": left}}), 5.0, "")
                    .map_err(|e| e.reason())?;
                Ok(())
            })();
            match r {
                Ok(()) => self.log.info(format!("Swapped the sides in {}'s Global information too", self.engine.name())),
                Err(e) => self.log.warn(format!("Couldn't swap the sides on the GFX Engine: {}", e)),
            }
        }
        {
            let mut st = self.st.lock();
            let a = |k: &str| st.applied.get(k).cloned().unwrap_or(Value::Null);
            let applied: Map<String, Value> = [
                ("left_logo_url", a("right_logo_url")),
                ("right_logo_url", a("left_logo_url")),
                ("sponsors", a("sponsors")),
                ("tournament_logo_url", a("tournament_logo_url")),
                ("tournament_logo_wide_url", a("tournament_logo_wide_url")),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
            st.applied = applied;
            let r = |k: &str| st.roster.get(k).cloned().unwrap_or(Value::Null);
            let roster: Map<String, Value> = [("left", r("right")), ("right", r("left"))].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
            st.roster = roster;
        }
        self.changed_match(&json!({"left": py::item(&m, "right")?, "right": py::item(&m, "left")?}))?;
        let g = py::item(&cfg, "game")?;
        let (gl, gr) = (py::item(g, "left")?.clone(), py::item(g, "right")?.clone());
        let ls = py::item(g, "left_side")?;
        let ot = get(g, "ot_left_side");
        let side_s = |v: &Value| v.as_str().map(String::from).unwrap_or_else(|| py_str(v));
        let ot_new = if truthy(ot) { json!(reader::other(&side_s(ot))) } else { json!("") };
        self.config
            .update(&json!({"game": {"left": gr, "right": gl, "left_side": reader::other(&side_s(ls)), "ot_left_side": ot_new}}))
            .map_err(|e| io_err(e, &self.config.path))?;
        self.scanner.reader.reset(gr.as_i64(), gl.as_i64());
        let mb = get(&cfg, "map_bans");
        let flip = |s: &Value| match s.as_str() {
            Some("left") => Some("right"),
            Some("right") => Some("left"),
            _ => None,
        };
        let as_map = |r: &Value| -> Result<Map<String, Value>, PyErr> {
            match r {
                Value::Object(o) => Ok(o.clone()),
                other if !truthy(other) => Ok(Map::new()),
                other => Err(PyErr::value(format!("dictionary update sequence element #0 has length 1; 2 is required ({})", py::type_name(other)))),
            }
        };
        let mut results = Map::new();
        if let Some(rs) = get(mb, "results").as_object() {
            for (k, r) in rs {
                let mut r = as_map(r)?;
                let (l, rt) = (r.get("right").cloned().unwrap_or(Value::Null), r.get("left").cloned().unwrap_or(Value::Null));
                r.insert("left".into(), l);
                r.insert("right".into(), rt);
                if let Some(w) = r.get("winner").and_then(flip) {
                    r.insert("winner".into(), json!(w));
                }
                results.insert(k.clone(), Value::Object(r));
            }
        }
        self.config.set("map_bans.results", Value::Object(results)).map_err(PyErr::value)?;
        let mut picks = Map::new();
        if let Some(ps) = get(mb, "picks").as_object() {
            for (k, p) in ps {
                let mut p = as_map(p)?;
                if let Some(b) = p.get("by").and_then(flip) {
                    p.insert("by".into(), json!(b));
                }
                picks.insert(k.clone(), Value::Object(p));
            }
        }
        self.config.set("map_bans.picks", Value::Object(picks)).map_err(PyErr::value)?;
        let ta = flip(get(mb, "team_a")).unwrap_or("right");
        self.config.set("map_bans.team_a", json!(ta)).map_err(PyErr::value)?;
        self.changed_config();
        let rn = get(get(&m, "right"), "name");
        self.log.info(format!("Sides swapped: {} on the left", if truthy(rn) { py_str(rn) } else { "right team".into() }));
        Ok(())
    }

    /// `changed_config()`: settings changed: the overlay pages pick up the new look.
    pub fn changed_config(&self) {
        self.hub.touch();
    }

    // --- the round score --------------------------------------------------------

    /// `set_rounds(left, right, by_hand)`: the map's round score (typed on the
    /// page, or read off the game). A map that's been won goes into Maps
    /// played and the series score.
    pub fn set_rounds(&self, left: &Value, right: &Value, by_hand: bool) -> Result<(), PyErr> {
        let (left, right) = (py::to_int(left)?.max(0), py::to_int(right)?.max(0));
        {
            let _guard = self.rounds_lock.lock();
            let cfg = self.cfg();
            let g = py::item(&cfg, "game")?;
            let same = |v: &Value, n: i64| v.as_f64() == Some(n as f64) || (v.is_boolean() && v.as_bool() == Some(n == 1));
            if same(py::item(g, "left")?, left) && same(py::item(g, "right")?, right) {
                return Ok(());
            }
            let mut changes = json!({"left": left, "right": right});
            if left == 0 && right == 0 {
                changes["recorded"] = json!(false);
                changes["ot_left_side"] = json!("");
            }
            self.config.update(&json!({ "game": changes })).map_err(|e| io_err(e, &self.config.path))?;
            if by_hand {
                self.scanner.reader.reset(Some(left), Some(right));
            }
            let win = int_or(get(g, "win"), reader::WIN)?;
            if reader::map_over_n(left, right, win) && !truthy(get(g, "recorded")) {
                self.record_map(&cfg, left, right)?;
            }
        }
        self.changed_config();
        self.engine.send_now();
        Ok(())
    }

    /// `read_score(left, right)`: a new round score read off the spectator HUD.
    pub fn read_score(&self, left: i64, right: i64) {
        if !self.config.with(|c| get(c, "reader").get("scores").map_or(true, truthy)) {
            return;
        }
        self.log.info(format!("Round score read: {}-{}", left, right));
        let _ = self.set_rounds(&json!(left), &json!(right), false);
    }

    /// `_record_map(cfg, left, right)`: the map is over: its score into Maps
    /// played, a map to the winner's series score.
    fn record_map(&self, cfg: &Value, left: i64, right: i64) -> Result<(), PyErr> {
        let bo = best_of(cfg);
        let cur = mapbans::current(cfg, mapbans::fmt(&bo));
        let winner = if left > right { "left" } else { "right" };
        self.config.update(&json!({"game": {"recorded": true}})).map_err(|e| io_err(e, &self.config.path))?;
        if let Some(c) = &cur {
            *self.map_ended.lock() = c["n"].as_i64().map(|n| (n, scc_core::util::now()));
            self.config
                .set(&format!("map_bans.results.{}", c["n"]), json!({"left": left, "right": right, "winner": winner}))
                .map_err(PyErr::value)?;
        }
        let team = py::item(py::item(py::item(cfg, "match")?, winner)?, "wins").cloned().unwrap_or(Value::Null);
        let wins = int_or0(&team)?;
        let need = (py::to_int(&bo)? + 1).div_euclid(2);
        if wins < need {
            self.changed_match(&json!({ winner: {"wins": wins + 1} }))?;
        }
        let name = get(get(get(cfg, "match"), winner), "name");
        self.log.info(format!(
            "Map {} won by {}, {}-{}",
            cur.as_ref().map(|c| py_str(&c["n"])).unwrap_or_default(),
            if truthy(name) { py_str(name) } else { winner.to_string() },
            left,
            right
        ));
        Ok(())
    }

    /// `game_state(cfg)`: the map being played: its name and number, the
    /// round, each team's side, and the round score.
    pub fn game_state(&self, cfg: Option<&Value>) -> Result<Value, PyErr> {
        let own;
        let cfg = match cfg {
            Some(c) => c,
            None => {
                own = self.cfg();
                &own
            }
        };
        game_state(cfg)
    }

    // --- the players and their cams ----------------------------------------------

    /// `players()`: who's playing, for matching cams and stats: each side's
    /// roster players from the GFX Engine (their in-game names).
    pub fn players(&self) -> Vec<Value> {
        let roster = self.st.lock().roster.clone();
        let mut out = Vec::new();
        for side in SIDES {
            let members = roster.get(side).map(|r| get(r, "members")).and_then(Value::as_array).cloned().unwrap_or_default();
            for (i, mem) in members.iter().take(5).enumerate() {
                let ign = [get(mem, "ign"), get(mem, "name")].into_iter().find(|v| truthy(v)).cloned().unwrap_or(json!(""));
                if truthy(&ign) {
                    let also: Vec<Value> = [get(mem, "name")].into_iter().filter(|x| truthy(x)).cloned().collect();
                    out.push(json!({"team": side, "slot": i + 1, "name": ign, "also": also}));
                }
            }
        }
        out
    }

    /// `links()`: the cam links (VDO.Ninja etc.) typed on the Webcams page.
    pub fn links(&self) -> Vec<Value> {
        self.links_for(&self.players())
    }

    fn links_for(&self, players: &[Value]) -> Vec<Value> {
        let cc = self.config.key("cams");
        cam_links(get(&cc, "links"), players, get(&cc, "assign"), get(&cc, "hidden"))
    }

    fn spec_player<'a>(players: &'a [Value], spec: &str) -> Option<&'a Value> {
        players.iter().find(|p| {
            same_player(spec, &s_or(get(p, "name"))) || p["also"].as_array().is_some_and(|a| a.iter().any(|x| same_player(spec, &s_or(x))))
        })
    }

    /// `live_cam()`: whose cam is on air: the one picked by hand, else the
    /// spectated player's (as read off the spectator HUD); "" for none.
    pub fn live_cam(&self) -> Value {
        let players = self.players();
        let links = self.links_for(&players);
        self.live_cam_for(&players, &links)
    }

    fn live_cam_for(&self, players: &[Value], links: &[Value]) -> Value {
        let cc = self.config.key("cams");
        if truthy(get(&cc, "live")) {
            return cc["live"].clone();
        }
        let spec = self.hub.text("spec_name");
        if spec.is_empty() {
            return json!("");
        }
        let names: Vec<String> = links.iter().filter(|l| truthy(get(l, "link"))).map(|l| s_or(&l["riot_id"])).collect();
        let mut hit = names.iter().find(|n| n.to_lowercase() == spec.to_lowercase()).or_else(|| names.iter().find(|n| same_player(n, &spec))).cloned();
        if hit.is_none() {
            // (a roster player's name read: their in-game name's link)
            if let Some(p) = Self::spec_player(players, &spec) {
                let pn = s_or(&p["name"]);
                hit = names.iter().find(|n| same_player(n, &pn)).cloned();
            }
        }
        json!(hit.unwrap_or_default())
    }

    /// `live_side(links, live)`: the team ("left"/"right") of the player whose
    /// cam is on air, else of the spectated player (from the rosters); ""
    /// when it isn't known.
    pub fn live_side(&self, links: Option<&[Value]>, live: Option<&Value>) -> Value {
        let players = self.players();
        let own_links;
        let links = match links {
            Some(l) => l,
            None => {
                own_links = self.links_for(&players);
                &own_links
            }
        };
        let own_live;
        let live = match live {
            Some(l) => l,
            None => {
                own_live = self.live_cam_for(&players, links);
                &own_live
            }
        };
        if truthy(live) {
            if let Some(l) = links.iter().find(|l| l["riot_id"] == *live) {
                let team = get(&l["player"], "team");
                if truthy(team) {
                    return team.clone();
                }
            }
        }
        let spec = self.hub.text("spec_name");
        if !spec.is_empty() {
            if let Some(p) = Self::spec_player(&players, &spec) {
                return p["team"].clone();
            }
        }
        json!("")
    }

    fn take_roster(&self, reply: &Value) {
        let mut roster = Map::new();
        if let Some(sides) = reply.get("sides").and_then(|s| s.as_object()) {
            for (side, s) in sides {
                let o: Map<String, Value> = ["team", "found", "members"].iter().map(|k| (k.to_string(), get(s, k).clone())).collect();
                roster.insert(side.clone(), Value::Object(o));
            }
        }
        self.st.lock().roster = roster;
    }

    /// `refresh_roster()`: the two teams' rosters from the GFX Engine (for
    /// matching names).
    pub fn refresh_roster(&self) -> Map<String, Value> {
        if let Ok(reply) = self.engine.roster(None) {
            self.take_roster(&reply);
        }
        self.st.lock().roster.clone()
    }

    /// The rosters as the tests set them (`app.roster = {...}`).
    pub fn set_roster(&self, roster: Value) {
        self.st.lock().roster = roster.as_object().cloned().unwrap_or_default();
    }

    /// `rosters()`: each side's players' names (and their cam links' names).
    pub fn rosters(&self) -> Value {
        let players = self.players();
        let links = self.links_for(&players);
        let mut out = Map::new();
        for side in SIDES {
            let mut names: Vec<Value> = Vec::new();
            for p in players.iter().filter(|p| p["team"] == side) {
                names.push(p["name"].clone());
                names.extend(p["also"].as_array().cloned().unwrap_or_default());
            }
            for l in &links {
                if get(&l["player"], "team") == side {
                    names.push(l["riot_id"].clone());
                }
            }
            out.insert(side.into(), Value::Array(names));
        }
        Value::Object(out)
    }

    /// `fill_cam_names()`: the cam link rows' names from the GFX Engine's
    /// rosters (left team's five, then the right's), keeping every link
    /// typed so far.
    pub fn fill_cam_names(&self) -> Result<(), PyErr> {
        if self.engine.connected() {
            self.refresh_roster();
        }
        let names: Vec<Value> = self.players().into_iter().map(|p| p["name"].clone()).collect();
        if names.is_empty() {
            return Err(PyErr::value(
                "No team rosters from a GFX Engine yet: connect one (GFX Engine page), and add the players' in-game names in its Teams",
            ));
        }
        let cc = self.config.key("cams");
        let mut links: Vec<Value> = py_iter(get(&cc, "links"));
        let mut have: Vec<String> = links.iter().map(|l| s_or(get(l, "name")).to_lowercase()).collect();
        for n in names {
            let k = s_or(&n).to_lowercase();
            if !have.contains(&k) {
                links.push(json!({"name": n, "link": ""}));
                have.push(k);
            }
        }
        let links: Vec<Value> = links.into_iter().filter(|l| truthy(get(l, "name")) || truthy(get(l, "link"))).take(12).collect();
        self.config.set("cams.links", Value::Array(links)).map_err(PyErr::value)?;
        self.changed_config();
        Ok(())
    }

    // --- GFX Controller or Observer Client ---------------------------------------

    /// `set_role(role)`: "gfx" runs the HUD here; "observer" only shows the
    /// GFX PC's HUD over the game on this PC; None is the start screen.
    pub fn set_role(&self, role: &Value) -> Result<(), PyErr> {
        let r = match role {
            Value::Null => None,
            Value::String(s) if s == "gfx" || s == "observer" => Some(s.clone()),
            other => return Err(PyErr::value(format!("Unknown client: {}", py_str(other)))),
        };
        let ow = self.overlay_window.lock().clone();
        if r != self.role() {
            if let Some(w) = &ow {
                if w.is_open() {
                    w.close();
                }
            }
        }
        if let Some(w) = &ow {
            *w.url.lock() = None;
        }
        *self.role.lock() = r.clone();
        // (the GFX PC reads the game, not this one)
        self.scanner.set_paused(r.as_deref() == Some("observer"));
        if let Some(r) = r {
            self.log.info(format!("{} started", if r == "gfx" { "GFX Controller" } else { "Observer Client" }));
        }
        Ok(())
    }

    /// The operators' pictures (`ops`: web/ops/*.png, sorted).
    fn ops(&self) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(self.dirs.web.join("ops"))
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|f| f.ends_with(".png"))
                    .map(|f| stem_of(&f).to_string())
                    .collect()
            })
            .unwrap_or_default();
        out.sort();
        out
    }

    /// `info()`.
    pub fn info(&self) -> Result<Value, PyErr> {
        let cfg = self.cfg();
        let (port, https_port) = match &*self.server.lock() {
            Some(s) => (json!(s.port), s.https_port),
            None => (get(&cfg, "http_port").clone(), None),
        };
        let lan = if truthy(get(&cfg, "allow_network")) { Some(scc_core::util::lan_ip()) } else { None };
        let players = self.players();
        let links = self.links_for(&players);
        let live = self.live_cam_for(&players, &links);
        let ow = self.overlay_window.lock().clone();
        let board = self.board.lock().clone();
        Ok(json!({"config": cfg, "defaults": defaults(), "scanner": self.scanner.info(), "update": self.updater.info(),
            "game": game_state(&cfg)?, "links": links, "live_cam": live,
            "players": players, "stats": self.stats_view()?, "stats_status": self.stats.status(),
            "board": board.map(|b| b.info()).unwrap_or_else(|| json!({"status": "Off", "taken_at": 0})),
            "ops": self.ops(), "dissect": self.stats.exe().is_some(), "replay_folders": stats::replay_folders(),
            "https_port": https_port,
            "overlay_window": ow.map(|w| w.info()).unwrap_or_else(|| json!({"available": false})),
            "role": self.role(), "port": port,
            "lan_url": lan.as_ref().map(|l| format!("http://{}:{}", l, py_str(&port))),
            "lan_https_url": match (&lan, https_port) { (Some(l), Some(h)) => json!(format!("https://{}:{}", l, h)), _ => Value::Null },
            "data_dir": self.dirs.data.to_string_lossy(),
            "engine_connected": self.engine.connected(), "map_bans": self.art().panel(&cfg)}))
    }

    /// `map_bans_view(bo)`: what the map bans graphic shows.
    pub fn map_bans_view(&self, bo: Option<&str>) -> Value {
        let cfg = self.cfg();
        let bo = match bo.filter(|b| !b.is_empty()) {
            Some(b) => json!(b),
            None => best_of(&cfg),
        };
        self.art().view(&cfg, &bo, &primary_colour(&cfg), &secondary_colour(&cfg))
    }

    /// `look()`: what the overlay needs of the settings.
    pub fn look(&self) -> Result<Value, PyErr> {
        let cfg = self.cfg();
        let n = fmt_of(&cfg);
        let maps = mapbans::maps(&cfg, n);
        let art = self.art();
        let mut arts = Map::new();
        for m in &maps {
            if truthy(&m["map"]) {
                arts.insert(m["map"].as_str().map(String::from).unwrap_or_else(|| py_str(&m["map"])), json!(art.url_v(&m["map"])));
            }
        }
        let show_maps = py::item(&cfg, "overlay")?.get("maps").map_or(true, truthy);
        let kind = get(get(&cfg, "tournament_logo_kinds"), "topbar");
        let kind = if truthy(kind) { py_str(kind) } else { String::new() };
        Ok(json!({"match": py::item(&cfg, "match")?, "overlay": cfg["overlay"], "fonts": py::item(&cfg, "fonts")?,
            "sponsors": py::item(py::item(&cfg, "sponsors")?, "logos")?, "cams": py::item(py::item(&cfg, "cams")?, "enabled")?,
            "primary": primary_colour(&cfg), "secondary": secondary_colour(&cfg),
            "event": or_empty(get(&cfg, "event")), "timer_on": truthy(get(get(&cfg, "reader"), "timer_on")),
            "game": game_state(&cfg)?, "maps": if show_maps { Value::Array(maps) } else { json!([]) },
            "art": arts,
            "tournament_logo": enginelink::tournament_logo_of(get(&cfg, "map_bans"), &kind)}))
    }

    /// `stats_view()`: the stats, map by map and over the series, with each
    /// player's EPS, K/D, Entry, KOST, KPR and operators worked out; the MVP
    /// is the series' best EPS.
    pub fn stats_view(&self) -> Result<Value, PyErr> {
        let data = self.stats.get();
        let cfg = self.cfg();
        let bo = best_of(&cfg);
        let ms = mapbans::maps(&cfg, mapbans::fmt(&bo));
        let mut maps = Map::new();
        if let Some(o) = data["maps"].as_object() {
            for (k, m) in o {
                let mut m = m.clone();
                finish(&mut m)?;
                if !truthy(get(&m, "map")) {
                    let n = py::to_int(&json!(k))?;
                    m["map"] = ms.iter().rev().find(|x| x["n"].as_i64() == Some(n)).map_or(json!(""), |x| x["map"].clone());
                }
                maps.insert(k.clone(), m);
            }
        }
        let mut total = stats::series(&data)?;
        finish(&mut total)?;
        let mut best: Option<(i64, &str, usize)> = None;
        for side in SIDES {
            for (i, p) in total[side].as_array().unwrap().iter().enumerate() {
                if truthy(get(p, "name")) {
                    if let Some(e) = p["eps_value"].as_i64() {
                        if best.map_or(true, |b| e > b.0) {
                            best = Some((e, side, i));
                        }
                    }
                }
            }
        }
        total["mvp"] = match best {
            Some((_, side, i)) => json!({"side": side, "i": i}),
            None => Value::Null,
        };
        let mut scores = Map::new();
        for m in &ms {
            if m["done"] == true {
                scores.insert(py_str(&m["n"]), m["score"].clone());
            }
        }
        let secs = int_or(get(get(&cfg, "postgame"), "ops_secs"), 5)?;
        Ok(json!({"maps": maps, "series": total, "count": py::to_int(&bo)?, "scores": scores, "ops_secs": secs.max(1)}))
    }

    /// `summary_view()`: what the series summary board shows: the teams and
    /// series score, each map played with its score and winner, and the
    /// series' stats.
    pub fn summary_view(&self) -> Result<Value, PyErr> {
        let cfg = self.cfg();
        let mut v = self.stats_view()?;
        for side in SIDES {
            for p in v["series"][side].as_array_mut().unwrap() {
                let icons: Vec<Value> =
                    p["op_names"].as_array().cloned().unwrap_or_default().iter().map(|o| op_icon(&self.dirs, o)).filter(|i| !i.is_empty()).map(Value::from).collect();
                p["op_icons"] = Value::Array(icons);
            }
        }
        let art = self.art();
        let maps: Vec<Value> = mapbans::maps(&cfg, fmt_of(&cfg))
            .into_iter()
            .filter(|m| m["done"] == true)
            .map(|mut m| {
                m["art"] = json!(if truthy(&m["map"]) { art.url_v(&m["map"]) } else { String::new() });
                m
            })
            .collect();
        let mut teams = Map::new();
        for side in SIDES {
            let t = py::item(py::item(&cfg, "match")?, side)?;
            let o: Map<String, Value> = ["name", "tricode", "logo", "color", "wins"].iter().map(|k| (k.to_string(), or_empty(get(t, k)))).collect();
            teams.insert(side.into(), Value::Object(o));
        }
        Ok(json!({"teams": teams, "maps": maps, "series": v["series"], "ops_secs": v["ops_secs"], "event": or_empty(get(&cfg, "event")),
            "primary": primary_colour(&cfg), "secondary": secondary_colour(&cfg),
            "tournament_logo": enginelink::tournament_logo_of(get(&cfg, "map_bans"), "square")}))
    }

    /// `logos()`: the team logos to pick from: the bundled ones and those added here.
    pub fn logos(&self) -> Vec<String> {
        let mut found = Vec::new();
        for (folder, prefix) in [(self.dirs.web.join("assets").join("logos"), "assets/logos/"), (self.dirs.logos(), "logos/")] {
            let Ok(rd) = std::fs::read_dir(&folder) else { continue };
            let mut names: Vec<String> = rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            for n in names {
                let l = n.to_lowercase();
                if [".png", ".jpg", ".jpeg", ".webp", ".svg", ".gif"].iter().any(|e| l.ends_with(e)) {
                    found.push(format!("{}{}", prefix, n));
                }
            }
        }
        found
    }

    /// `add_logo(name, data_url)`: saves an uploaded logo; returns its path
    /// for the settings.
    pub fn add_logo(&self, name: &Value, data_url: &Value) -> Result<String, PyErr> {
        static R: OnceLock<Regex> = OnceLock::new();
        static S: OnceLock<Regex> = OnceLock::new();
        let r = R.get_or_init(|| Regex::new(r"(?s)\Adata:image/(png|jpeg|webp|svg\+xml);base64,(.+)\z").unwrap());
        let text = match data_url {
            Value::String(s) => s.clone(),
            v if !truthy(v) => String::new(),
            other => return Err(PyErr::type_(format!("expected string or bytes-like object, got '{}'", py::type_name(other)))),
        };
        let caps = r.captures(&text).ok_or_else(|| PyErr::value("send the logo as a PNG, JPG, WebP or SVG image"))?;
        let ext = match &caps[1] {
            "png" => ".png",
            "jpeg" => ".jpg",
            "webp" => ".webp",
            _ => ".svg",
        };
        let nm = match name {
            Value::String(s) if !s.is_empty() => s.clone(),
            v if !truthy(v) => "logo".into(),
            other => return Err(PyErr::type_(format!("expected str, bytes or os.PathLike object, not {}", py::type_name(other)))),
        };
        let s = S.get_or_init(|| Regex::new(r"[^A-Za-z0-9 _.-]+").unwrap());
        let stem = s.replace_all(stem_of(basename(&nm)), "").trim().to_string();
        let stem = if stem.is_empty() { "logo".to_string() } else { stem };
        let dir = self.dirs.logos();
        std::fs::create_dir_all(&dir).map_err(|e| io_err(e, &dir))?;
        let path = dir.join(format!("{stem}{ext}"));
        let blob = py::b64decode(&json!(&caps[2])).map_err(PyErr::value)?;
        std::fs::write(&path, blob).map_err(|e| io_err(e, &path))?;
        self.log.info(format!("Added the logo {stem}{ext}"));
        Ok(format!("logos/{stem}{ext}"))
    }

    // --- the GFX Engine -----------------------------------------------------------

    /// `stats_fields()`: the series' stats as the GFX Engine's fields ({} when
    /// there are none).
    pub fn stats_fields(&self) -> Result<Map<String, Value>, PyErr> {
        let view = self.stats_view()?;
        self.fields_of(&view["series"], &view)
    }

    /// The last map that ended, for the GFX Engine to save (see
    /// scc-gfxengine's gamelog.rs): its own stats, not the series' totals,
    /// and as its scoreboard is read after it.
    fn game_end(&self, cfg: &Value) -> Result<Option<Value>, PyErr> {
        let Some((n, at)) = *self.map_ended.lock() else { return Ok(None) };
        if self.scanner.demo() {
            return Ok(None);
        }
        let Some(map) = mapbans::maps(cfg, fmt_of(cfg)).into_iter().find(|m| m["n"].as_i64() == Some(n) && m["done"] == true) else { return Ok(None) };
        let result = get(get(get(cfg, "map_bans"), "results"), &n.to_string());
        let view = self.stats_view()?;
        let fields = match view["maps"].get(n.to_string()) {
            Some(m) => self.fields_of(m, &view)?,
            None => Map::new(),
        };
        let name = |s: &str| or_empty(get(get(get(cfg, "match"), s), "name"));
        Ok(Some(json!({"key": format!("{:.0}-{}", at, n), "at": at, "map": or_empty(&map["map"]), "mode": "", "winner": or_empty(get(result, "winner")),
                       "score": {"left": get(result, "left"), "right": get(result, "right")},
                       "teams": {"left": name("left"), "right": name("right")}, "fields": fields})))
    }

    /// Players' stats (one map's, or the series') as the GFX Engine's fields.
    fn fields_of(&self, total: &Value, view: &Value) -> Result<Map<String, Value>, PyErr> {
        let mut fields = Map::new();
        if !SIDES.iter().any(|s| total[*s].as_array().is_some_and(|a| a.iter().any(|p| truthy(get(p, "name"))))) {
            return Ok(fields);
        }
        fields.insert("postgame".into(), json!(1));
        fields.insert("stats_final".into(), json!(1));
        fields.insert("ops_secs".into(), view["ops_secs"].clone());
        if truthy(get(total, "mvp")) {
            fields.insert("mvp_side".into(), total["mvp"]["side"].clone());
            fields.insert("mvp_player".into(), json!(total["mvp"]["i"].as_i64().unwrap_or(0) + 1));
        }
        for side in SIDES {
            for (i, p) in total[side].as_array().unwrap().iter().take(5).enumerate() {
                let key = format!("{side}_p{}", i + 1);
                fields.insert(format!("{key}_ign"), p["name"].clone());
                for k in ["kills", "deaths", "assists", "entry_kills", "entry_deaths", "kost_rounds", "rounds", "plants", "score"] {
                    let v = get(p, k);
                    fields.insert(format!("{key}_{k}"), if truthy(v) { v.clone() } else { json!(0) });
                }
                let names = p["op_names"].as_array().cloned().unwrap_or_default();
                let mut joined = Vec::new();
                for n in &names {
                    match n {
                        Value::String(s) => joined.push(s.clone()),
                        other => return Err(PyErr::type_(format!("sequence item {}: expected str instance, {} found", joined.len(), py::type_name(other)))),
                    }
                }
                fields.insert(format!("{key}_eps"), p["eps_value"].clone());
                fields.insert(format!("{key}_kd"), p["kd"].clone());
                fields.insert(format!("{key}_entry"), p["entry_text"].clone());
                fields.insert(format!("{key}_kost"), p["kost"].clone());
                fields.insert(format!("{key}_kpr"), p["kpr"].clone());
                fields.insert(format!("{key}_ops"), json!(joined.join(", ")));
                fields.insert(format!("{key}_op1"), json!(names.first().map(|n| op_icon(&self.dirs, n)).unwrap_or_default()));
                fields.insert(format!("{key}_op2"), json!(names.get(1).map(|n| op_icon(&self.dirs, n)).unwrap_or_default()));
            }
        }
        Ok(fields)
    }

    /// `_engine_snapshot()`: what the GFX Engine gets: the match, the map
    /// being played and the post-game stats as flat fields, and the series.
    pub fn engine_snapshot(&self) -> Result<Value, PyErr> {
        let cfg = self.cfg();
        let m = py::item(&cfg, "match")?;
        let mut fields = Map::new();
        for side in SIDES {
            let t = py::item(m, side)?;
            fields.insert(format!("{side}_name"), or_empty(get(t, "name")));
            fields.insert(format!("{side}_short"), or_empty(get(t, "tricode")));
            fields.insert(format!("{side}_wins"), json!(int_or0(get(t, "wins"))?));
            fields.insert(format!("{side}_logo"), or_empty(get(t, "logo")));
            fields.insert(format!("{side}_color"), or_empty(get(t, "color")));
        }
        fields.insert("best_of".into(), json!(int_or0(get(m, "best_of"))?));
        let g = game_state(&cfg)?;
        fields.insert("left_rounds".into(), g["left"].clone());
        fields.insert("right_rounds".into(), g["right"].clone());
        fields.insert("round".into(), g["round"].clone());
        fields.insert("left_side".into(), g["left_side"].clone());
        fields.insert("right_side".into(), g["right_side"].clone());
        fields.insert("overtime".into(), if g["overtime"] == true { json!(1) } else { json!("") });
        fields.insert("map".into(), g["map"].clone());
        fields.insert("map_number".into(), g["map_n"].clone());
        fields.insert("timer".into(), json!(self.hub.text("timer")));
        fields.insert("spectated_name".into(), json!(self.hub.text("spec_name")));
        fields.insert("event".into(), or_empty(get(&cfg, "event")));
        fields.extend(self.stats_fields()?);
        let mut series = Map::new();
        for side in SIDES {
            let t = py::item(m, side)?;
            series.insert(
                side.into(),
                json!({"name": or_empty(get(t, "name")), "short": or_empty(get(t, "tricode")),
                       "score": int_or0(get(t, "wins"))?, "color": or_empty(get(t, "color"))}),
            );
        }
        series.insert("best_of".into(), json!(int_or0(get(m, "best_of"))?));
        let port = match &*self.server.lock() {
            Some(s) => json!(s.port),
            None => get(&cfg, "http_port").clone(),
        };
        let follow = py::item(&cfg, "global")?.get("follow").map_or(true, truthy);
        let url = self.engine.url();
        if follow && self.st.lock().synced.as_deref() != Some(url.as_str()) {
            // (following: the engine's series first, so connecting doesn't overwrite it with the HUD's)
            series = Map::new();
        }
        let end = self.game_end(&cfg)?;
        let mut out = json!({"fields": fields, "series": series,
            "hud": {"port": port, "network": truthy(get(&cfg, "allow_network")),
                // The top bar and the map bans board: added to the engine's graphics (Game HUD)
                "graphics": [{"id": "r6-top-bar", "name": "R6 top bar", "path": "/overlay", "kind": "overlay"},
                             {"id": "map-bans", "name": "Map bans", "path": "/map-bans",
                              "kind": "board", "backdrop": true},
                             {"id": "series-summary", "name": "Series summary", "path": "/series-summary",
                              "kind": "board", "backdrop": true}]}});
        if let Some(end) = end {
            out["game_end"] = end;
        }
        Ok(out)
    }

    /// `_engine_apply_global(g, fetch, force)`: the GFX Engine's Global
    /// information into the HUD: the teams' names, short names, colours,
    /// logos and series scores, how many it's best of, the primary and
    /// secondary colours, the tournament logo and the sponsors. force: logos
    /// fetched again even when unchanged. Returns a short summary of what
    /// changed ("" for nothing).
    pub fn engine_apply_global(&self, g: &Value, fetch: &enginelink::Fetch, force: bool) -> Result<String, PyErr> {
        let cfg = self.cfg();
        let logos = self.dirs.logos();
        let m = py::item(&cfg, "match")?;
        let mut changes = Map::new();
        let mut done: Vec<String> = Vec::new();
        for side in SIDES {
            let t = g.get(side).filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
            let have = py::item(m, side)?;
            let mut team = Map::new();
            for (ours, theirs) in [("name", "name"), ("tricode", "short"), ("color", "color")] {
                let value: String = s_or(get(&t, theirs)).chars().take(if ours == "tricode" { 6 } else { 60 }).collect();
                if !value.is_empty() && have.get(ours) != Some(&json!(value)) {
                    team.insert(ours.into(), json!(value));
                }
            }
            if t.get("score").is_some() {
                let score = int_or0(get(&t, "score"))?;
                if score != int_or0(get(have, "wins"))? {
                    team.insert("wins".into(), json!(score));
                }
            }
            let url = get(&t, "logo_url");
            let url_s = s_or(url);
            let ukey = format!("{side}_logo_url");
            let applied_url = self.st.lock().applied.get(&ukey).cloned().unwrap_or(Value::Null);
            if !url_s.is_empty() && (force || *url != applied_url) {
                let label = [get(&t, "short"), get(&t, "name")].into_iter().find(|v| truthy(v)).map(py_str).unwrap_or_else(|| side.into());
                let r = fetch(&url_s).and_then(|blob| {
                    enginelink::save_logo_bytes(&logos, &format!("engine-{label}"), &blob).map_err(|e| enginelink::py_oserror(&e))
                });
                match r {
                    Ok(name) => {
                        self.st.lock().applied.insert(ukey, url.clone());
                        let rel = format!("logos/{name}");
                        if have.get("logo") != Some(&json!(rel)) {
                            team.insert("logo".into(), json!(rel));
                        }
                    }
                    Err(e) => self.log.warn(format!("Couldn't fetch the {side} logo from the GFX Engine: {e}")),
                }
            } else if url_s.is_empty() && truthy(get(&t, "name")) && truthy(get(have, "logo")) && (truthy(&applied_url) || team.contains_key("name")) {
                team.insert("logo".into(), json!("")); // (the engine's team has no logo)
                self.st.lock().applied.insert(ukey, json!(""));
            }
            if !team.is_empty() {
                let parts: Vec<String> =
                    team.iter().map(|(k, v)| if k == "name" || k == "wins" { format!("{} {}", k, py_str(v)) } else { k.clone() }).collect();
                done.push(format!("{}: {}", side, parts.join(", ")));
                changes.insert(side.into(), Value::Object(team));
            }
        }
        if truthy(get(g, "best_of")) {
            let bo = py::to_int(&g["best_of"])?;
            if bo != py::to_int(py::item(m, "best_of")?)? {
                changes.insert("best_of".into(), json!(bo));
                done.push(format!("best of {bo}"));
            }
        }
        // (the event text in the top bar is typed on Match & Teams only: never Global's)
        static ACC: OnceLock<Regex> = OnceLock::new();
        let acc = ACC.get_or_init(|| Regex::new(r"\A#[0-9a-f]{6}\z").unwrap());
        for (key, ours) in [("accent", "global_accent"), ("accent2", "global_accent2")] {
            let c = s_or(get(g, key)).to_lowercase();
            let have = s_or(get(get(&cfg, "overlay"), ours)).to_lowercase();
            if acc.is_match(&c) && c != have {
                self.config.set(&format!("overlay.{ours}"), json!(c)).map_err(PyErr::value)?;
                done.push(format!("{} colour {}", if key == "accent" { "primary" } else { "secondary" }, c));
            }
        }
        // The tournament logo: the top bar's left end, and the map bans board's.
        let log = self.log.clone();
        let lg = move |msg: &str, level: &str| {
            log.log(msg, level);
        };
        let mb = get(&cfg, "map_bans");
        let mb = if truthy(mb) { mb.clone() } else { json!({}) };
        let tl = {
            let mut applied = self.st.lock().applied.clone();
            let tl = enginelink::take_tournament_logos(g, fetch, &logos, &mut applied, &mb, force, Some(&lg));
            self.st.lock().applied = applied;
            tl
        };
        for (k, v) in &tl {
            self.config.set(&format!("map_bans.{k}"), v.clone()).map_err(PyErr::value)?;
        }
        if !tl.is_empty() {
            done.push("tournament logo".into());
        }
        let sponsors: Vec<Value> = py_iter(get(g, "sponsors")).into_iter().filter(|sp| truthy(get(sp, "logo_url"))).collect();
        let key = dumps(&Value::Array(sponsors.iter().map(|sp| json!([sp["logo_url"], get(sp, "secs")])).collect()));
        let applied_key = self.st.lock().applied.get("sponsors").cloned().unwrap_or(Value::Null);
        if force || applied_key != json!(key) {
            let mut list = Vec::new();
            for (i, sp) in sponsors.iter().enumerate() {
                let lurl = py_str(&sp["logo_url"]);
                let unq = scc_core::util::unquote(lurl.split('?').next().unwrap_or(""));
                let base = stem_of(basename(&unq)).to_string();
                let r = fetch(&lurl).and_then(|blob| {
                    let name = enginelink::save_logo_bytes(&logos, &format!("sponsor-{}-{}", i + 1, base), &blob).map_err(|e| enginelink::py_oserror(&e))?;
                    let secs_v = get(sp, "secs");
                    let secs = if truthy(secs_v) { py::to_float(secs_v).map_err(|e| e.to_string())? } else { 10.0 };
                    if !secs.is_finite() {
                        return Err(if secs.is_nan() { "cannot convert float NaN to integer".to_string() } else { "cannot convert float infinity to integer".to_string() });
                    }
                    Ok(json!({"src": format!("logos/{name}"), "secs": (secs.trunc() as i64).max(2)}))
                });
                match r {
                    Ok(v) => list.push(v),
                    Err(e) => self.log.warn(format!("Couldn't fetch the sponsor {base} from the GFX Engine: {e}")),
                }
            }
            self.st.lock().applied.insert("sponsors".into(), json!(key));
            if Value::Array(list.clone()) != cfg["sponsors"]["logos"] {
                let n = list.len();
                self.config.set("sponsors.logos", Value::Array(list)).map_err(PyErr::value)?;
                done.push(format!("{} sponsor{}", n, if n != 1 { "s" } else { "" }));
            }
        }
        let any_changes = !changes.is_empty();
        if any_changes {
            self.config.update(&json!({"match": changes})).map_err(|e| io_err(e, &self.config.path))?;
        }
        self.st.lock().synced = Some(self.engine.url());
        if any_changes || !done.is_empty() {
            self.changed_config();
        }
        if force && done.is_empty() {
            if !SIDES.iter().any(|s| truthy(get(get(g, s), "name"))) {
                return Err(PyErr::value("The engine's Global configuration has no team names or logos yet"));
            }
            return Ok("already up to date".into());
        }
        Ok(done.join(", "))
    }

    /// `_follow()`: while connected and following: the engine's Global
    /// information is checked every few seconds and taken in when it
    /// changes; the rosters (for matching names) every 10 seconds.
    pub fn follow(&self) {
        let mut roster_at = 0.0;
        while !self.stop_ev.wait(1.5) {
            let url = self.engine.url();
            if !(self.engine.connected() && !url.is_empty()) {
                continue;
            }
            if now() - roster_at > 10.0 {
                roster_at = now();
                self.refresh_roster();
            }
            let follow = self.config.with(|c| get(c, "global").get("follow").map_or(true, truthy));
            if !follow || now() - self.st.lock().local_change < 4.0 {
                continue;
            }
            let fetch = |u: &str| enginelink::http_get(u, 10.0).map_err(|e| e.to_string());
            let r = enginelink::http_get(&format!("{}/api/global", url), 5.0).map_err(|e| e.to_string()).and_then(|body| {
                let text = String::from_utf8_lossy(&body);
                let v = scc_core::pyjson::loads(&text).map_err(|e| e.to_string())?;
                let g = enginelink::for_hud(v.get("global").filter(|x| truthy(x)).unwrap_or(&json!({})));
                self.engine_apply_global(&g, &fetch, false).map_err(|e| e.to_string())
            });
            // (the engine's away: the link's status says so)
            if let Ok(summary) = r {
                if !summary.is_empty() {
                    self.log.info(format!("From {}'s Global information: {}", self.engine.name(), summary));
                }
            }
        }
    }

    pub fn start_following(self: &Arc<Self>) {
        let me = self.clone();
        let _ = std::thread::Builder::new().name("follow-global".into()).spawn(move || me.follow());
    }

    /// `frame_jpeg(width)`.
    pub fn frame_jpeg(&self, width: i64) -> Option<Result<Vec<u8>, String>> {
        let frame = self.scanner.frame()?;
        let h = (width * 9).div_euclid(16);
        if width <= 0 || h <= 0 {
            return Some(Err("height and width must be > 0".into()));
        }
        let img = frame.resize(width as usize, h as usize, scc_valreader::pil::Filter::Bilinear);
        let mut out = Vec::new();
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80);
        let rgb = img.rgb_pixels();
        Some(enc.write_image(&rgb, img.width as u32, img.height as u32, image::ExtendedColorType::Rgb8).map(|_| out).map_err(|e| e.to_string()))
    }

    /// `pixel(x, y)`.
    pub fn pixel(&self, x: i64, y: i64) -> Value {
        let rgb = self.scanner.frame().and_then(|f| crate::detect::pixel(&f, x as f64, y as f64));
        json!({"x": x, "y": y, "hex": rgb.map(crate::detect::rgb_hex)})
    }
}

/// `stats_view`'s `finish(rows)`: each player's numbers worked out.
fn finish(rows: &mut Value) -> Result<(), PyErr> {
    for side in SIDES {
        let Some(list) = rows.get_mut(side).and_then(Value::as_array_mut) else { continue };
        for p in list.iter_mut() {
            let eps_v = get(p, "eps");
            let typed = !(eps_v.is_null() || eps_v == "");
            let value = if truthy(get(p, "rounds")) || typed { json!(stats::eps(p)) } else { json!("") };
            let mut names = Vec::new();
            for o in py_iter(get(p, "ops")) {
                names.push(match o {
                    Value::Array(a) => a.first().cloned().ok_or_else(|| PyErr::new("IndexError", "list index out of range"))?,
                    other => other,
                });
            }
            let (kd, en, ko, kp) = (stats::kd(p), stats::entry(p), stats::kost(p), stats::kpr(p));
            let o = p.as_object_mut().unwrap();
            o.insert("kd".into(), json!(kd));
            o.insert("entry_text".into(), json!(en));
            o.insert("kost".into(), json!(ko));
            o.insert("kpr".into(), json!(kp));
            o.insert("eps_value".into(), value);
            o.insert("eps_typed".into(), json!(typed));
            o.insert("op_names".into(), Value::Array(names));
        }
    }
    Ok(())
}

/// `game_state(cfg)` on settings.
pub fn game_state(cfg: &Value) -> Result<Value, PyErr> {
    let g = py::item(cfg, "game")?;
    let cur = mapbans::current(cfg, fmt_of(cfg));
    let empty = json!({});
    let curv = cur.as_ref().unwrap_or(&empty);
    let start = get(curv, "start");
    let left_start = [get(start, "left"), get(g, "left_side")].into_iter().find(|v| truthy(v)).cloned().unwrap_or(json!("attack"));
    let (gl, gr) = (py::item(g, "left")?, py::item(g, "right")?);
    let ls = left_start.as_str().unwrap_or("");
    let ot = get(g, "ot_left_side").as_str().unwrap_or("");
    let left_side = reader::sides(ls, gl, gr, get(g, "swap_after"), get(g, "win"), ot)?;
    let played = py::to_int(gl)? + py::to_int(gr)?;
    let win = int_or(get(g, "win"), reader::WIN)?;
    let ot_on = played >= 2 * (win - 1);
    let map = [get(g, "map"), get(curv, "map")].into_iter().find(|v| truthy(v)).cloned().unwrap_or(json!(""));
    let map_n = if truthy(get(curv, "n")) { curv["n"].clone() } else { json!(0) };
    Ok(json!({"left": py::to_int(gl)?, "right": py::to_int(gr)?, "round": played + 1, "overtime": ot_on,
        "left_side": left_side, "right_side": reader::other(left_side), "left_start": left_start,
        "map": map, "map_n": map_n, "over": reader::map_over(gl, gr, get(g, "win"))?,
        "planted": truthy(get(g, "planted"))}))
}
