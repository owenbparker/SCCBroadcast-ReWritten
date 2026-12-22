//! Port of apps/smashhud/smashhud/app.py (`HudApp` and the helpers beside
//! it): the crews' score (from the stock reader, the control panel or the
//! demo), and the link to the GFX Engine. The web server (`make_handler`,
//! `Server`, `start`) is in [`crate::server`].

use crate::config::{self, Dirs};
use crate::crews::{Event, SIDES};
use crate::py::{item, to_int, PyErr};
use crate::reader::StockReader;
use parking_lot::Mutex;
use regex::Regex;
use scc_core::http::Server;
use scc_core::log::Log;
use scc_core::pyjson::{py_str, truthy};
use scc_core::signal::Signal;
use scc_core::store::JsonStore;
use scc_core::util::get;
use scc_hudbuilder::app::HudBuilderApp;
use scc_shared::enginelink::{self, EngineLink, Event as Flag, Options};
use scc_shared::remoteaccess::{self, WatchStop};
use scc_shared::updater::Updater;
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

pub const SOURCE: &str = "Smash HUD";

/// `SIDE_NAMES`.
pub fn side_name(side: &str) -> &'static str {
    if side == "left" {
        "Left crew"
    } else {
        "Right crew"
    }
}

/// A side as a settings key (`None` as Python's json writes it).
pub fn key_of(side: Option<&str>) -> String {
    side.unwrap_or("null").to_string()
}

/// `cfg[side]` (KeyError(None) for no side).
fn at<'a>(v: &'a Value, side: Option<&str>) -> Result<&'a Value, PyErr> {
    match side {
        Some(s) => item(v, s),
        None => match v {
            Value::Object(o) => o.get("null").ok_or_else(PyErr::key_none),
            _ => item(v, "null"),
        },
    }
}

fn io(e: std::io::Error) -> PyErr {
    PyErr::new("OSError", enginelink::py_oserror(&e))
}

/// `str(x or "")`.
pub fn text(v: &Value) -> String {
    if truthy(v) {
        py_str(v)
    } else {
        String::new()
    }
}

/// `int(x or 0)`.
fn int_or0(v: &Value) -> Result<i64, PyErr> {
    if truthy(v) {
        to_int(v)
    } else {
        Ok(0)
    }
}

/// `x == n` for a setting and an int (Python's ==).
fn equals(v: &Value, n: i64) -> bool {
    match v {
        Value::Number(x) => x.as_f64() == Some(n as f64),
        Value::Bool(b) => *b as i64 == n,
        _ => false,
    }
}

/// `[p for p in players if p.strip()]`.
fn players_of(t: &Value) -> Result<Vec<String>, PyErr> {
    let ps = item(t, "players")?;
    let list: Vec<Value> = match ps {
        Value::Array(a) => a.clone(),
        Value::String(s) => s.chars().map(|c| json!(c.to_string())).collect(),
        Value::Object(o) => o.keys().map(|k| json!(k)).collect(),
        other => return Err(PyErr::type_(format!("'{}' object is not iterable", crate::py::type_name(other)))),
    };
    let mut out = Vec::new();
    for p in list {
        match p {
            Value::String(s) => {
                if !s.trim().is_empty() {
                    out.push(s);
                }
            }
            other => return Err(PyErr::new("AttributeError", format!("'{}' object has no attribute 'strip'", crate::py::type_name(&other)))),
        }
    }
    Ok(out)
}

/// `players[i]` with Python's negative indexes.
fn pick(players: &[String], i: i64) -> Result<String, PyErr> {
    let n = players.len() as i64;
    let j = if i < 0 { n + i } else { i };
    if j < 0 || j >= n {
        return Err(PyErr::new("IndexError", "list index out of range"));
    }
    Ok(players[j as usize].clone())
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

pub struct HudApp {
    pub config: Arc<JsonStore>,
    pub dirs: Dirs,
    pub log: Arc<Log>,
    pub updater: Updater,
    pub server: Mutex<Option<(Server, String)>>,
    /// Custom design: HUD Builder, built in
    pub builder: Mutex<Option<Arc<HudBuilderApp>>>,
    /// something the operator should check, from the reader
    pub notice: Mutex<Option<String>>,
    /// goes up each time a crew loses a stock (the scoreboard pops)
    pub flash: Mutex<[i64; 2]>,
    /// `self.version` + `self._cond`.
    pub changes: Signal,
    pub demo: Mutex<Option<Arc<Flag>>>,
    /// `self._lock`
    lock: Mutex<()>,
    pub reader: Arc<StockReader>,
    pub engine: Arc<EngineLink>,
    pub stopped: AtomicBool,
    pub browser_watch: Mutex<Option<WatchStop>>,
}

fn side_index(side: &str) -> usize {
    if side == "left" {
        0
    } else {
        1
    }
}

impl HudApp {
    /// `HudApp(config, demo)`.
    pub fn new(config: JsonStore, dirs: Dirs, demo: bool) -> Arc<HudApp> {
        let config = Arc::new(config);
        let log = scc_core::log::get(config::FOLDER);
        let app = Arc::new_cyclic(|me: &Weak<HudApp>| {
            let (w_snap, w_apply, w_swap, w_read) = (me.clone(), me.clone(), me.clone(), me.clone());
            let (c_load, c_save) = (config.clone(), config.clone());
            let opts = Options {
                source: SOURCE.into(),
                game: "smash".into(),
                snapshot: Box::new(move || match w_snap.upgrade() {
                    Some(a) => a.engine_snapshot().map_err(|e| e.to_string()),
                    None => Err("the HUD stopped".into()),
                }),
                apply_global: Box::new(move |g, fetch| match w_apply.upgrade() {
                    Some(a) => a.engine_apply_global(g, fetch).map_err(|e| e.to_string()),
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
                        let _ = a.swap_sides(false);
                    }
                })),
            }
            .log_to(log.clone());
            let reader = StockReader::new(
                config.clone(),
                log.clone(),
                Box::new(move |events| match w_read.upgrade() {
                    Some(a) => a.on_reader(&events).map_err(|e| e.repr()),
                    None => Ok(()),
                }),
            );
            HudApp {
                updater: Updater::new(dirs.data.clone(), Some(log.clone())),
                server: Mutex::new(None),
                builder: Mutex::new(None),
                notice: Mutex::new(None),
                flash: Mutex::new([0, 0]),
                changes: Signal::new(),
                demo: Mutex::new(None),
                lock: Mutex::new(()),
                reader,
                engine: EngineLink::start(opts),
                stopped: AtomicBool::new(false),
                browser_watch: Mutex::new(None),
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

    pub fn port(&self) -> u16 {
        match &*self.server.lock() {
            Some((s, _)) => s.port,
            None => scc_core::util::int(&self.config.key("http_port"), 8784) as u16,
        }
    }

    pub fn update(&self, change: Value) -> Result<Value, PyErr> {
        self.config.update(&change).map_err(io)
    }

    // --- the crews' score -----------------------------------------------------------

    /// `on_reader(events)`.
    pub fn on_reader(&self, events: &[Event]) -> Result<(), PyErr> {
        for e in events {
            match e {
                Event::Lost(side, n) => self.lose(Some(SIDES[*side]), *n, "read")?,
                Event::Out(side) => self.next_player(Some(SIDES[*side]), "read", 1)?,
                Event::Check(t) => {
                    *self.notice.lock() = Some(t.clone());
                    self.log.warn(t.clone());
                    self.changed();
                }
            }
        }
        Ok(())
    }

    /// `lose(side, n, how)`: a crew lost n stocks (negative: gave back).
    pub fn lose(&self, side: Option<&str>, n: i64, how: &str) -> Result<(), PyErr> {
        let left;
        {
            let _g = self.lock.lock();
            let cfg = self.cfg();
            let c = item(&cfg, "crews")?;
            let total = to_int(item(c, "stocks")?)?;
            let now = at(c, side)?;
            left = 0.max(total.min(to_int(now)? - n));
            if equals(now, left) {
                return Ok(());
            }
            let mut m = Map::new();
            m.insert(key_of(side), json!(left));
            self.update(json!({"crews": m}))?;
            if n > 0 {
                if let Some(s) = side {
                    self.flash.lock()[side_index(s)] += 1;
                }
            }
        }
        if how == "read" {
            let s = side.unwrap_or("right");
            let what = if n == 1 { "a stock".to_string() } else { format!("{} stocks", n) };
            self.log.info(format!("{} lost {}: {} left", side_name(s), what, left));
            if left == 0 {
                self.log.info(format!("{} is out of stocks", side_name(s)));
            }
        }
        self.changed();
        Ok(())
    }

    /// `set_stocks(side, value)`.
    pub fn set_stocks(&self, side: Option<&str>, value: &Value) -> Result<(), PyErr> {
        let cfg = self.cfg();
        let c = item(&cfg, "crews")?;
        let total = to_int(item(c, "stocks")?)?;
        let mut m = Map::new();
        m.insert(key_of(side), json!(0.max(total.min(to_int(value)?))));
        self.update(json!({"crews": m}))?;
        self.changed();
        Ok(())
    }

    /// `reset_stocks(total)`: both crews back to a full pool (a new crew battle).
    pub fn reset_stocks(&self, total: &Value) -> Result<(), PyErr> {
        let cfg = self.cfg();
        let c = item(&cfg, "crews")?;
        let t = if truthy(total) { to_int(total)? } else { to_int(item(c, "stocks")?)? };
        let total = 1.max(99.min(t));
        self.update(json!({"crews": {"stocks": total, "left": total, "right": total},
                           "left": {"on_stage": 0}, "right": {"on_stage": 0}}))?;
        self.reader.reset();
        *self.notice.lock() = None;
        self.log.info(format!("New crew battle: {} stocks each", total));
        self.changed();
        Ok(())
    }

    /// `swap_sides(engine)`: the crews change sides: their names, colours,
    /// players, who's on stage, games won and stocks left.
    pub fn swap_sides(&self, engine: bool) -> Result<(), PyErr> {
        let _hold = engine.then(|| self.engine.hold_for_swap());
        let cfg;
        {
            let _g = self.lock.lock();
            cfg = self.cfg();
            let c = item(&cfg, "crews")?;
            let (cl, cr) = (item(c, "left")?.clone(), item(c, "right")?.clone());
            let (l, r) = (item(&cfg, "left")?.clone(), item(&cfg, "right")?.clone());
            self.update(json!({"left": r, "right": l, "crews": {"left": cr, "right": cl}}))?;
            let mut f = self.flash.lock();
            f.swap(0, 1);
        }
        let name = get(&cfg["right"], "name");
        let name = if truthy(name) { py_str(name) } else { "right crew".into() };
        self.log.info(format!("Sides swapped: {} on the left", name));
        self.changed();
        if engine {
            // (connected: the GFX Engine's Global teams swap too, as the HUD follows them)
            self.engine.swap_global();
        }
        Ok(())
    }

    /// `next_player(side, how, step)`.
    pub fn next_player(&self, side: Option<&str>, how: &str, step: i64) -> Result<(), PyErr> {
        let all = self.cfg();
        let cfg = at(&all, side)?;
        let players = players_of(cfg)?;
        if players.is_empty() {
            return Ok(());
        }
        let on = item(cfg, "on_stage")?;
        let at_ = 0.max((players.len() as i64 - 1).min(to_int(on)? + step));
        if !equals(on, at_) {
            let mut m = Map::new();
            m.insert(key_of(side), json!({"on_stage": at_}));
            self.update(Value::Object(m))?;
            if how == "read" {
                self.log.info(format!("{}: {} is up", side_name(side.unwrap_or("right")), players[at_ as usize]));
            }
            self.changed();
        }
        Ok(())
    }

    /// `set_demo(on)`.
    pub fn set_demo(self: &Arc<Self>, on: bool) {
        if let Some(d) = self.demo.lock().take() {
            d.set();
        }
        if on {
            let stop = Arc::new(Flag::default());
            *self.demo.lock() = Some(stop.clone());
            let w = Arc::downgrade(self);
            let _ = std::thread::Builder::new().name("smash-demo".into()).spawn(move || demo(w, stop));
            self.log.info("Demo crew battle started");
        } else {
            self.log.info("Demo crew battle stopped");
        }
        self.changed();
    }

    // --- what the pages see -------------------------------------------------------------

    /// `shown_name(side, cfg)`: the name on the scoreboard: the crew's player
    /// on stage, or the crew's name.
    pub fn shown_name(&self, side: &str, cfg: &Value) -> Result<Value, PyErr> {
        let t = item(cfg, side)?;
        let players = players_of(t)?;
        if !players.is_empty() {
            let i = to_int(item(t, "on_stage")?)?.min(players.len() as i64 - 1);
            return Ok(json!(pick(&players, i)?));
        }
        Ok(item(t, "name")?.clone())
    }

    /// `info()`.
    pub fn info(&self) -> Value {
        let cfg = self.cfg();
        let port = self.port();
        let network = truthy(get(&cfg, "allow_network"));
        let lan = if network { lan_ip() } else { None };
        json!({"port": port, "lan_url": lan.map(|l| format!("http://{}:{}", l, port)),
               "network": network, "demo": self.demo.lock().is_some(), "notice": *self.notice.lock(),
               "reader": self.reader.info(), "update": self.updater.info(),
               "data_dir": self.dirs.data.to_string_lossy()})
    }

    /// `snapshot()`.
    pub fn snapshot(&self) -> Result<Value, PyErr> {
        let config = self.cfg();
        let app = self.info();
        let sb = self.scoreboard()?;
        Ok(json!({"config": config, "app": app, "scoreboard": sb}))
    }

    /// `scoreboard()`.
    pub fn scoreboard(&self) -> Result<Value, PyErr> {
        let cfg = self.cfg();
        let mut out = Map::new();
        out.insert("match".into(), item(&cfg, "match")?.clone());
        out.insert("best_of".into(), json!(to_int(item(&cfg, "best_of")?)?));
        out.insert("sponsors".into(), item(&cfg, "sponsors")?.clone());
        let kinds = get(&cfg, "tournament_logo_kinds");
        let kind = if truthy(kinds) { get(kinds, "scoreboard") } else { &Value::Null };
        let logo = enginelink::tournament_logo_of(&cfg, kind.as_str().unwrap_or(""));
        out.insert("logo".into(), json!(if logo.is_empty() { "assets/logo.png".to_string() } else { logo }));
        for k in ["logo_size", "logo_y", "sponsor_seconds", "show"] {
            out.insert(k.into(), item(&cfg, k)?.clone());
        }
        let crews = item(&cfg, "crews")?;
        out.insert("stocks".into(), item(crews, "stocks")?.clone());
        let flash = *self.flash.lock();
        for (i, side) in SIDES.iter().enumerate() {
            let t = item(&cfg, side)?;
            out.insert(
                side.to_string(),
                json!({"name": self.shown_name(side, &cfg)?, "crew": item(t, "name")?, "color": item(t, "color")?,
                       "stocks": item(crews, side)?, "wins": int_or0(item(t, "wins")?)?, "flash": flash[i]}),
            );
        }
        Ok(Value::Object(out))
    }

    // --- the SCC GFX Engine -------------------------------------------------------------

    /// `_engine_snapshot()`: what the GFX Engine gets: the crews as flat
    /// fields, the series, and the scoreboard page.
    pub fn engine_snapshot(&self) -> Result<Value, PyErr> {
        let cfg = self.cfg();
        let crews = item(&cfg, "crews")?;
        let mut f = Map::new();
        f.insert("match".into(), item(&cfg, "match")?.clone());
        let best_of = to_int(item(&cfg, "best_of")?)?;
        f.insert("best_of".into(), json!(best_of));
        f.insert("stocks_per_crew".into(), item(crews, "stocks")?.clone());
        f.insert("stocks_per_game".into(), item(crews, "per_game")?.clone());
        for side in SIDES {
            let t = item(&cfg, side)?;
            let players = players_of(t)?;
            f.insert(format!("{}_name", side), item(t, "name")?.clone());
            f.insert(format!("{}_short", side), item(t, "short")?.clone());
            f.insert(format!("{}_player", side), self.shown_name(side, &cfg)?);
            f.insert(format!("{}_stocks", side), item(crews, side)?.clone());
            f.insert(format!("{}_series", side), json!(int_or0(item(t, "wins")?)?));
            for (n, p) in players.iter().take(8).enumerate() {
                f.insert(format!("{}_p{}_name", side, n + 1), json!(p));
            }
        }
        let mut series = Map::new();
        for side in SIDES {
            let t = item(&cfg, side)?;
            series.insert(
                side.into(),
                json!({"name": item(t, "name")?, "short": item(t, "short")?, "score": int_or0(item(t, "wins")?)?, "color": item(t, "color")?}),
            );
        }
        series.insert("best_of".into(), json!(best_of));
        let hud = json!({"port": self.port(), "network": truthy(get(&cfg, "allow_network")),
                         "graphics": [{"id": "scoreboard", "name": "Crews scoreboard", "path": "/scoreboard", "kind": "overlay"}]});
        Ok(json!({"fields": f, "series": series, "hud": hud}))
    }

    /// `_engine_apply_global(g, fetch)`: the GFX Engine's teams (names, short
    /// names, colours, their players) and sponsors into the HUD.
    pub fn engine_apply_global(&self, g: &Value, fetch: &enginelink::Fetch) -> Result<String, PyErr> {
        let mut changes = Map::new();
        let mut done: Vec<String> = Vec::new();
        // (the teams' players, from the engine's team list)
        let got = (|| -> Result<Map<String, Value>, String> {
            let body = fetch(&format!("{}/api/roster/links", self.engine.url()))?;
            let reply = enginelink::loads(&body).map_err(|e| e.to_string())?;
            let sides = reply.get("sides").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
            let mut out = Map::new();
            for s in SIDES {
                let mut names = Vec::new();
                let members = sides.get(s).filter(|v| truthy(v)).and_then(|t| t.get("members")).filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default();
                for m in members {
                    // (m["name"] or m["ign"], as Python looks them up)
                    let name = m.get("name").ok_or("'name'")?;
                    let v = if truthy(name) { name.clone() } else { m.get("ign").ok_or("'ign'")?.clone() };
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
        for side in SIDES {
            let t = g.get(side).filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
            let mut team = Map::new();
            if truthy(get(&t, "name")) {
                team.insert("name".into(), t["name"].clone());
            }
            if truthy(get(&t, "short")) {
                let s = match &t["short"] {
                    Value::String(s) => json!(s.chars().take(8).collect::<String>()),
                    Value::Array(a) => json!(a.iter().take(8).cloned().collect::<Vec<_>>()),
                    other => return Err(PyErr::type_(format!("'{}' object is not subscriptable", crate::py::type_name(other)))),
                };
                team.insert("short".into(), s);
            }
            if let Some(names) = rosters.get(side).and_then(Value::as_array).filter(|a| !a.is_empty()) {
                team.insert("players".into(), Value::Array(names.clone()));
                team.insert("on_stage".into(), json!(0));
            }
            let score = t.get("score").map(py_str).unwrap_or_default();
            if !score.is_empty() && score.chars().all(|c| c.is_ascii_digit()) {
                // (the series score: Global's is the one shown)
                team.insert("wins".into(), json!(to_int(&json!(score))?));
            }
            if !team.is_empty() {
                let label = team.get("name").filter(|v| truthy(v)).or(team.get("short")).map(py_str).unwrap_or_else(|| "None".into());
                let players = team.get("players").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
                done.push(format!("{}: {}{}", side, label, if players > 0 { format!(" ({} players)", players) } else { String::new() }));
                changes.insert(side.into(), Value::Object(team));
            }
        }
        let lg = self.log.clone();
        let logf = move |m: &str, level: &str| {
            lg.log(m, level);
        };
        // (the 1:1 one and the wide one: the scoreboard shows the one picked for it)
        let tl = enginelink::take_tournament_logos(g, fetch, &self.dirs.logos(), &mut Map::new(), &json!({}), true, Some(&logf));
        if !tl.is_empty() {
            for (k, v) in tl {
                changes.insert(k, v);
            }
            changes.entry("tournament_logo_wide").or_insert(json!(""));
            done.push("tournament logo".into());
        }
        let (sponsors, secs) = enginelink::save_sponsors(g, fetch, &self.dirs.sponsors(), "sponsors/", Some(&logf), None);
        if !sponsors.is_empty() {
            let n = sponsors.len();
            changes.insert("sponsors".into(), json!(sponsors));
            if truthy(&secs) {
                changes.insert("sponsor_seconds".into(), secs);
            }
            done.push(format!("{} sponsor{}", n, if n != 1 { "s" } else { "" }));
        }
        if truthy(get(g, "best_of")) {
            changes.insert("best_of".into(), json!(to_int(&g["best_of"])?));
        }
        if truthy(get(g, "stage")) {
            changes.insert("match".into(), g["stage"].clone());
        }
        if done.is_empty() {
            return Err(PyErr::value("The engine's Global configuration has no team names, tournament logo or sponsors yet"));
        }
        self.update(Value::Object(changes))?;
        self.changed();
        Ok(done.join(", "))
    }

    // --- changes ------------------------------------------------------------------------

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
    pub fn builder_snapshot(&self) -> Result<Value, PyErr> {
        let mut snap = self.engine_snapshot()?;
        let cfg = self.cfg();
        let mut series = snap.get("series").filter(|v| truthy(v)).and_then(|v| v.as_object().cloned()).unwrap_or_default();
        // (Smash's "match" is the stage's text)
        let m = match cfg.get("match") {
            Some(v) if v.is_object() => v.clone(),
            _ => json!({}),
        };
        for side in SIDES {
            let team = match cfg.get(side) {
                Some(t) if t.is_object() => t.clone(),
                _ => {
                    let t = get(&m, side);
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
            let b = [get(&m, "best_of"), get(&cfg, "best_of")].into_iter().find(|v| truthy(v)).cloned().unwrap_or(json!(3));
            series.insert("best_of".into(), b);
        }
        snap["series"] = Value::Object(series);
        if snap.get("event").is_none() {
            snap["event"] = if truthy(get(&cfg, "event")) { cfg["event"].clone() } else { json!("") };
        }
        if snap.get("stage").is_none() {
            snap["stage"] = if truthy(get(&cfg, "stage")) {
                cfg["stage"].clone()
            } else {
                match cfg.get("match") {
                    Some(Value::String(s)) => json!(s),
                    _ => json!(""),
                }
            };
        }
        Ok(snap)
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(w) = self.browser_watch.lock().take() {
            w.set();
        }
        if let Some(b) = self.builder.lock().take() {
            b.stop();
        }
        self.reader.stop();
        self.engine.stop();
        if let Some(d) = self.demo.lock().as_ref() {
            d.set();
        }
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

/// `_demo(stop)`: a made-up crew battle: a stock lost every few seconds.
fn demo(w: Weak<HudApp>, stop: Arc<Flag>) {
    use rand::Rng;
    while !stop.wait(3.5) {
        let Some(app) = w.upgrade() else { return };
        let r = (|| -> Result<(), PyErr> {
            let cfg = app.cfg();
            let c = item(&cfg, "crews")?;
            if !truthy(item(c, "left")?) || !truthy(item(c, "right")?) {
                stop.wait(4.0);
                return app.reset_stocks(&Value::Null);
            }
            let side = SIDES[rand::rng().random_range(0..2)];
            app.lose(Some(side), 1, "read")?;
            let pg = item(c, "per_game")?;
            let per_game = if truthy(pg) { to_int(pg)? } else { 3 };
            let lost = to_int(item(c, "stocks")?)? - to_int(item(c, side)?)? + 1;
            if per_game != 0 && lost.rem_euclid(per_game) == 0 {
                app.next_player(Some(side), "read", 1)?;
            }
            Ok(())
        })();
        if r.is_err() {
            return; // (Python's demo thread dies on an exception)
        }
    }
}

/// `save_upload(folder, prefix, name, data_url)`: a picture from the
/// control panel (a data: URL) saved in folder under its own (cleaned) name.
pub fn save_upload(folder: &Path, prefix: &str, name: &Value, data_url: &Value) -> Result<String, PyErr> {
    static R: OnceLock<Regex> = OnceLock::new();
    static BAD: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"(?s)\Adata:image/(png|jpeg|webp|svg\+xml);base64,(.+)\z").unwrap());
    let s = match data_url {
        Value::String(s) => s.clone(),
        v if !truthy(v) => String::new(),
        other => return Err(PyErr::type_(format!("expected string or bytes-like object, got '{}'", crate::py::type_name(other)))),
    };
    let Some(m) = re.captures(&s) else { return Err(PyErr::value("send a PNG, JPG, WebP or SVG image")) };
    let ext = match &m[1] {
        "png" => ".png",
        "jpeg" => ".jpg",
        "webp" => ".webp",
        _ => ".svg",
    };
    let name = match name {
        Value::String(s) if !s.is_empty() => s.clone(),
        v if !truthy(v) => "logo".to_string(),
        other => {
            return Err(PyErr::type_(format!("expected str, bytes or os.PathLike object, not {}", crate::py::type_name(other))));
        }
    };
    #[cfg(windows)]
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    #[cfg(not(windows))]
    let base = name.rsplit('/').next().unwrap_or("");
    let bad = BAD.get_or_init(|| Regex::new(r"[^A-Za-z0-9 _.-]+").unwrap());
    let cleaned = bad.replace_all(crate::py::splitext0(base), "");
    let stem = cleaned.trim_matches(|c: char| c.is_whitespace());
    let stem = if stem.is_empty() { "logo" } else { stem };
    std::fs::create_dir_all(folder).map_err(|e| crate::py::oserror(&e, folder))?;
    let p = folder.join(format!("{}{}", stem, ext));
    // (Python opens the file before decoding: a bad picture leaves it empty)
    std::fs::write(&p, b"").map_err(|e| crate::py::oserror(&e, &p))?;
    let data = crate::py::b64decode(&json!(m[2].to_string())).map_err(|e| PyErr::new("Error", e))?;
    std::fs::write(&p, data).map_err(|e| crate::py::oserror(&e, &p))?;
    Ok(format!("{}{}{}", prefix, stem, ext))
}
