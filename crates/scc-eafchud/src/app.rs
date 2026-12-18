//! Port of apps/eafchud/eafchud/app.py: the EA FC HUD, the player cams on the
//! EAFC overlay.
//!
//! EA SPORTS FC has no data to read, so this "HUD" is the match's two teams
//! (as the GFX Engine's Global has them: it follows Global), the players'
//! cams and their names, and HALF TIME. It sends them to the GFX Engine as
//! the "EA FC HUD" table, which the EAFC Overlay graphic reads:
//!
//! ```text
//! cam_left / cam_right           the cam pages (web page layers)
//! cam_left_has / cam_right_has   "1" when a cam is there
//! left_typed / right_typed       a team's player's name, typed in their Player Cam or here
//! half                           "1" after HALF TIME
//! ```
//!
//! Its pages: /control (the control panel), /overlay (the whole EAFC overlay,
//! 1920x1080), /cam?box=left|right (one cam box's cam).

use crate::cams::{clean_name, team_key, team_key_v, text, Hub};
use crate::config;
use parking_lot::Mutex;
use scc_core::http::{self, Req, Resp, Server};
use scc_core::log::Log;
use scc_core::pyjson::{py_str, truthy};
use scc_core::signal::Signal;
use scc_core::store::JsonStore;
use scc_core::util::{get, now};
use scc_shared::cams::{wait_secs, OrderedMap};
use scc_shared::enginelink::{self, EngineLink, Options};
use scc_shared::remoteaccess::{self, WatchStop};
use scc_shared::updater::Updater;
use scc_shared::{appearance, perf};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

pub const SOURCE: &str = "EA FC HUD";
pub const SIDES: [&str; 2] = ["left", "right"];
pub const CAM_PATHS: [&str; 4] = ["/api/cam/poll", "/api/cam/send", "/api/cam/list", "/api/cam/report"];

/// `PAGES`: a path -> a redirect ("/...") or the web file it serves.
pub fn page(path: &str) -> Option<&'static str> {
    match path {
        "/" | "/start" => Some("/control"),
        "/control" => Some("control.html"),
        "/cam" => Some("cam.html"),
        "/overlay" => Some("overlay.html"),
        _ => None,
    }
}

pub struct EafcApp {
    pub config: Arc<JsonStore>,
    pub updater: Updater,
    pub cams: Hub,
    pub engine: Arc<EngineLink>,
    pub log: Arc<Log>,
    pub data_dir: PathBuf,
    pub web_dir: PathBuf,
    /// `self.version` + `self._cond`.
    pub changes: Signal,
    cams_key: Mutex<Option<String>>,
    /// (an overlay page's cam box -> what it last said: playing / why not)
    reports: Mutex<OrderedMap<(String, String)>>,
    stopped: AtomicBool,
    server: Mutex<Option<(Server, String)>>,
    browser_watch: Mutex<Option<WatchStop>>,
}

fn obj_or_empty(v: Value) -> Value {
    if v.is_object() {
        v
    } else {
        json!({})
    }
}

impl EafcApp {
    /// `EafcApp(config)`: `data_dir` is data/eafchud (logos/ under it).
    pub fn new(config: JsonStore, data_dir: PathBuf, web_dir: PathBuf) -> Arc<EafcApp> {
        let config = Arc::new(config);
        let log = scc_core::log::get(config::FOLDER);
        let app = Arc::new_cyclic(|me: &Weak<EafcApp>| {
            let (c_load, c_save) = (config.clone(), config.clone());
            let (w_snap, w_apply) = (me.clone(), me.clone());
            let opts = Options {
                source: SOURCE.into(),
                game: "eafc".into(),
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
                swap: Some(Box::new(|| {})), // (the teams are Global's: nothing of its own to swap)
            }
            .log_to(log.clone());
            EafcApp {
                config: config.clone(),
                updater: Updater::new(data_dir.clone(), Some(log.clone())),
                cams: Hub::new(log.clone()),
                engine: EngineLink::start(opts),
                log: log.clone(),
                data_dir: data_dir.clone(),
                web_dir,
                changes: Signal::new(),
                cams_key: Mutex::new(None),
                reports: Mutex::new(OrderedMap::default()),
                stopped: AtomicBool::new(false),
                server: Mutex::new(None),
                browser_watch: Mutex::new(None),
            }
        });
        let w = Arc::downgrade(&app);
        std::thread::Builder::new()
            .name("eafc-watch-cams".into())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_millis(500));
                let Some(a) = w.upgrade() else { return };
                if a.stopped.load(Ordering::SeqCst) {
                    return;
                }
                a.watch_cams_once();
            })
            .expect("thread");
        app
    }

    pub fn cfg(&self) -> Value {
        self.config.get()
    }

    // --- the teams and their cams ---------------------------------------------

    /// Which Global side a team is ("left" / "right"), or None when it isn't playing.
    pub fn side_of(&self, team: &str, cfg: &Value) -> Option<&'static str> {
        let key = team_key(team);
        SIDES.iter().copied().find(|s| !key.is_empty() && team_key_v(get(get(cfg, s), "name").into()) == key)
    }

    /// The match's two teams, for Player Cam's logo picker.
    pub fn teams(&self, cfg: &Value) -> Vec<Value> {
        SIDES
            .iter()
            .filter(|s| truthy(get(get(cfg, s), "name")))
            .map(|s| {
                let t = get(cfg, s);
                json!({"side": s, "name": get(t, "name"), "short": get(t, "short"), "logo": get(t, "logo"), "color": get(t, "color")})
            })
            .collect()
    }

    /// Each Global side's cam and player.
    pub fn match_cams(&self, cfg: &Value) -> Value {
        let pubs = self.cams.publishers();
        let hidden: Vec<String> =
            get(get(cfg, "cams"), "hidden").as_array().map(|a| a.iter().map(|t| team_key_v(Some(t))).collect()).unwrap_or_default();
        let mut out = Map::new();
        for s in SIDES {
            let t = get(cfg, s);
            let key = team_key_v(Some(get(t, "name")));
            let cam = pubs.iter().rev().find(|p| !key.is_empty() && team_key_v(p.get("team")) == key);
            let mut typed = clean_name(&text(get(cfg, "names").get(&key)));
            if typed.is_empty() {
                typed = cam.map(|c| text(c.get("name"))).unwrap_or_default();
            }
            let name = if !typed.is_empty() {
                json!(typed)
            } else if truthy(get(t, "player")) {
                get(t, "player").clone()
            } else {
                get(t, "name").clone()
            };
            out.insert(
                s.into(),
                json!({"cam": cam.map(|c| json!({"id": c["id"], "label": c["label"]})), "typed": typed, "name": name,
                       "hidden": !key.is_empty() && hidden.contains(&key),
                       "player_cam_name": cam.map(|c| c["name"].clone()).unwrap_or(json!(""))}),
            );
        }
        Value::Object(out)
    }

    /// The two cam boxes at the bottom: {"left": side of the team there, ...}.
    /// Global left starts on the left; HALF TIME swaps them.
    pub fn boxes(&self, cfg: &Value) -> [(&'static str, &'static str); 2] {
        if truthy(get(cfg, "half")) {
            [("left", "right"), ("right", "left")]
        } else {
            [("left", "left"), ("right", "right")]
        }
    }

    fn side_in_box(&self, b: &str, cfg: &Value) -> &'static str {
        self.boxes(cfg).iter().find(|(x, _)| *x == b).map(|(_, s)| *s).unwrap_or("left")
    }

    /// The cam showing in a box (left / right): {"id", "side", "name"} or None.
    pub fn box_cam(&self, b: &str, cfg: &Value, matched: Option<&Value>) -> Value {
        let owned;
        let m = match matched {
            Some(m) => m,
            None => {
                owned = self.match_cams(cfg);
                &owned
            }
        };
        let side = self.side_in_box(b, cfg);
        let ms = get(m, side);
        let on = get(cfg, "cams").get("on").map(truthy).unwrap_or(true);
        if !on || truthy(get(ms, "hidden")) || !truthy(get(ms, "cam")) {
            return Value::Null;
        }
        json!({"id": ms["cam"]["id"], "side": side, "name": ms["name"]})
    }

    /// HALF TIME: the cams and their names change ends (pressed again: back).
    pub fn half_time(&self, on: Option<&Value>) -> std::io::Result<()> {
        let half = match on {
            None | Some(Value::Null) => !truthy(get(&self.cfg(), "half")),
            Some(v) => truthy(v),
        };
        self.config.update(&json!({"half": half}))?;
        self.log.info(if half {
            "HALF TIME: the cams and names have changed ends"
        } else {
            "First half: the cams and names are back"
        });
        self.changed();
        Ok(())
    }

    /// A team's player's name typed here ("" goes back to their Player Cam's).
    pub fn set_name(&self, side: &str, name: Option<&Value>) -> Result<(), String> {
        let cfg = self.cfg();
        let key = team_key_v(Some(get(get(&cfg, side), "name")));
        if key.is_empty() {
            return Err("That side has no team yet (set the teams in the GFX Engine's Global)".into());
        }
        let mut names = get(&cfg, "names").as_object().cloned().unwrap_or_default();
        let name = clean_name(&text(name));
        if !name.is_empty() {
            names.insert(key, json!(name));
        } else {
            names.shift_remove(&key);
        }
        self.config.update(&json!({"names": names})).map_err(|e| e.to_string())?;
        self.changed();
        Ok(())
    }

    pub fn set_hidden(&self, side: &str, hidden: bool) -> Result<(), String> {
        let cfg = self.cfg();
        let key = team_key_v(Some(get(get(&cfg, side), "name")));
        if key.is_empty() {
            return Ok(());
        }
        let mut now: Vec<Value> = get(get(&cfg, "cams"), "hidden")
            .as_array()
            .map(|a| a.iter().filter(|t| team_key_v(Some(t)) != key).cloned().collect())
            .unwrap_or_default();
        if hidden {
            now.push(json!(key));
        }
        self.config.update(&json!({"cams": {"hidden": now}})).map_err(|e| e.to_string())?;
        self.changed();
        Ok(())
    }

    /// A cam connecting or leaving changes the overlay (`_watch_cams`, every 0.5 s).
    fn watch_cams_once(&self) {
        let key = scc_core::pyjson::dumps(&Value::Array(
            self.cams.publishers().iter().map(|p| json!([p["id"], p["team"], p["name"]])).collect(),
        ));
        let changed = {
            let mut k = self.cams_key.lock();
            if k.as_deref() != Some(key.as_str()) {
                *k = Some(key);
                true
            } else {
                false
            }
        };
        if changed {
            self.changed();
        }
    }

    // --- what the pages see ---------------------------------------------------

    fn port(&self, cfg: &Value) -> u16 {
        match &*self.server.lock() {
            Some((s, _)) => s.port,
            None => scc_core::util::int(get(cfg, "http_port"), 8789) as u16,
        }
    }

    pub fn info(&self) -> Value {
        let cfg = self.cfg();
        let port = self.port(&cfg);
        let lan = if self.network(&cfg) { Some(scc_core::util::lan_ip()) } else { None };
        json!({"port": port, "lan_url": lan.map(|l| format!("http://{}:{}", l, port)),
               "network": truthy(get(&cfg, "allow_network")), "update": self.updater.info(),
               "data_dir": self.data_dir.to_string_lossy(), "engine": self.engine.status()})
    }

    pub fn state(&self) -> Value {
        let cfg = self.cfg();
        let m = self.match_cams(&cfg);
        let boxes: Map<String, Value> = SIDES.iter().map(|b| (b.to_string(), self.box_cam(b, &cfg, Some(&m)))).collect();
        let cams: Vec<Value> = self
            .cams
            .publishers()
            .into_iter()
            .map(|mut c| {
                let side = self.side_of(&text(c.get("team")), &cfg);
                c["side"] = json!(side);
                c
            })
            .collect();
        json!({"config": cfg, "app": self.info(), "teams": self.teams(&cfg), "match": m, "boxes": boxes,
               "game": "eafc", "cams": cams, "now": now()})
    }

    /// Cam messages (also from other PCs on the network).
    pub fn cam_post(&self, path: &str, body: &Value, client: Option<&str>) -> Result<Value, String> {
        match path {
            "/api/cam/poll" => {
                let mut team = body.get("team").filter(|t| !t.is_null()).cloned();
                if let Some(t) = &team {
                    if truthy(t) {
                        let cfg = self.cfg();
                        if let Some(side) = self.side_of(&text(Some(t)), &cfg) {
                            team = Some(get(get(&cfg, side), "name").clone()); // (kept as Global has it)
                        }
                    }
                }
                let wait = wait_secs(body.get("wait"), 20.0)?;
                let peer = text(body.get("id"));
                let label = body.get("label").filter(|l| !l.is_null());
                let mut result = self.cams.poll(&peer, team.as_ref(), body.get("name"), label, wait)?;
                let cfg = self.cfg();
                result["teams"] = json!(self.teams(&cfg)); // (Player Cam's logo picker)
                if truthy(&result["team"]) {
                    let side = self.side_of(&text(Some(&result["team"])), &cfg);
                    result["side"] = json!(side);
                    let on_air = side.is_some()
                        && SIDES.iter().any(|x| {
                            let b = self.box_cam(x, &cfg, None);
                            truthy(&b) && b["side"].as_str() == side
                        });
                    result["on_air"] = json!(on_air);
                }
                Ok(result)
            }
            "/api/cam/send" => {
                self.cams.send(&text(body.get("to")), &text(body.get("from")), body.get("data").unwrap_or(&Value::Null), client)?;
                Ok(json!({"ok": true}))
            }
            "/api/cam/list" => {
                // The cams connected now, for the GFX Engine's Camera Control Room.
                let cfg = self.cfg();
                let names: Vec<(String, Value)> =
                    self.cams.publishers().into_iter().map(|c| (text(c.get("id")), c["name"].clone())).collect();
                let name_of = |id: &str| names.iter().rev().find(|(i, _)| i == id).map(|(_, n)| n.clone()).unwrap_or(json!(""));
                let cams: Vec<Value> = self
                    .cams
                    .all_cams()
                    .into_iter()
                    .map(|c| {
                        let id = text(c.get("id"));
                        let n = name_of(&id);
                        json!({"id": c["id"], "label": c["label"], "team": c["team"], "name": n, "riot_id": n, "player": n,
                               "side": self.side_of(&text(c.get("team")), &cfg).unwrap_or("")})
                    })
                    .collect();
                Ok(json!({"game": "eafc", "cams": cams}))
            }
            "/api/cam/report" => {
                self.cam_report(body)?;
                Ok(json!({"ok": true}))
            }
            _ => Err(format!("'{}'", path)),
        }
    }

    /// An overlay page saying how a cam box is doing: "playing", or
    /// "failed:<why>". Logged once each.
    pub fn cam_report(&self, body: &Value) -> Result<(), String> {
        let cam: String = text(body.get("cam")).chars().take(64).collect();
        let b = text(body.get("box"));
        let state: String = text(body.get("state")).chars().take(60).collect();
        if !SIDES.contains(&b.as_str()) || cam.is_empty() || state.is_empty() {
            return Err("Bad report".into());
        }
        let id: String = text(body.get("id")).chars().take(64).collect();
        let key = format!("{}\u{0}{}", id, b);
        {
            let mut r = self.reports.lock();
            if r.get(&key) == Some(&(cam.clone(), state.clone())) {
                return Ok(());
            }
            r.insert(&key, (cam.clone(), state.clone()));
            while r.len() > 40 {
                r.0.remove(0);
            }
        }
        let team = self
            .cams
            .all_cams()
            .into_iter()
            .find(|p| text(p.get("id")) == cam)
            .map(|p| text(p.get("team")))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "a team".into());
        if state == "playing" {
            self.log.info(format!("Overlay: {}'s cam is playing in the {} box", team, b));
        } else {
            let why = state.split_once(':').map(|x| x.1.to_string()).unwrap_or_else(|| state.clone());
            self.log.warn(format!(
                "Overlay: no picture from {}'s cam ({} after 10 s), trying again. The player's PC and this PC must reach each other on the network (firewall: allow SCC Player Cam and SCC Broadcast Engine)",
                team,
                if why.is_empty() { "no connection" } else { &why }
            ));
        }
        Ok(())
    }

    // --- the SCC GFX Engine -----------------------------------------------------

    fn network(&self, cfg: &Value) -> bool {
        remoteaccess::wants_network() || truthy(get(cfg, "allow_network"))
    }

    /// What the GFX Engine gets: the cam boxes, the typed names and HALF TIME.
    pub fn engine_snapshot(&self) -> Value {
        let cfg = self.cfg();
        let m = self.match_cams(&cfg);
        let port = self.port(&cfg);
        let ip = if self.network(&cfg) { Some(scc_core::util::lan_ip()) } else { None };
        let base = format!("http://{}:{}", ip.as_deref().unwrap_or("127.0.0.1"), port);
        let mut f = Map::new();
        f.insert("half".into(), json!(if truthy(get(&cfg, "half")) { "1" } else { "" }));
        for s in SIDES {
            f.insert(format!("{}_typed", s), m[s]["typed"].clone());
            f.insert(format!("{}_team", s), get(get(&cfg, s), "name").clone());
        }
        for (b, side) in self.boxes(&cfg) {
            let cam = self.box_cam(b, &cfg, Some(&m));
            f.insert(format!("cam_{}_has", b), json!(if truthy(&cam) { "1" } else { "" }));
            f.insert(format!("cam_{}", b), json!(format!("{}/cam?box={}", base, b)));
            f.insert(format!("cam_{}_team", b), get(get(&cfg, side), "name").clone());
        }
        // The game HUD's overlay (the bug and both cam boxes): added to the engine's graphics.
        let hud = json!({"port": port, "network": ip.is_some(),
                         "graphics": [{"id": "hud", "name": "In-game HUD", "path": "/overlay", "kind": "overlay"}]});
        json!({"fields": f, "series": {}, "hud": hud})
    }

    /// The GFX Engine's teams (names, short names, logos, colours, each one's player 1) into the HUD.
    pub fn engine_apply_global(&self, g: &Value, fetch: &enginelink::Fetch) -> Result<String, String> {
        let mut done = Vec::new();
        let mut rosters: Map<String, Value> = Map::new();
        let got = (|| -> Result<Map<String, Value>, String> {
            let body = fetch(&format!("{}/api/roster/links", self.engine.url()))?;
            let reply = scc_core::pyjson::loads(&String::from_utf8_lossy(&body))
                .map_err(|e| format!("Expecting value: line {} column {} (char {})", e.line(), e.column(), e.column().saturating_sub(1)))?;
            let sides = reply.get("sides").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
            let mut out = Map::new();
            for s in SIDES {
                let mut names = Vec::new();
                let members = sides.get(s).filter(|v| truthy(v)).and_then(|t| t.get("members")).and_then(Value::as_array).cloned().unwrap_or_default();
                for m in members {
                    let n = m.get("name").ok_or("'name'")?;
                    let i = m.get("ign").ok_or("'ign'")?;
                    if truthy(n) || truthy(i) {
                        names.push(if truthy(n) { n.clone() } else { i.clone() });
                    }
                }
                out.insert(s.into(), Value::Array(names));
            }
            Ok(out)
        })();
        match got {
            Ok(r) => rosters = r,
            Err(e) => self.log.warn(format!("Couldn't fetch the teams' players from the GFX Engine: {}", e)),
        }
        let logos = config::logo_dir(&self.data_dir);
        let mut changes = Map::new();
        for side in SIDES {
            let t = g.get(side).filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
            let short: String = text(t.get("short")).chars().take(8).collect();
            let player = rosters.get(side).and_then(Value::as_array).and_then(|a| a.first().cloned()).unwrap_or(json!(""));
            let mut team = json!({"name": t.get("name").filter(|v| truthy(v)).cloned().unwrap_or(json!("")), "short": short,
                                  "color": t.get("color").filter(|v| truthy(v)).cloned().unwrap_or(json!("")),
                                  "player": player, "logo": ""});
            if truthy(get(&t, "logo_url")) {
                let label = [text(t.get("short")), text(t.get("name"))].into_iter().find(|x| !x.is_empty()).unwrap_or_else(|| side.into());
                let r = fetch(&py_str(&t["logo_url"])).and_then(|blob| {
                    enginelink::save_logo_bytes(&logos, &format!("engine-{}-{}", side, label), &blob).map_err(|e| enginelink::py_oserror(&e))
                });
                match r {
                    Ok(name) => team["logo"] = json!(format!("logos/{}", name)),
                    Err(e) => self.log.warn(format!("Couldn't fetch the {} logo from the GFX Engine: {}", side, e)),
                }
            }
            if truthy(&team["name"]) {
                done.push(format!("{}: {}", side, py_str(&team["name"])));
            }
            changes.insert(side.into(), team);
        }
        // (the bug's top line: the tournament and its stage)
        let event: String = text(g.get("event")).chars().take(80).collect();
        let stage: String = text(g.get("stage")).chars().take(80).collect();
        changes.insert("event".into(), json!(event));
        changes.insert("stage".into(), json!(stage));
        if done.is_empty() {
            let _ = self.config.update(&json!({"event": event, "stage": stage}));
            return Err("The engine's Global configuration has no teams yet".into());
        }
        self.config.update(&Value::Object(changes)).map_err(|e| e.to_string())?;
        self.changed();
        Ok(done.join(", "))
    }

    // --- changes ----------------------------------------------------------------

    /// `app.wait(timeout)`.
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

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(w) = self.browser_watch.lock().take() {
            w.set();
        }
        self.engine.stop();
        if let Some((s, _)) = self.server.lock().take() {
            s.stop();
        }
        self.changes.bump();
    }

    pub fn host(&self) -> String {
        let cfg = self.cfg();
        if self.network(&cfg) {
            "0.0.0.0".into()
        } else {
            text(Some(get(&cfg, "http_host")))
        }
    }

    pub fn set_network(self: &Arc<Self>, on: bool) -> std::io::Result<()> {
        self.config.update(&json!({"allow_network": on}))?;
        self.restart_server();
        self.log.info(if on {
            "Other PCs on the network can now reach the HUD (Player Cams, the GFX Engine's outputs)"
        } else {
            "The HUD is now only reachable from this PC: Player Cams on other PCs can't connect"
        });
        self.changed();
        Ok(())
    }

    // --- the web server -------------------------------------------------------------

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

    /// Starts the web server (an error when the port is taken).
    pub fn start_server(self: &Arc<Self>) -> std::io::Result<u16> {
        let port = scc_core::util::int(get(&self.cfg(), "http_port"), 8789) as u16;
        let host = self.host();
        let server = self.bind(&host, port)?;
        let port = server.port;
        *self.server.lock() = Some((server, host));
        let w = Arc::downgrade(self);
        // (browser control switched on or off in SCC Broadcast Engine: listen on the network, or stop)
        *self.browser_watch.lock() = Some(remoteaccess::watch(
            move || {
                if let Some(a) = w.upgrade() {
                    a.restart_server();
                }
            },
            2.0,
        ));
        self.log.info(format!("EA FC HUD {} running - control panel http://localhost:{}/control", self.updater.current, port));
        self.log.info(format!("Game HUD overlay (OBS browser source, 1920x1080): http://localhost:{}/overlay", port));
        Ok(port)
    }

    /// `Server.restart(host)`: listens again on the same port when the host changed.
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
            match self.bind(&host, port) {
                Ok(s) => {
                    *slot = Some((s, host));
                    return;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(30)),
            }
        }
        self.log.error(format!("Couldn't listen on port {} again ({})", port, host));
    }

    /// The handler (`do_GET` / `do_POST` / `do_OPTIONS`).
    pub fn handle(self: &Arc<Self>, mut req: Req) -> Resp {
        if req.method == "OPTIONS" {
            return Resp::options();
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
            "/api/stream" => return self.stream(),
            "/api/engine" => return Resp::json(&self.engine.status()),
            "/api/log" => {
                let after = req.q("after").and_then(|a| a.trim().parse::<u64>().ok()).unwrap_or(0);
                return Resp::json(&json!({"lines": self.log.since(after)}));
            }
            _ => {}
        }
        match config::web_file(&self.web_dir, &self.data_dir, &scc_core::util::unquote(&path)) {
            Some(full) => Resp::file(&full),
            None => Resp::not_found(),
        }
    }

    /// Server-sent events: the state, whenever it changes (the cam pages).
    fn stream(self: &Arc<Self>) -> Resp {
        let w = Arc::downgrade(self);
        Resp::sse(move |tx| {
            let mut last: Option<(u64, u64)> = None;
            let mut sent = 0.0f64;
            loop {
                let Some(app) = w.upgrade() else { return };
                if app.stopped.load(Ordering::SeqCst) {
                    return;
                }
                let key = (app.version(), app.config.version());
                let t = scc_core::util::monotonic();
                if Some(key) != last || t - sent >= 5.0 {
                    last = Some(key);
                    sent = t;
                    if !tx.event(&app.state()) {
                        return;
                    }
                }
                if tx.closed() {
                    return;
                }
                app.wait(1.0);
            }
        })
        .set_header("Connection", "close")
    }

    fn body(req: &Req) -> Result<Value, String> {
        req.json()
    }

    fn do_post(self: &Arc<Self>, req: &Req) -> Resp {
        let path = req.path.as_str();
        if CAM_PATHS.contains(&path) {
            // (players' Player Cams and the overlay's cam pages, from any PC)
            let r = Self::body(req).and_then(|b| self.cam_post(path, &obj_or_empty(b), Some(&req.client)));
            return match r {
                Ok(v) => Resp::json(&v),
                Err(e) => Resp::error(e, 400),
            };
        }
        if path == "/api/half" {
            // (HALF TIME: also from the GFX Engine's Control on another PC)
            let r = Self::body(req).and_then(|b| self.half_time(obj_or_empty(b).get("on")).map_err(|e| e.to_string()));
            return match r {
                Ok(()) => Resp::json(&json!({"ok": true, "half": truthy(get(&self.cfg(), "half"))})),
                Err(e) => Resp::error(e, 400),
            };
        }
        if let Some(r) = appearance::handle(req, &self.data_dir) {
            return r;
        }
        if !scc_core::util::is_local(&req.client) {
            return Resp::error("settings can only be changed on the HUD's own PC", 403);
        }
        let r = (|| -> Result<Option<Resp>, String> {
            let body = Self::body(req)?;
            if !body.is_object() {
                return Err(format!(
                    "'{}' object has no attribute 'get'",
                    match body {
                        Value::Array(_) => "list",
                        Value::String(_) => "str",
                        Value::Number(ref n) if n.is_f64() => "float",
                        Value::Number(_) => "int",
                        Value::Bool(_) => "bool",
                        _ => "NoneType",
                    }
                ));
            }
            let side = body.get("side").filter(|s| !s.is_null());
            let side_s = match side {
                None => None,
                Some(Value::String(s)) if SIDES.contains(&s.as_str()) => Some(s.clone()),
                Some(_) => return Err("side must be left or right".into()),
            };
            // (Python: cfg[None] is a KeyError, said as "None")
            let need_side = || side_s.clone().ok_or_else(|| "None".to_string());
            if path.starts_with("/api/engine/") {
                return Ok(Some(match self.engine.handle("POST", path, &body) {
                    None => Resp::not_found(),
                    Some(Ok(v)) => Resp::json(&v),
                    Some(Err(e)) => Resp::error(e.to_string(), 400),
                }));
            }
            match path {
                "/api/name" => self.set_name(&need_side()?, body.get("name"))?,
                "/api/cam/hide" => self.set_hidden(&need_side()?, truthy(get(&body, "hidden")))?,
                "/api/cams" => {
                    self.config.update(&json!({"cams": {"on": truthy(get(&body, "on"))}})).map_err(|e| e.to_string())?;
                    self.changed();
                }
                "/api/network" => self.set_network(truthy(get(&body, "on"))).map_err(|e| e.to_string())?,
                "/api/update/check" => self.updater.check(),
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
}

/// What the app keeps of a running EA FC HUD.
pub struct Part {
    pub app: Arc<EafcApp>,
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
        perf::report(Some("eafc"), false)
    }
}
