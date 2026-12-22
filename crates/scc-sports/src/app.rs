//! A sport's web server, its GFX Engine link and the saved game.
//!
//! ```text
//! /control            the operator page
//! /overlay            the scorebug, 1920x1080, see-through (OBS / vMix browser source)
//! GET  /api/state     the settings, teams and game (also /api/stream, as events)
//! POST /api/action    one thing in the game (each sport's Sport::act)
//! POST /api/config    settings: rules, ruleset, show, options, left / right (the teams)
//! ```
//!
//! The GFX Engine gets it as a table ("Basketball"), so Composer graphics can
//! show the score, clock, fouls and so on too.

use crate::defs::Def;
use crate::sport::{fields, steady, AnyGame};
use parking_lot::Mutex;
use scc_core::http::{self, Req, Resp, Server};
use scc_core::log::Log;
use scc_core::pyjson::{py_str, truthy};
use scc_core::signal::Signal;
use scc_core::store::JsonStore;
use scc_core::util::{get, monotonic};
use scc_shared::enginelink::{self, EngineLink, Options};
use scc_shared::remoteaccess::{self, WatchStop};
use scc_shared::{appearance, perf};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

const SIDES: [&str; 2] = ["left", "right"];
/// A running clock is saved this often (a crash loses at most this much of it).
const SAVE_EVERY: f64 = 1.0;

/// Until this long after the last thing done, a game without a running clock
/// still counts as on (halftime, baseball): the app doesn't update itself.
const QUIET_SECS: f64 = 1200.0;

/// What the clock's thread has seen last.
#[derive(Default)]
struct Seen {
    running: bool,
    steady: Value,
    fields: Map<String, Value>,
    saved_at: f64,
}

pub struct App {
    pub def: &'static Def,
    pub config: Arc<JsonStore>,
    pub engine: Arc<EngineLink>,
    game: Mutex<Box<dyn AnyGame>>,
    last_act: Mutex<Option<f64>>,
    log: Arc<Log>,
    data_dir: PathBuf,
    /// This sport's own pages, then what they all share.
    web: [PathBuf; 2],
    changes: Signal,
    /// The game as it was last written to game.json.
    saved: Mutex<Option<Value>>,
    stopped: AtomicBool,
    server: Mutex<Option<(Server, String)>>,
    browser_watch: Mutex<Option<WatchStop>>,
}

fn text(v: &Value, max: usize) -> String {
    if truthy(v) { py_str(v).trim().chars().take(max).collect() } else { String::new() }
}

impl App {
    pub fn new(def: &'static Def, config: JsonStore, data_dir: PathBuf, web: [PathBuf; 2]) -> Arc<App> {
        let config = Arc::new(config);
        let log = scc_core::log::get(def.folder);
        // (a game that was on when the app closed is still there, its clock stopped)
        let saved = scc_core::safefile::read_json(&data_dir.join("game.json"), None);
        let game = Mutex::new((def.game)(&config.key("rules"), saved.clone()));
        let app = Arc::new_cyclic(|me: &Weak<App>| {
            let (c_load, c_save) = (config.clone(), config.clone());
            let (w_snap, w_apply, w_swap) = (me.clone(), me.clone(), me.clone());
            let opts = Options {
                source: def.title.into(),
                game: def.folder.into(),
                snapshot: Box::new(move || w_snap.upgrade().map(|a| a.engine_snapshot()).ok_or_else(|| format!("{} stopped", def.title))),
                apply_global: Box::new(move |g, fetch| w_apply.upgrade().ok_or_else(|| format!("{} stopped", def.title))?.apply_global(g, fetch)),
                load: Box::new(move || c_load.key("gfx_engine")),
                save: Box::new(move |d| {
                    let _ = c_save.update(&json!({"gfx_engine": d}));
                }),
                log: None,
                follow: true,
                swap: Some(Box::new(move || {
                    if let Some(a) = w_swap.upgrade() {
                        a.swap_sides();
                    }
                })),
            }
            .log_to(log.clone());
            App {
                def,
                config: config.clone(),
                engine: EngineLink::start(opts),
                game,
                last_act: Mutex::new(None),
                log: log.clone(),
                data_dir,
                web,
                changes: Signal::new(),
                saved: Mutex::new(saved),
                stopped: AtomicBool::new(false),
                server: Mutex::new(None),
                browser_watch: Mutex::new(None),
            }
        });
        let w = Arc::downgrade(&app);
        std::thread::Builder::new()
            .name(format!("{}-clock", def.folder))
            .spawn(move || {
                let mut seen = Seen::default();
                loop {
                    std::thread::sleep(Duration::from_millis(50));
                    let Some(a) = w.upgrade() else { return };
                    if a.stopped.load(Ordering::SeqCst) {
                        return;
                    }
                    a.tick(&mut seen);
                }
            })
            .expect("thread");
        app
    }

    /// A running clock: the pages hear when something else changes with it (a
    /// period or a penalty ends), the engine each second, and the game is saved.
    fn tick(&self, seen: &mut Seen) {
        let now = monotonic();
        let v = {
            let g = self.game.lock();
            // (once more after it stopped: that's a change too)
            if !g.running(now) && !seen.running {
                return;
            }
            g.view(&self.config.key("rules"), now)
        };
        let running = truthy(&v["running"]);
        if seen.running && !running && v["timers"]["clock"]["ms"] == 0 {
            self.log.info("The clock ran out");
        }
        seen.running = running;
        let (steady, fields) = (steady(&v), fields(&v));
        if seen.steady != steady {
            seen.steady = steady;
            self.changed();
        }
        if seen.fields != fields {
            seen.fields = fields;
            self.engine.send_now();
        }
        if now - seen.saved_at >= SAVE_EVERY {
            seen.saved_at = now;
            self.save();
        }
    }

    fn save(&self) {
        // (the lock is held while writing: the newest game is always the last one written)
        let mut saved = self.saved.lock();
        let st = self.game.lock().snapshot(monotonic());
        if saved.as_ref() == Some(&st) {
            return;
        }
        match scc_core::safefile::write_json(&self.data_dir.join("game.json"), &st, false, Some(1)) {
            Ok(()) => *saved = Some(st),
            Err(e) => {
                self.log.log_once("save", format!("Couldn't save the game: {}", e), "error", 30.0);
            }
        }
    }

    fn changed(&self) {
        self.save();
        self.changes.bump();
        self.engine.send_now();
    }

    pub fn act(&self, body: &Value) -> Result<(), String> {
        let cfg = self.config.get();
        let now = monotonic();
        let done = self.game.lock().act(body, &cfg["rules"], &cfg["options"], now)?;
        *self.last_act.lock() = Some(now);
        self.log.info(done);
        self.changed();
        Ok(())
    }

    /// The engine swapped the sides: the teams and their numbers change over
    /// in one go, so the scorebug never shows a team with the other's score.
    fn swap_sides(&self) {
        {
            let mut g = self.game.lock();
            let cfg = self.config.get();
            if let Err(e) = self.config.update(&json!({"left": cfg["right"], "right": cfg["left"]})) {
                self.log.error(format!("Couldn't save the swapped sides: {}", e));
                return;
            }
            g.swap_sides();
        }
        self.changed();
    }

    /// Settings from the page: only the ones it may change.
    fn set_config(&self, body: &Value) -> Result<(), String> {
        let mut change = Map::new();
        if let Some(id) = body.get("ruleset") {
            let p = (self.def.presets)().into_iter().find(|(k, _, _)| id == k).ok_or("No such rules")?;
            change.insert("ruleset".into(), json!(p.0));
            change.insert("rules".into(), p.2);
        }
        if let Some(r) = body.get("rules") {
            let mut all = self.config.key("rules");
            scc_core::store::merge_into(&mut all, r, &[]);
            change.insert("rules".into(), (self.def.clean)(all)?);
            change.insert("ruleset".into(), json!("custom"));
        }
        for (key, known) in [("show", self.def.show), ("options", self.def.options)] {
            if let Some(new) = body.get(key).and_then(Value::as_object) {
                let on: Map<String, Value> = new.iter().filter(|(k, _)| known.iter().any(|x| x.0 == *k)).map(|(k, v)| (k.clone(), json!(truthy(v)))).collect();
                change.insert(key.into(), Value::Object(on));
            }
        }
        for side in SIDES {
            // (typed here when there's no GFX Engine; its Global fills them in otherwise)
            if let Some(t) = body.get(side).and_then(Value::as_object) {
                let max = |k: &str| match k { "name" => 80, "short" => 8, _ => 20 };
                let new: Map<String, Value> = t.iter().filter(|(k, _)| matches!(k.as_str(), "name" | "short" | "color"))
                    .map(|(k, v)| (k.clone(), json!(text(v, max(k))))).collect();
                change.insert(side.into(), Value::Object(new));
            }
        }
        self.config.update(&Value::Object(change)).map_err(|e| e.to_string())?;
        self.changed();
        Ok(())
    }

    // --- what the pages see -----------------------------------------------------

    fn port(&self) -> u16 {
        self.server.lock().as_ref().map_or(self.def.port, |(s, _)| s.port)
    }

    fn network(&self) -> bool {
        remoteaccess::wants_network() || truthy(&self.config.key("allow_network"))
    }

    pub fn state(&self) -> Value {
        let (cfg, game) = {
            let g = self.game.lock(); // (held for both: see swap_sides)
            let cfg = self.config.get();
            let v = g.view(&cfg["rules"], monotonic());
            (cfg, v)
        };
        let port = self.port();
        let lan = self.network().then(|| format!("http://{}:{}", scc_core::util::lan_ip(), port));
        let presets: Vec<Value> = (self.def.presets)().iter().map(|(id, name, _)| json!({"id": id, "name": name})).collect();
        let name = |side: &str, or: &str| {
            let t = &cfg[side];
            [&t["short"], &t["name"]].into_iter().find(|v| truthy(v)).cloned().unwrap_or(json!(or))
        };
        let names = json!({"left": name("left", "HOME"), "right": name("right", "AWAY")});
        json!({"config": cfg, "names": names, "game": game, "presets": presets,
               "app": {"title": self.def.title, "port": port, "lan_url": lan, "engine": self.engine.status()}})
    }

    // --- the GFX Engine -----------------------------------------------------------

    pub fn engine_snapshot(&self) -> Value {
        let cfg = self.config.get();
        let mut f = fields(&self.game.lock().view(&cfg["rules"], monotonic()));
        for s in SIDES {
            f.insert(format!("{}_team", s), cfg[s]["name"].clone());
            f.insert(format!("{}_short", s), cfg[s]["short"].clone());
        }
        // (names only, never a score: the points aren't Global's series score. The link
        // needs them to see that the engine swapped the sides.)
        let series = json!({"left": {"name": cfg["left"]["name"]}, "right": {"name": cfg["right"]["name"]}});
        json!({"fields": f, "series": series,
               "hud": {"port": self.port(), "network": self.network(),
                       "graphics": [{"id": "scorebug", "name": format!("{} scorebug", self.def.title), "path": "/overlay", "kind": "overlay"}]}})
    }

    /// Global's two teams (names, short names, logos, colours).
    fn apply_global(&self, g: &Value, fetch: &enginelink::Fetch) -> Result<String, String> {
        let logos = self.data_dir.join("logos");
        let (mut done, mut change) = (vec![], Map::new());
        for side in SIDES {
            let t = &g[side];
            let (name, short) = (text(&t["name"], 80), text(&t["short"], 8));
            let mut logo = String::new();
            if truthy(&t["logo_url"]) {
                let label = if !short.is_empty() { &short } else { &name };
                let got = fetch(&py_str(&t["logo_url"])).and_then(|blob| {
                    enginelink::save_logo_bytes(&logos, &format!("engine-{}-{}", side, label), &blob).map_err(|e| e.to_string())
                });
                match got {
                    Ok(file) => logo = format!("logos/{}", file),
                    Err(e) => self.log.warn(format!("Couldn't fetch the {} logo from the GFX Engine: {}", side, e)),
                }
            }
            if !name.is_empty() {
                done.push(format!("{}: {}", side, name));
            }
            change.insert(side.into(), json!({"name": name, "short": short, "logo": logo, "color": text(&t["color"], 20)}));
        }
        if done.is_empty() {
            return Err("The engine's Global configuration has no teams yet".into());
        }
        self.config.update(&Value::Object(change)).map_err(|e| e.to_string())?;
        self.changed();
        Ok(done.join(", "))
    }

    // --- the web server -------------------------------------------------------------

    fn host(&self) -> String {
        if self.network() { "0.0.0.0".into() } else { py_str(&self.config.key("http_host")) }
    }

    fn bind(self: &Arc<Self>, host: &str, port: u16) -> std::io::Result<Server> {
        let w = Arc::downgrade(self);
        http::serve(
            host,
            port,
            Arc::new(move |req: Req| match w.upgrade() {
                Some(app) => app.handle(req),
                None => Resp::error("It stopped", 503),
            }),
        )
    }

    pub fn start_server(self: &Arc<Self>) -> std::io::Result<u16> {
        let port = scc_core::util::int(&self.config.key("http_port"), i64::from(self.def.port)) as u16;
        let host = self.host();
        let server = self.bind(&host, port)?;
        let port = server.port;
        *self.server.lock() = Some((server, host));
        let w = Arc::downgrade(self);
        // (browser control switched on or off in the app: listen on the network, or stop)
        let watch = move || {
            if let Some(a) = w.upgrade() {
                a.restart_server();
            }
        };
        *self.browser_watch.lock() = Some(remoteaccess::watch(watch, 2.0));
        self.log.info(format!("{1} running: control page http://localhost:{0}/control, scorebug http://localhost:{0}/overlay", port, self.def.title));
        Ok(port)
    }

    /// Listens again on the same port when the host changed.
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
        // (the old listener closes on the server's own thread: try for a moment)
        for _ in 0..100 {
            if let Ok(s) = self.bind(&host, port) {
                *slot = Some((s, host));
                return;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        self.log.error(format!("Couldn't listen on port {} again ({})", port, host));
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(w) = self.browser_watch.lock().take() {
            w.set();
        }
        self.engine.stop();
        self.save();
        let server = self.server.lock().take();
        if let Some((s, _)) = server {
            s.stop();
        }
        self.changes.bump();
    }

    pub fn handle(self: &Arc<Self>, mut req: Req) -> Resp {
        if req.method == "OPTIONS" {
            return Resp::options();
        }
        if !matches!(req.method.as_str(), "GET" | "POST") {
            return Resp::error("Unsupported method", 501);
        }
        if let Some(r) = remoteaccess::handle(&mut req, truthy(&self.config.key("allow_network"))) {
            return r;
        }
        if let Some(r) = appearance::handle(&req, &self.data_dir) {
            return r;
        }
        if req.method == "GET" { self.do_get(&req) } else { self.do_post(&req) }
    }

    fn do_get(self: &Arc<Self>, req: &Req) -> Resp {
        let file = match req.path.as_str() {
            "/" | "/start" => return Resp::redirect("/control"),
            "/api/state" => return Resp::json(&self.state()),
            "/api/stream" => return self.stream(),
            "/api/engine" => return Resp::json(&self.engine.status()),
            "/api/log" => {
                let after = req.q("after").and_then(|a| a.trim().parse::<u64>().ok()).unwrap_or(0);
                return Resp::json(&json!({"lines": self.log.since(after)}));
            }
            "/control" => "control.html".to_string(),
            "/overlay" => "overlay.html".to_string(),
            p => scc_core::util::unquote(p).replace('\\', "/").trim_start_matches('/').to_string(),
        };
        let full = match file.strip_prefix("logos/") {
            Some(r) => scc_core::paths::safe_join(&self.data_dir.join("logos"), r),
            None => self.web.iter().find_map(|w| scc_core::paths::safe_join(w, &file)),
        };
        full.map_or_else(Resp::not_found, |f| Resp::file(&f))
    }

    /// Server-sent events: the state when it changes, and every 5 seconds (the
    /// pages run the clock themselves in between).
    fn stream(self: &Arc<Self>) -> Resp {
        let w = Arc::downgrade(self);
        Resp::sse(move |tx| {
            let (mut last, mut sent) = (None, 0.0);
            loop {
                let Some(app) = w.upgrade() else { return };
                if app.stopped.load(Ordering::SeqCst) || tx.closed() {
                    return;
                }
                let key = (app.changes.version(), app.config.version());
                if last != Some(key) || monotonic() - sent >= 5.0 {
                    last = Some(key);
                    sent = monotonic();
                    if !tx.event(&app.state()) {
                        return;
                    }
                }
                app.changes.wait_past(key.0, Duration::from_secs(1));
            }
        })
        .set_header("Connection", "close")
    }

    fn do_post(self: &Arc<Self>, req: &Req) -> Resp {
        if !scc_core::util::is_local(&req.client) {
            return Resp::error("The game can only be run on this app's own PC, or from a browser with that PC's code (Settings > Browser control)", 403);
        }
        let r = (|| -> Result<Option<Resp>, String> {
            let body = req.json()?;
            if !body.is_object() {
                return Err("A JSON object is needed".into());
            }
            match req.path.as_str() {
                "/api/action" => self.act(&body)?,
                "/api/config" => self.set_config(&body)?,
                "/api/network" => {
                    self.config.update(&json!({"allow_network": truthy(get(&body, "on"))})).map_err(|e| e.to_string())?;
                    self.restart_server();
                    self.changed();
                }
                p if p.starts_with("/api/engine/") => {
                    return Ok(Some(match self.engine.handle("POST", p, &body) {
                        None => Resp::not_found(),
                        Some(Ok(v)) => Resp::json(&v),
                        Some(Err(e)) => Resp::error(e.to_string(), 400),
                    }))
                }
                _ => return Ok(Some(Resp::not_found())),
            }
            Ok(None)
        })();
        match r {
            Ok(Some(resp)) => resp,
            Ok(None) => Resp::json(&self.state()),
            Err(e) => Resp::error(e, 400),
        }
    }

    fn busy(&self) -> Option<String> {
        let now = monotonic();
        let on = self.game.lock().running(now) || self.last_act.lock().is_some_and(|t| now - t < QUIET_SECS);
        on.then(|| "a game is on".into())
    }
}

/// What the app keeps of a running sport.
pub struct Part {
    pub app: Arc<App>,
}

impl scc_core::part::PartApp for Part {
    fn port(&self) -> u16 {
        self.app.port()
    }
    fn version(&self) -> String {
        String::new()
    }
    fn busy(&self) -> Option<String> {
        self.app.busy()
    }
    fn stop(&self) {
        self.app.stop();
    }
    fn perf(&self) -> Value {
        perf::report(Some(self.app.def.key), false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(dir: &std::path::Path) -> Arc<App> {
        let def = crate::by_key("bball").unwrap();
        App::new(def, def.open(&dir.join("config.json")), dir.to_path_buf(), [dir.join("web"), dir.join("shared")])
    }

    #[test]
    fn a_game_comes_back_after_a_restart_with_its_clock_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let a = open(dir.path());
        a.act(&json!({"do": "score", "side": "left", "delta": 3})).unwrap();
        a.act(&json!({"do": "clock", "mode": "start"})).unwrap();
        assert!(a.busy().is_some());
        std::thread::sleep(Duration::from_millis(300));
        a.stop();
        let b = open(dir.path());
        let g = b.state()["game"].clone();
        assert_eq!((g["left"]["score"].as_i64(), g["running"].as_bool()), (Some(3), Some(false)));
        let ms = g["timers"]["clock"]["ms"].as_i64().unwrap();
        assert!((590_000..=599_700).contains(&ms), "{}", ms);
        b.stop();
    }

    #[test]
    fn rules_and_what_shows() {
        let dir = tempfile::tempdir().unwrap();
        let a = open(dir.path());
        a.set_config(&json!({"ruleset": "ncaa_m", "show": {"shot": 1, "nope": true}})).unwrap();
        a.act(&json!({"do": "new_game"})).unwrap();
        let s = a.state();
        assert_eq!((&s["game"]["clock"], &s["game"]["period_text"]), (&json!("20:00"), &json!("H1")));
        assert_eq!(s["config"]["show"]["shot"], json!(true));
        assert!(s["config"]["show"].get("nope").is_none());
        a.set_config(&json!({"left": {"short": "SCC", "logo": "x"}})).unwrap();
        let s = a.state();
        assert_eq!((&s["names"]["left"], &s["names"]["right"], &s["config"]["left"]["logo"]), (&json!("SCC"), &json!("AWAY"), &json!("")));
        a.set_config(&json!({"rules": {"period_secs": 480}})).unwrap();
        let c = a.config.get();
        assert_eq!((&c["ruleset"], &c["rules"]["period_secs"], &c["rules"]["periods"]), (&json!("custom"), &json!(480), &json!(2)));
        assert!(a.set_config(&json!({"rules": {"period_secs": "x"}})).is_err());
        assert!(a.set_config(&json!({"ruleset": "x"})).is_err());
        let f = a.engine_snapshot()["fields"].clone();
        assert_eq!((&f["clock"], &f["left_timeouts"], &f["shot"]), (&json!("20:00"), &json!(4), &json!("30")));
        assert_eq!(a.engine_snapshot()["series"]["left"], json!({"name": ""}));
        a.stop();
    }

    #[test]
    fn globals_teams_and_no_teams() {
        let dir = tempfile::tempdir().unwrap();
        let a = open(dir.path());
        let fetch = |_: &str| Err::<Vec<u8>, String>("no".into());
        a.apply_global(&json!({"left": {"name": "Saints", "short": "SCC", "color": "#0a5"}, "right": {}}), &fetch).unwrap();
        assert_eq!(a.state()["config"]["left"]["short"], "SCC");
        assert!(a.apply_global(&json!({}), &fetch).is_err());
        a.act(&json!({"do": "score", "side": "left", "value": 9})).unwrap();
        a.swap_sides();
        let s = a.state();
        assert_eq!((&s["config"]["right"]["short"], &s["game"]["right"]["score"], &s["names"]["left"]), (&json!("SCC"), &json!(9), &json!("HOME")));
        a.stop();
    }
}
