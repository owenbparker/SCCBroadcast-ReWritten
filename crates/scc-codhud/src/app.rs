//! Port of apps/codhud/codhud/app.py (`HudApp` and the helpers beside it):
//! the running app: the scanner reading the game, the player cams, the link
//! to the GFX Engine, the players and their roster links, the post-game
//! stats and game flow sent on, map picks & bans. The web server
//! (`make_handler`, `Server`, `TlsServer`, `start`) is in [`crate::server`].

use crate::cams::{cam_links, Hub as CamHub};
use crate::config::{defaults, Config, Dirs};
use crate::mapbans::Art;
use crate::names::same_player;
use crate::overlay_window::OverlayWindow;
use crate::postgame;
use crate::py::{self, PyErr};
use crate::scanner::{Hub, Scanner};
use parking_lot::Mutex;
use regex::Regex;
use scc_core::log::Log;
use scc_core::pyjson::{dumps, py_str, truthy};
use scc_core::util::{get, now};
use scc_hudbuilder::app::HudBuilderApp;
use scc_shared::enginelink::{self, EngineLink, Event, Options};
use scc_shared::remoteaccess::{self, WatchStop};
use scc_shared::updater::Updater;
use scc_valreader::pil::Image;
use serde_json::{json, Map, Value};
use std::sync::{Arc, OnceLock, Weak};

pub const SOURCE: &str = "CoD HUD";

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
    /// the desktop app's "Show HUD on screen" window
    pub overlay_window: Mutex<Option<Arc<OverlayWindow>>>,
    /// "gfx", "observer" (shows the GFX PC's HUD over the game) or None (the start screen)
    pub role: Mutex<Option<String>>,
    /// player webcams (SCC Player Cam, Call of Duty mode)
    pub cams: CamHub,
    pub updater: Updater,
    pub server: Mutex<Option<crate::server::Servers>>,
    /// Custom design: HUD Builder, built in
    pub builder: Mutex<Option<Arc<HudBuilderApp>>>,
    pub engine: Arc<EngineLink>,
    pub st: Mutex<AppState>,
    pub stop_ev: Event,
    pub browser_watch: Mutex<Option<WatchStop>>,
}

/// `primary_colour(cfg)`: the HUD's primary colour (the name plates' green
/// by default): the GFX Engine's Global primary colour when set to follow it.
pub fn primary_colour(cfg: &Value) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r"\A#[0-9a-fA-F]{6}\z").unwrap());
    let o = get(cfg, "overlay");
    let ga = get(o, "global_accent");
    if truthy(get(o, "global_colour")) {
        if let Some(a) = ga.as_str().filter(|a| r.is_match(a)) {
            return a.to_uppercase();
        }
    }
    let c = get(o, "colour");
    match c.as_str().filter(|c| r.is_match(c)) {
        Some(c) => c.to_uppercase(),
        None => defaults()["overlay"]["colour"].as_str().unwrap_or("").to_string(),
    }
}

/// `ign_key(v)`: an in-game ID as the GFX Engine matches it (its teams.ign_key).
pub fn ign_key(v: &Value) -> String {
    let s = if truthy(v) { py_str(v) } else { String::new() };
    s.split('#').next().unwrap_or("").trim().to_lowercase()
}

fn ign_key_s(s: &str) -> String {
    s.split('#').next().unwrap_or("").trim().to_lowercase()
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
    if truthy(v) {
        py::to_int(v)
    } else {
        Ok(0)
    }
}

/// Python iterates a list's items, a str's characters, a dict's keys.
pub fn py_iter(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::String(s) => s.chars().map(|c| Value::String(c.to_string())).collect(),
        Value::Object(o) => o.keys().map(|k| Value::String(k.clone())).collect(),
        _ => vec![],
    }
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

/// The OS error of a failed write, as Python's `str(e)`.
fn io_err(e: std::io::Error, path: &std::path::Path) -> PyErr {
    py::oserror(&e, path)
}

impl HudApp {
    /// `HudApp(config, demo)`.
    pub fn new(config: Config, dirs: Dirs, demo: bool) -> Arc<HudApp> {
        let config = Arc::new(config);
        let log = scc_core::log::get(crate::config::FOLDER);
        let hub = Arc::new(Hub::new());
        let scanner = Scanner::new(config.clone(), hub.clone(), demo, dirs.clone(), log.clone());
        Self::build(config, dirs, log, hub, scanner)
    }

    /// With a scanner of the caller's (tests: stubbed text recognition).
    pub fn build(config: Arc<Config>, dirs: Dirs, log: Arc<Log>, hub: Arc<Hub>, scanner: Arc<Scanner>) -> Arc<HudApp> {
        let app = Arc::new_cyclic(|me: &Weak<HudApp>| {
            let (w_snap, w_apply) = (me.clone(), me.clone());
            let (c_load, c_save) = (config.clone(), config.clone());
            let opts = Options {
                source: SOURCE.into(),
                game: "cod".into(),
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
                overlay_window: Mutex::new(None),
                role: Mutex::new(None),
                cams: CamHub::new(log.clone()),
                server: Mutex::new(None),
                builder: Mutex::new(None),
                engine: EngineLink::start(opts),
                st: Mutex::new(AppState::default()),
                stop_ev: Event::default(),
                browser_watch: Mutex::new(None),
                config,
                dirs,
                log,
                hub,
                scanner,
            }
        });
        // (the post-game stats go at once, and the game flow as it changes)
        let e = app.engine.clone();
        *app.scanner.postgame.on_read.lock() = Some(Box::new(move || e.send_now()));
        let e = app.engine.clone();
        *app.scanner.gameflow.on_change.lock() = Some(Box::new(move || e.send_now()));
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
            None => scc_core::util::int(&self.config.key("http_port"), 8780) as u16,
        }
    }

    pub fn role(&self) -> Option<String> {
        self.role.lock().clone()
    }

    /// `_builder_snapshot()`: what Custom design reads: what the GFX Engine
    /// gets, with the teams' logos.
    pub fn builder_snapshot(&self) -> Result<Value, PyErr> {
        let mut snap = self.engine_snapshot()?;
        let cfg = self.cfg();
        let mut series = snap.get("series").filter(|v| truthy(v)).and_then(|v| v.as_object().cloned()).unwrap_or_default();
        for side in ["left", "right"] {
            let team = match cfg.get(side) {
                Some(t) if t.is_object() => t.clone(),
                _ => {
                    let t = get(get(&cfg, "match"), side);
                    if truthy(t) {
                        t.clone()
                    } else {
                        json!({})
                    }
                }
            };
            let short = [get(&team, "tricode"), get(&team, "short")].into_iter().find(|v| truthy(v)).cloned().unwrap_or(json!(""));
            let score = if truthy(get(&team, "wins")) { team["wins"].clone() } else { json!(0) };
            let mut own = Map::new();
            own.insert("name".into(), or_empty(get(&team, "name")));
            own.insert("short".into(), short);
            own.insert("score".into(), score);
            own.insert("color".into(), or_empty(get(&team, "color")));
            own.insert("logo".into(), or_empty(get(&team, "logo")));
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
            let b = get(get(&cfg, "match"), "best_of");
            let b = if truthy(b) {
                b.clone()
            } else if truthy(get(&cfg, "best_of")) {
                cfg["best_of"].clone()
            } else {
                json!(3)
            };
            series.insert("best_of".into(), b);
        }
        let o = snap.as_object_mut().unwrap();
        o.insert("series".into(), Value::Object(series));
        for k in ["event", "stage"] {
            if !o.contains_key(k) {
                o.insert(k.into(), or_empty(get(&cfg, k)));
            }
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

    // --- the match -----------------------------------------------------------

    /// `changed_match(changes)`: the match changed here (wins, a name...): it
    /// goes to the engine at once, and the engine's Global information doesn't
    /// undo it meanwhile.
    pub fn changed_match(&self, changes: &Value) -> Result<(), PyErr> {
        self.st.lock().local_change = now();
        self.config.update(&json!({"match": changes})).map_err(|e| io_err(e, &self.config.path))?;
        self.changed_config();
        self.engine.send_now();
        Ok(())
    }

    /// `swap_sides()`: the teams change sides: their names, short names,
    /// logos, colours and series scores. In the GFX Engine's Global
    /// information too, when it's connected.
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
        // Map bans: Team A and the maps' scores stay with their teams.
        let mb = get(&cfg, "map_bans");
        let flip = |s: &Value| match s.as_str() {
            Some("left") => Some("right"),
            Some("right") => Some("left"),
            _ => None,
        };
        let mut results = Map::new();
        if let Some(rs) = get(mb, "results").as_object() {
            for (k, r) in rs {
                let mut r = match r {
                    Value::Object(o) => o.clone(),
                    Value::Null => Map::new(),
                    other if !truthy(other) => Map::new(),
                    other => return Err(PyErr::type_(format!("'{}' object is not iterable", py::type_name(other)))),
                };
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

    // --- the players ---------------------------------------------------------

    /// `players()`: the 8 players on the scoreboards: [{"team", "slot", "name"
    /// (as read), "linked": the roster player it's linked to, or None,
    /// "also": that player's names}].
    pub fn players(&self) -> Vec<Value> {
        let state = self.hub.state();
        let names: Vec<Value> = match state.get("names") {
            Some(Value::Array(a)) if !a.is_empty() => a.clone(),
            _ => vec![json!(""); 8],
        };
        let roster = self.st.lock().roster.clone();
        names
            .iter()
            .take(8)
            .enumerate()
            .map(|(i, name)| {
                let side = if i < 4 { "left" } else { "right" };
                let linked = linked_in(&roster, side, name);
                let also: Vec<Value> = match &linked {
                    Some(l) => [get(l, "name"), get(l, "ign")].into_iter().filter(|x| truthy(x)).cloned().collect(),
                    None => vec![],
                };
                json!({"team": side, "slot": i % 4 + 1, "name": name, "linked": linked, "also": also})
            })
            .collect()
    }

    /// `linked(side, name)`: the roster player of the side's team with that
    /// in-game name, or None.
    pub fn linked(&self, side: &str, name: &Value) -> Option<Value> {
        let roster = self.st.lock().roster.clone();
        linked_in(&roster, side, name)
    }

    // --- the post-game stats -------------------------------------------------

    /// `read_screenshot(data_url)`: a screenshot of the end-of-game scoreboard
    /// (a data: URL) read into the post-game stats.
    pub fn read_screenshot(&self, data_url: &Value) -> Result<(), PyErr> {
        static R: OnceLock<Regex> = OnceLock::new();
        let r = R.get_or_init(|| Regex::new(r"(?s)\Adata:image/[\w.+-]+;base64,(.+)\z").unwrap());
        let text = match data_url {
            Value::String(s) => s.clone(),
            v if !truthy(v) => String::new(),
            other => return Err(PyErr::type_(format!("expected string or bytes-like object, got '{}'", py::type_name(other)))),
        };
        let caps = r.captures(&text).ok_or_else(|| PyErr::value("send the screenshot as a picture (PNG or JPG)"))?;
        let blob = py::b64decode(&json!(&caps[1])).map_err(PyErr::value)?;
        let frame = postgame::load_picture(&blob)?;
        self.read_postgame(&frame, "a screenshot")
    }

    /// `read_postgame(frame, source)`.
    pub fn read_postgame(&self, frame: &Image, source: &str) -> Result<(), PyErr> {
        let names = &self.scanner.names;
        let ocr = names.ocr();
        let got = postgame::read(frame, ocr.as_deref())?.ok_or_else(|| PyErr::value("no end-of-game scoreboard found in that picture"))?;
        let cfg = self.cfg();
        let (live, _) = names.names();
        let sided = postgame::assign(&got, py::item(&cfg, "match")?, &live);
        self.scanner.postgame.take(sided, source, 1, 0);
        Ok(())
    }

    /// `clear_postgame()`: no post-game stats: here, and on the GFX Engine.
    pub fn clear_postgame(&self) {
        self.scanner.postgame.clear();
        let url = self.engine.url();
        if self.engine.connected() && !url.is_empty() {
            if let Err(e) = enginelink::http_post(&format!("{}/api/stats/clear", url), &json!({}), 5.0, "") {
                self.log.warn(format!("Couldn't clear the stats on the GFX Engine: {}", e.reason()));
            }
        }
        self.engine.send_now();
    }

    /// `clear_gameflow()`: no game flow: here, and on the GFX Engine.
    pub fn clear_gameflow(&self) {
        self.scanner.gameflow.clear();
        let url = self.engine.url();
        if self.engine.connected() && !url.is_empty() {
            if let Err(e) = enginelink::http_post(&format!("{}/api/gameflow/clear", url), &json!({}), 5.0, &self.engine.key()) {
                self.log.warn(format!("Couldn't clear the game flow on the GFX Engine: {}", e.reason()));
            }
        }
        self.engine.send_now();
    }

    /// `postgame_fields()`: the post-game stats as the GFX Engine's fields ({}
    /// when there are none, or the next game has started).
    pub fn postgame_fields(&self) -> Map<String, Value> {
        let mut fields = Map::new();
        let Some(result) = self.scanner.postgame.result() else { return fields };
        if result.is_empty() || result.get("stale").is_some_and(truthy) {
            return fields;
        }
        let roster = self.st.lock().roster.clone();
        fields.insert("postgame".into(), json!(1));
        fields.insert("stats_final".into(), json!(1));
        for side in ["left", "right"] {
            let team = result.get(side).cloned().unwrap_or(Value::Null);
            fields.insert(format!("{side}_game_name"), get(&team, "name").clone());
            let players: &[Value] = team.get("players").and_then(|p| p.as_array()).map(|a| a.as_slice()).unwrap_or(&[]);
            for n in 1..=5usize {
                let empty = json!({});
                let p = players.get(n - 1).unwrap_or(&empty);
                let key = format!("{side}_p{n}");
                let pname = get(p, "name");
                fields.insert(format!("{key}_ign"), or_empty(pname));
                let linked_name = linked_in(&roster, side, pname).map(|l| get(&l, "name").clone()).filter(truthy);
                fields.insert(format!("{key}_name"), linked_name.unwrap_or_else(|| or_empty(pname)));
                for stat in postgame::STATS {
                    let v = get(p, stat);
                    fields.insert(format!("{key}_{stat}"), if v.is_null() { json!("") } else { v.clone() });
                }
            }
        }
        fields
    }

    /// `publishers()`: the Player Cams connected, each marked "hidden" when
    /// hidden on the Webcams page.
    pub fn publishers(&self) -> Vec<Value> {
        self.publishers_for(&self.players())
    }

    fn publishers_for(&self, players: &[Value]) -> Vec<Value> {
        let cfg = self.cfg();
        let cc = get(&cfg, "cams");
        let hidden: Vec<String> = py_iter(get(cc, "hidden")).iter().map(|h| py_str(h).to_lowercase()).collect();
        let mut pubs = self.cams.publishers(players, get(cc, "assign"));
        for p in pubs.iter_mut() {
            let rid = get(p, "riot_id");
            let rid = if truthy(rid) { py_str(rid).to_lowercase() } else { String::new() };
            p["hidden"] = json!(hidden.contains(&rid));
        }
        pubs
    }

    /// `cam_names()`: the players' in-game names Player Cam lists for a
    /// player to tap their own: each team's roster in-game names, then any
    /// other name read off the scoreboard. [{"name", "team"}].
    pub fn cam_names(&self) -> Vec<Value> {
        let cfg = self.cfg();
        let m = get(&cfg, "match");
        let mut out: Vec<Value> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        let mut add = |name: &Value, side: &str| {
            let name = if truthy(name) { py_str(name) } else { String::new() };
            let name = name.trim();
            let k = ign_key_s(name);
            if !name.is_empty() && !seen.contains(&k) {
                seen.push(k);
                let tn = get(get(m, side), "name");
                out.push(json!({"name": name, "team": if truthy(tn) { tn.clone() } else { json!(side) }}));
            }
        };
        let roster = self.st.lock().roster.clone();
        for side in ["left", "right"] {
            if let Some(Value::Array(members)) = roster.get(side).map(|r| get(r, "members")) {
                for mm in members {
                    add(get(mm, "ign"), side);
                }
            }
        }
        for p in self.players() {
            let team = py_str(&p["team"]);
            add(&p["name"], &team);
        }
        out.truncate(24);
        out
    }

    /// `links(players)`: the cam links (VDO.Ninja etc.) typed on the Webcams
    /// page, matched to players.
    pub fn links(&self, players: Option<&[Value]>) -> Vec<Value> {
        let cfg = self.cfg();
        let cc = get(&cfg, "cams");
        let own;
        let players = match players {
            Some(p) => p,
            None => {
                own = self.players();
                &own
            }
        };
        cam_links(get(cc, "links"), players, get(cc, "assign"), get(cc, "hidden"))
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
    /// linking in-game names).
    pub fn refresh_roster(&self) -> Map<String, Value> {
        if let Ok(reply) = self.engine.roster(None) {
            self.take_roster(&reply);
        }
        self.st.lock().roster.clone()
    }

    /// `player_links(link)`: for the Players page ("Save IGN to player"): each
    /// side's team and roster, and the in-game names read, each with the
    /// roster player it's linked to.
    pub fn player_links(&self, link: Option<Value>) -> Result<Value, String> {
        if let Some(l) = link {
            let reply = self.engine.roster(Some(l)).map_err(|e| e.to_string())?;
            self.take_roster(&reply);
        } else if self.engine.connected() {
            self.refresh_roster();
        } else {
            return Err("Connect to a GFX Engine first".into());
        }
        let players = self.players();
        let cfg = self.cfg();
        let roster = self.st.lock().roster.clone();
        let mut sides = Map::new();
        for side in ["left", "right"] {
            let r = roster.get(side).cloned().unwrap_or(Value::Null);
            let members: Vec<Value> = match get(&r, "members") {
                Value::Array(a) if !a.is_empty() => a.clone(),
                _ => vec![],
            };
            let team = if truthy(get(&r, "team")) { r["team"].clone() } else { get(get(get(&cfg, "match"), side), "name").clone() };
            let ps: Vec<Value> = players
                .iter()
                .filter(|p| p["team"] == side && truthy(&p["name"]))
                .map(|p| {
                    let idx = members.iter().position(|m| *m == p["linked"]);
                    json!({"ign": p["name"], "linked": idx})
                })
                .collect();
            sides.insert(side.into(), json!({"team": team, "found": truthy(get(&r, "found")), "members": members, "players": ps}));
        }
        Ok(json!({"sides": sides}))
    }

    /// `cam_post(path, body, client)`: webcam messages (also from other PCs on
    /// the network).
    pub fn cam_post(&self, path: &str, body: &Value, client: Option<&str>) -> Option<Result<Value, String>> {
        let s_or = |v: &Value| if truthy(v) { py_str(v) } else { String::new() };
        match path {
            "/api/cam/poll" => Some((|| {
                let wait = scc_shared::cams::wait_secs(body.get("wait"), 20.0)?;
                let mut result = self.cams.poll(&s_or(get(body, "id")), body.get("riot_id"), body.get("label"), wait)?;
                if truthy(&result["riot_id"]) {
                    let id = get(body, "id");
                    let player = self.publishers().into_iter().find(|p| p["id"] == *id).map(|p| p["player"].clone()).unwrap_or(Value::Null);
                    result["player"] = player;
                    if truthy(&result["player"]) {
                        let cfg = self.cfg();
                        let team = py_str(&result["player"]["team"]);
                        let name = get(get(get(&cfg, "match"), &team), "name").clone();
                        result["player"]["team_name"] = name;
                    }
                }
                result["names"] = Value::Array(self.cam_names());
                Ok(result)
            })()),
            "/api/cam/send" => Some(
                self.cams.send(&s_or(get(body, "to")), &s_or(get(body, "from")), get(body, "data"), client).map(|_| json!({"ok": true})),
            ),
            "/api/cam/list" => {
                // The cams connected now, for the GFX Engine's Camera Control Room.
                let cfg = self.cfg();
                let mut cams = Vec::new();
                for p in self.cams.all_cams(&self.players(), get(get(&cfg, "cams"), "assign")) {
                    let who = if truthy(&p["player"]) { p["player"].clone() } else { json!({}) };
                    let wt = get(&who, "team");
                    let team = if wt == "left" || wt == "right" {
                        let t = get(get(&cfg, "match"), wt.as_str().unwrap());
                        if truthy(t) {
                            t.clone()
                        } else {
                            json!({})
                        }
                    } else {
                        json!({})
                    };
                    let tname = [get(&team, "tricode"), get(&team, "name")].into_iter().find(|v| truthy(v)).cloned().unwrap_or(json!(""));
                    let name = [get(&who, "name"), &p["riot_id"]].into_iter().find(|v| truthy(v)).cloned().unwrap_or(json!("No name yet"));
                    cams.push(json!({"id": p["id"], "label": p["label"], "riot_id": p["riot_id"], "team": tname, "name": name}));
                }
                Some(Ok(json!({"game": "cod", "cams": cams})))
            }
            _ => None,
        }
    }

    // --- GFX Controller or Observer Client -------------------------------------

    /// `set_role(role)`: "gfx" runs the HUD here; "observer" only shows the GFX
    /// PC's HUD over the game on this PC; None is the start screen.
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

    /// `info()`.
    pub fn info(&self) -> Value {
        let cfg = self.cfg();
        let (port, https_port) = match &*self.server.lock() {
            Some(s) => (json!(s.port), s.https_port),
            None => (get(&cfg, "http_port").clone(), None),
        };
        let lan = if truthy(get(&cfg, "allow_network")) { Some(scc_core::util::lan_ip()) } else { None };
        let players = self.players();
        let ow = self.overlay_window.lock().clone();
        let art = self.art();
        json!({"config": cfg, "defaults": defaults(), "scanner": self.scanner.info(), "update": self.updater.info(),
            "players": players, "cams": self.publishers_for(&players), "links": self.links(Some(&players)),
            "https_port": https_port,
            "overlay_window": ow.map(|w| w.info()).unwrap_or_else(|| json!({"available": false})),
            "role": self.role(), "port": port,
            "lan_url": lan.as_ref().map(|l| format!("http://{}:{}", l, py_str(&port))),
            "lan_https_url": match (&lan, https_port) { (Some(l), Some(h)) => json!(format!("https://{}:{}", l, h)), _ => Value::Null },
            "data_dir": self.dirs.data.to_string_lossy(),
            "engine_connected": self.engine.connected(), "map_bans": art.panel(&cfg)})
    }

    /// `map_bans_view(bo)`: what the map picks / map bans graphics show.
    pub fn map_bans_view(&self, bo: Option<&str>) -> Value {
        let cfg = self.cfg();
        let bo = match bo.filter(|b| !b.is_empty()) {
            Some(b) => json!(b),
            None => {
                let b = get(get(&cfg, "match"), "best_of");
                if truthy(b) {
                    b.clone()
                } else {
                    json!(5)
                }
            }
        };
        self.art().view(&cfg, &bo, &primary_colour(&cfg))
    }

    /// `look()`: what the overlay needs of the settings.
    pub fn look(&self) -> Value {
        let cfg = self.cfg();
        json!({"match": cfg["match"], "overlay": cfg["overlay"], "fonts": cfg["fonts"],
            "sponsors": cfg["sponsors"]["logos"], "cams": cfg["cams"]["enabled"], "primary": primary_colour(&cfg)})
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
        let blob = py::b64decode(&json!(&caps[2])).map_err(PyErr::value)?;
        let path = dir.join(format!("{stem}{ext}"));
        std::fs::write(&path, blob).map_err(|e| io_err(e, &path))?;
        self.log.info(format!("Added the logo {stem}{ext}"));
        Ok(format!("logos/{stem}{ext}"))
    }

    // --- the GFX Engine --------------------------------------------------------

    /// `_engine_snapshot()`: what the GFX Engine gets: the match and players
    /// as flat fields, and the series.
    pub fn engine_snapshot(&self) -> Result<Value, PyErr> {
        let cfg = self.cfg();
        let m = py::item(&cfg, "match")?;
        let mut fields = Map::new();
        for side in ["left", "right"] {
            let t = py::item(m, side)?;
            fields.insert(format!("{side}_name"), or_empty(get(t, "name")));
            fields.insert(format!("{side}_short"), or_empty(get(t, "tricode")));
            fields.insert(format!("{side}_wins"), json!(int_or0(get(t, "wins"))?));
            fields.insert(format!("{side}_logo"), or_empty(get(t, "logo")));
            fields.insert(format!("{side}_color"), or_empty(get(t, "color")));
        }
        fields.insert("best_of".into(), json!(int_or0(get(m, "best_of"))?));
        let players = self.players();
        for p in &players {
            let (team, slot) = (py_str(&p["team"]), py_str(&p["slot"]));
            fields.insert(format!("{team}_p{slot}_ign"), p["name"].clone());
            let ln = get(&p["linked"], "name");
            fields.insert(format!("{team}_p{slot}_name"), if truthy(ln) { ln.clone() } else { p["name"].clone() });
        }
        // The last game's stats (team and player stats), until the next game starts.
        for (k, v) in self.postgame_fields() {
            fields.insert(k, v);
        }
        let state = self.hub.state();
        let row = state.get("spec").and_then(|v| v.as_i64()).unwrap_or(-1);
        let spec = if row >= 0 && (row as usize) < players.len() { Some(&players[row as usize]) } else { None };
        let hud = get(&state, "hud");
        fields.insert("hud".into(), if truthy(hud) { hud.clone() } else { json!("off") });
        fields.insert("spectated_row".into(), json!(if spec.is_some() { row + 1 } else { 0 }));
        fields.insert("spectated_side".into(), spec.map_or(json!(""), |s| s["team"].clone()));
        let sname = match spec {
            Some(s) => {
                let ln = get(&s["linked"], "name");
                if truthy(ln) {
                    ln.clone()
                } else {
                    s["name"].clone()
                }
            }
            None => or_empty(get(&state, "spec_name")),
        };
        fields.insert("spectated_name".into(), sname);
        let mut series = Map::new();
        for side in ["left", "right"] {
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
        // The game whose scoreboard was read, for the engine to save (who won
        // isn't on it: that comes with the series score).
        let end = self.scanner.postgame.game_at().filter(|_| !self.scanner.demo()).map(|at| {
            json!({"key": format!("{:.0}", at), "at": at, "map": "", "mode": "", "winner": "",
                   "teams": {"left": fields["left_name"], "right": fields["right_name"]},
                   "fields": fields.iter().filter(|(k, _)| k.contains("_p") || k.as_str() == "postgame").map(|(k, v)| (k.clone(), v.clone())).collect::<Map<_, _>>()})
        });
        let mut out = json!({"fields": fields, "series": series,
            "hud": {"port": port, "network": truthy(get(&cfg, "allow_network")),
                // The map picks and bans graphics: added to the engine's graphics (Game HUD)
                "graphics": [{"id": "map-picks-bans", "name": "Map picks & bans", "path": "/map-bans",
                              "kind": "board", "backdrop": true},
                             {"id": "map-picks", "name": "Map picks", "path": "/map-bans?show=picks",
                              "kind": "board", "backdrop": true},
                             {"id": "map-bans", "name": "Map bans", "path": "/map-bans?show=bans",
                              "kind": "board"}]},
            // Hardpoint / Hijack: the score over time, for the engine's Game flow graphic ({}: none yet)
            "gameflow": self.scanner.gameflow.summary()});
        if let Some(end) = end {
            out["game_end"] = end;
        }
        Ok(out)
    }

    /// `_engine_apply_global(g, fetch, force)`: the GFX Engine's Global
    /// information into the HUD: the teams' names, short names, colours,
    /// logos and series scores, how many it's best of, and the sponsors.
    /// force: logos fetched again even when unchanged. Returns a short
    /// summary of what changed ("" for nothing).
    pub fn engine_apply_global(&self, g: &Value, fetch: &enginelink::Fetch, force: bool) -> Result<String, PyErr> {
        let cfg = self.cfg();
        let logos = self.dirs.logos();
        let m = py::item(&cfg, "match")?;
        let mut changes = Map::new();
        let mut done: Vec<String> = Vec::new();
        for side in ["left", "right"] {
            let t = g.get(side).filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
            let have = py::item(m, side)?;
            let mut team = Map::new();
            for (ours, theirs) in [("name", "name"), ("tricode", "short"), ("color", "color")] {
                let v = get(&t, theirs);
                let value: String = (if truthy(v) { py_str(v) } else { String::new() }).chars().take(if ours == "tricode" { 6 } else { 60 }).collect();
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
            let url_s = if truthy(url) { py_str(url) } else { String::new() };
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
        let accent_v = get(g, "accent");
        let accent = (if truthy(accent_v) { py_str(accent_v) } else { String::new() }).to_lowercase();
        static ACC: OnceLock<Regex> = OnceLock::new();
        let acc = ACC.get_or_init(|| Regex::new(r"\A#[0-9a-f]{6}\z").unwrap());
        let have_acc = get(get(&cfg, "overlay"), "global_accent");
        let have_acc = (if truthy(have_acc) { py_str(have_acc) } else { String::new() }).to_lowercase();
        if acc.is_match(&accent) && accent != have_acc {
            self.config.set("overlay.global_accent", json!(accent)).map_err(PyErr::value)?;
            done.push(format!("primary colour {accent}"));
        }
        // The tournament logo, under the map picks and bans until the maps are in.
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
            if !["left", "right"].iter().any(|s| truthy(get(get(g, s), "name"))) {
                return Err(PyErr::value("The engine's Global configuration has no team names or logos yet"));
            }
            return Ok("already up to date".into());
        }
        Ok(done.join(", "))
    }

    /// `_follow()`: while connected and following: the engine's Global
    /// information is checked every few seconds and taken in when it changes;
    /// the rosters (for linking in-game names) every 10 seconds.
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
            let cfg = self.cfg();
            let gl = get(&cfg, "global");
            let follow = gl.get("follow").map_or(true, truthy);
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

use image::ImageEncoder;

/// `linked(side, name)` over a roster.
pub fn linked_in(roster: &Map<String, Value>, side: &str, name: &Value) -> Option<Value> {
    if !truthy(name) {
        return None;
    }
    let members = roster.get(side).map(|r| get(r, "members")).and_then(|m| m.as_array())?;
    let nk = ign_key(name);
    // (as the engine matches them; else allowing for a misread letter)
    members
        .iter()
        .find(|m| truthy(get(m, "ign")) && ign_key(&m["ign"]) == nk)
        .or_else(|| {
            let n = py_str(name);
            members.iter().find(|m| truthy(get(m, "ign")) && same_player(&ign_key(&m["ign"]), &n))
        })
        .cloned()
}
