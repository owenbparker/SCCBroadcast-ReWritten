//! Port of apps/codhud/codhud/app.py's web server: `make_handler` (every
//! route, the overlay's event stream), `Server` and `TlsServer` (http and
//! its https twin, restarted on a new host), `start(app)`, and the helpers
//! beside them (`web_file`, `check_gfx`, `is_gfx`, `find_gfx`).

use crate::app::{py_iter, HudApp};
use crate::config::{defaults, Dirs};
use crate::py::PyErr;
use crate::{fonts, mapbans, startpick};
use scc_core::http::{self, Req, Resp, Server};
use scc_core::pyjson::{py_str, truthy};
use scc_core::util::{get, s, unquote};
use scc_hudbuilder::{embed as hud_builder, hudedit};
use scc_shared::{appearance, remoteaccess};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

pub const PAGES: [(&str, &str); 4] = [("/start", "start.html"), ("/observer", "observer.html"), ("/control", "control.html"), ("/overlay", "overlay.html")];

/// The HTTP server and its https twin (`Server`).
pub struct Servers {
    pub http: Server,
    pub https: Option<Server>,
    pub host: String,
    pub port: u16,
    /// The https port when it's serving (`https_port if httpsd`).
    pub https_port: Option<u16>,
    want_https: Option<u16>,
}

impl Servers {
    pub fn stop(&self) {
        self.http.stop();
        if let Some(s) = &self.https {
            s.stop();
        }
    }
}

/// `web_file(rel)`: path on disk for a URL path; uploaded logos are served
/// as logos/..., everything else comes from the web folder. Paths that
/// climb out are refused.
pub fn web_file(dirs: &Dirs, rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    let rel = rel.trim_start_matches('/');
    match rel.strip_prefix("logos/") {
        Some(r) => scc_core::paths::safe_join(&dirs.logos(), r),
        None => scc_core::paths::safe_join(&dirs.web, rel),
    }
}

/// `is_gfx(state)`: a GFX Controller's /api/state (not another Observer
/// Client's).
pub fn is_gfx(state: &Value) -> bool {
    state.is_object() && state.get("config").is_some() && state.get("scanner").is_some() && state.get("role") != Some(&json!("observer"))
}

/// `check_gfx(text)`: Observer Client: can this PC reach the GFX PC's HUD at text?
pub fn check_gfx(text: &str) -> Value {
    let base = match crate::overlay_window::gfx_base_url(text) {
        Ok(b) => b,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    let got = crate::net::request(crate::net::direct(false), "GET", &format!("{}/api/state", base), &[], None, 3.0)
        .map_err(|e| e.reason())
        .and_then(|b| {
            let text = String::from_utf8_lossy(&b);
            scc_core::pyjson::loads(&text).map_err(|e| scc_core::pyjson::loads_error(&text).unwrap_or_else(|| e.to_string()))
        });
    let ok = match got {
        Ok(v) => is_gfx(&v),
        Err(reason) => {
            return json!({"ok": false, "error": format!(
                "Can't reach the HUD at {} ({}). Check the address, that CoD HUD is running there, and that \"Let other PCs on the network read the HUD\" is ticked.",
                base, reason)})
        }
    };
    if ok {
        json!({"ok": true, "overlay": format!("{}/overlay", base)})
    } else {
        json!({"ok": false, "error": format!("{} isn't a CoD HUD (or it's an Observer Client)", base)})
    }
}

/// `find_gfx(port)`.
pub fn find_gfx(port: u16, log: &scc_core::log::Log) -> Vec<Value> {
    let mut out = Vec::new();
    for hit in crate::discover::find_huds(port, &is_gfx, 0.35, None) {
        let m = get(get(&hit["state"], "config"), "match");
        let teams: Vec<String> = ["left", "right"].iter().map(|sd| get(get(m, sd), "name")).filter(|t| truthy(t)).map(py_str).collect();
        out.push(json!({"ip": hit["ip"], "overlay": format!("{}/overlay", s(&hit["url"])), "teams": teams.join(" vs ")}));
    }
    let ips: String = out.iter().map(|h| format!(", {}", s(&h["ip"]))).collect();
    log.info(format!("Looked for the HUD on the network: {} found{}", out.len(), ips));
    out
}

fn is_local(addr: &str) -> bool {
    addr == "127.0.0.1" || addr == "::1" || addr.starts_with("127.")
}

fn raw(body: &str, status: u16) -> Resp {
    Resp::send(body.to_string(), "application/json", status)
}

fn not_found() -> Resp {
    raw(r#"{"error": "not found"}"#, 404)
}

fn err400(e: impl std::fmt::Display) -> Resp {
    Resp::json_status(&json!({"error": e.to_string()}), 400)
}

/// `_file(rel, path)`: the file with its type, or 404.
fn file(path: Option<PathBuf>) -> Resp {
    let Some(path) = path else { return not_found() };
    match std::fs::read(&path) {
        Ok(b) => Resp::send(b, &mime(&path), 200),
        Err(_) => not_found(),
    }
}

/// `mimetypes.guess_type(path)[0] or "application/octet-stream"` (with
/// `.ttf` as font/ttf).
fn mime(path: &Path) -> String {
    http::mime_for(path)
}

/// Python's `AttributeError` for `body.get` on something that isn't a dict.
fn no_get(v: &Value) -> PyErr {
    PyErr::new("AttributeError", format!("'{}' object has no attribute 'get'", crate::py::type_name(v)))
}

/// Python's `int(text)` for a query value.
fn int_q(t: &str) -> Option<i64> {
    mapbans::py_int_str(t)
}

impl HudApp {
    fn bind(self: &Arc<Self>, host: &str, port: u16, tls: Option<(&Path, &Path)>) -> std::io::Result<Server> {
        let w: Weak<HudApp> = Arc::downgrade(self);
        let handler: http::Handler = Arc::new(move |req: Req| match w.upgrade() {
            Some(app) => app.handle(req),
            None => Resp::error("the HUD stopped", 503),
        });
        match tls {
            Some((c, k)) => http::serve_tls(host, port, c, k, handler),
            None => http::serve(host, port, handler),
        }
    }

    /// `Server._start(host)`: http, and https beside it when it can.
    fn start_servers(self: &Arc<Self>, host: &str, port: u16, https_port: Option<u16>) -> std::io::Result<Servers> {
        let httpd = self.bind(host, port, None)?;
        let mut https = None;
        if let Some(hp) = https_port {
            let hosts = vec!["localhost".to_string(), "127.0.0.1".to_string(), scc_core::util::lan_ip()];
            if let Some((c, k)) = crate::tls::ensure_cert(&self.dirs.data.join("certs"), &hosts, &self.log) {
                match self.bind(host, hp, Some((&c, &k))) {
                    Ok(s) => https = Some(s),
                    Err(e) => self.log.warn(format!(
                        "Couldn't start https on port {} ({}); cam links won't show on other PCs",
                        hp,
                        scc_shared::enginelink::py_oserror(&e)
                    )),
                }
            }
        }
        let https_on = https.as_ref().map(|s| s.port);
        Ok(Servers { port: httpd.port, http: httpd, https, host: host.to_string(), https_port: https_on, want_https: https_port })
    }

    /// `Server.restart(host)`.
    pub fn restart_server(self: &Arc<Self>) {
        let host = self.host();
        let mut slot = self.server.lock();
        let Some(old) = slot.take() else { return };
        if old.host == host {
            *slot = Some(old);
            return;
        }
        let (port, want) = (old.port, old.want_https);
        old.stop();
        drop(old);
        // (the old listener closes on the server's own thread: try for a moment)
        for _ in 0..100 {
            match self.start_servers(&host, port, want) {
                Ok(s) => {
                    *slot = Some(s);
                    return;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(30)),
            }
        }
        self.log.error(format!("Couldn't listen on port {} again ({})", port, host));
    }

    /// `set_network(enabled)`.
    pub fn set_network(self: &Arc<Self>, on: bool) -> Result<(), PyErr> {
        self.config.update(&json!({"allow_network": on})).map_err(|e| crate::py::oserror(&e, &self.config.path))?;
        self.restart_server();
        self.log.info(if on {
            "Other PCs on your network can now load the overlay and connect their cams"
        } else {
            "The overlay is now only reachable from this PC"
        });
        Ok(())
    }

    /// The handler (`do_GET` / `do_POST` / `do_OPTIONS`).
    pub fn handle(self: &Arc<Self>, mut req: Req) -> Resp {
        match req.method.as_str() {
            "OPTIONS" => Resp::new(204)
                .header("Access-Control-Allow-Origin", "*")
                .header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
                .header("Access-Control-Allow-Headers", "Content-Type")
                .header("Access-Control-Allow-Private-Network", "true")
                .header("Content-Length", "0"),
            "GET" | "POST" => {
                // A browser on another device: this PC's browser code first.
                let allow = truthy(&self.config.key("allow_network"));
                if let Some(r) = remoteaccess::handle(&mut req, allow) {
                    return r;
                }
                if req.method == "GET" {
                    self.do_get(&req)
                } else {
                    self.do_post(&req)
                }
            }
            _ => Resp::error(format!("Unsupported method ({})", scc_core::util::quote(&req.method)), 501),
        }
    }

    fn do_get(self: &Arc<Self>, req: &Req) -> Resp {
        let path = req.path.as_str();
        let data = &self.dirs.data;
        if let Some(r) = appearance::handle(req, data) {
            return r;
        }
        if let Some(r) = hudedit::handle(req, data) {
            return r;
        }
        if let Some(r) = startpick::handle(req, data) {
            return r;
        }
        let q = |k: &str| req.qs().get(k).and_then(|v| v.first().cloned());
        if path == "/api/observer/check" || path == "/api/observer/find" {
            // Observer Client: finding the GFX PC's HUD (from this PC only).
            if !is_local(&req.client) {
                return raw(r#"{"error": "forbidden"}"#, 403);
            }
            if path.ends_with("check") {
                return Resp::json(&check_gfx(&q("url").unwrap_or_default()));
            }
            let port = scc_core::util::int(&self.config.key("http_port"), 8780) as u16;
            return Resp::json(&json!({"huds": find_gfx(port, &self.log)}));
        }
        if let Some((_, page)) = PAGES.iter().find(|(p, _)| *p == path) {
            return file(web_file(&self.dirs, page));
        }
        match path {
            "/" => Resp::new(302).header("Location", "/start").header("Content-Length", "0"),
            "/api/stream" => self.stream(),
            "/api/state" => Resp::json(&self.info()),
            "/api/engine" => Resp::json(&self.engine.status()),
            "/api/log" => {
                let after = q("after").map(|a| int_q(&a).unwrap_or(0)).unwrap_or(0).max(0) as u64;
                Resp::json(&json!({"lines": self.log.since(after)}))
            }
            "/api/frame.jpg" => {
                let width = int_q(&q("width").unwrap_or_else(|| "960".into())).unwrap_or(960).min(1920);
                match self.frame_jpeg(width) {
                    None => raw(r#"{"error": "no picture yet"}"#, 404),
                    Some(Ok(body)) => Resp::send(body, "image/jpeg", 200),
                    Some(Err(e)) => Resp::error(e, 500),
                }
            }
            "/api/fonts" => Resp::json(&json!({"fonts": fonts::families()})),
            "/api/logos" => Resp::json(&json!({"logos": self.logos()})),
            "/map-bans" | "/map-bans/" => {
                // The map picks and bans graphic (?show=picks / bans, ?bo=3 / 5 / 7).
                let loc = if req.query.is_empty() { "/mapbans/index.html".to_string() } else { format!("/mapbans/index.html?{}", req.query) };
                Resp::new(302).header("Location", loc).header("Content-Length", "0")
            }
            "/api/map-bans" => Resp::json(&self.map_bans_view(q("bo").as_deref())),
            "/api/players" => match self.player_links(None) {
                Ok(v) => Resp::json(&v),
                Err(e) => Resp::json(&json!({"error": e})),
            },
            "/api/pixel" => {
                let (x, y) = (q("x").and_then(|v| int_q(&v)), q("y").and_then(|v| int_q(&v)));
                match (x, y) {
                    (Some(x), Some(y)) => Resp::json(&self.pixel(x, y)),
                    _ => Resp::error("bad x / y", 500),
                }
            }
            _ => {
                if let Some(name) = path.strip_prefix("/fonts/local/") {
                    // An installed font, for the title's text on any PC.
                    return file(fonts::path_of(&unquote(name)));
                }
                if let Some(slug) = path.strip_prefix("/map-art/") {
                    return file(self.art().by_slug(&unquote(slug)));
                }
                file(web_file(&self.dirs, &unquote(path)))
            }
        }
    }

    /// `_stream()`: server-sent events: the reading every time it changes,
    /// the cams connected (checked every second), and the look when the
    /// settings change.
    fn stream(self: &Arc<Self>) -> Resp {
        let w = Arc::downgrade(self);
        Resp::sse(move |tx| {
            let mut version: Option<u64> = None;
            let mut config_version: Option<u64> = None;
            let mut sent: Option<Value> = None;
            let mut quiet = 0u32;
            loop {
                let Some(app) = w.upgrade() else { return };
                if app.stop_ev.is_set() {
                    return;
                }
                let (new, state) = match version {
                    None => (app.hub.version(), app.hub.state()),
                    Some(v) => app.hub.wait(v, 1.0),
                };
                let players = app.players();
                let cams = app.publishers_now(&players);
                let links: Vec<Value> = app.links(Some(&players)).into_iter().filter(|l| truthy(get(l, "link"))).collect();
                let cfg = app.cfg();
                let mut msg = state.as_object().cloned().unwrap_or_default();
                msg.insert("cams".into(), Value::Array(cams));
                msg.insert("links".into(), Value::Array(links));
                msg.insert("demo".into(), json!(app.scanner.demo()));
                msg.insert("detector".into(), get(&cfg, "detector").get("enabled").cloned().unwrap_or(json!(true)));
                let cv = app.config.version();
                let mut msg = Value::Object(msg);
                if Some(cv) != config_version {
                    config_version = Some(cv);
                    msg["look"] = app.look();
                } else if Some(new) == version && sent.as_ref() == Some(&msg) {
                    quiet += 1;
                    if quiet >= 15 {
                        quiet = 0;
                        if !tx.send(": keep-alive\n\n") {
                            return;
                        }
                    }
                    if tx.closed() {
                        return;
                    }
                    continue;
                }
                version = Some(new);
                let mut s2 = msg.clone();
                if let Some(o) = s2.as_object_mut() {
                    o.remove("look");
                }
                sent = Some(s2);
                quiet = 0;
                drop(app);
                if !tx.event(&msg) {
                    return;
                }
            }
        })
    }

    fn do_post(self: &Arc<Self>, req: &Req) -> Resp {
        let path = req.path.as_str();
        let data = &self.dirs.data;
        if let Some(r) = appearance::handle(req, data) {
            return r;
        }
        if let Some(r) = hudedit::handle(req, data) {
            return r;
        }
        if let Some(r) = startpick::handle(req, data) {
            return r;
        }
        if ["/api/cam/poll", "/api/cam/send", "/api/cam/list"].contains(&path) {
            // Player cams, from any PC on the network.
            let r = req.json().and_then(|b| {
                if !b.is_object() {
                    return Err(no_get(&b).to_string());
                }
                self.cam_post(path, &b, Some(&req.client)).unwrap_or_else(|| Ok(Value::Null))
            });
            return match r {
                Ok(v) => Resp::json(&v),
                Err(e) => err400(e),
            };
        }
        if !is_local(&req.client) {
            return raw(r#"{"error": "settings can only be changed on the HUD's own PC"}"#, 403);
        }
        let body = match req.json() {
            Ok(b) => b,
            Err(e) => return err400(e),
        };
        if path == "/api/custom-design" {
            // Custom design: HUD Builder, built in.
            let b = self.builder.lock().clone();
            return match hud_builder::open_window(b.as_deref(), "Custom design · CoD HUD") {
                Ok(url) => Resp::json(&json!({"url": url})),
                Err(e) => err400(e),
            };
        }
        if path.starts_with("/api/engine/") {
            // Connect to GFX Engine (see enginelink).
            return match self.engine.handle("POST", path, &body) {
                None => not_found(),
                Some(Ok(v)) => Resp::json(&v),
                Some(Err(e)) => err400(e),
            };
        }
        match self.post_route(req, path, &body) {
            Ok(Some(resp)) => resp,
            Ok(None) => Resp::json(&self.info()),
            Err(e) => err400(e),
        }
    }

    fn post_route(self: &Arc<Self>, req: &Req, path: &str, body: &Value) -> Result<Option<Resp>, PyErr> {
        let is_obj = body.is_object();
        let g = |k: &str| -> Result<&Value, PyErr> {
            if is_obj {
                Ok(get(body, k))
            } else {
                Err(no_get(body))
            }
        };
        match path {
            "/api/config" => {
                // {"path": "overlay.cam", "value": false} or {"changes": {...}}
                let has_path = match body {
                    Value::Object(o) => o.contains_key("path"),
                    Value::Array(a) => a.contains(&json!("path")),
                    Value::String(t) => t.contains("path"),
                    _ => false,
                };
                if has_path {
                    let p = crate::py::item(body, "path")?;
                    let v = crate::py::item(body, "value")?.clone();
                    let p = match p {
                        Value::String(t) => t.clone(),
                        other => return Err(PyErr::new("AttributeError", format!("'{}' object has no attribute 'split'", crate::py::type_name(other)))),
                    };
                    self.config.set(&p, v).map_err(PyErr::value)?;
                } else {
                    let ch = g("changes")?;
                    let ch = if truthy(ch) { ch.clone() } else { json!({}) };
                    self.config.update(&ch).map_err(|e| crate::py::oserror(&e, &self.config.path))?;
                }
                self.changed_config();
            }
            "/api/match" => {
                // {"left": {"wins": 2}, ...}: the match, changed here
                let ch = g("changes")?;
                let ch = if truthy(ch) { ch.clone() } else { json!({}) };
                self.changed_match(&ch)?;
            }
            "/api/swap" => self.swap_sides()?,
            "/api/names/clear" => self.scanner.names.clear(),
            "/api/postgame/screenshot" => {
                let d = g("data")?.clone();
                self.read_screenshot(&d)?;
            }
            "/api/postgame/read" => {
                // The game's picture now (the end-of-game scoreboard on screen).
                let Some(frame) = self.scanner.frame() else { return Err(PyErr::value("no game picture yet")) };
                self.read_postgame(&frame, "the game")?;
            }
            "/api/postgame/clear" => self.clear_postgame(),
            "/api/gameflow/clear" => self.clear_gameflow(),
            "/api/gameflow/start" => {
                self.scanner.gameflow.start_now();
                self.engine.send_now();
            }
            "/api/postgame/swap" => {
                self.scanner.postgame.swap();
                self.engine.send_now();
            }
            "/api/players/link" => {
                // Save IGN to player: {"side", "player" (roster index), "ign"}
                let link = json!({"side": g("side")?, "player": g("player")?, "ign": g("ign")?});
                return self.player_links(Some(link)).map(|v| Some(Resp::json(&v))).map_err(PyErr::value);
            }
            "/api/cams/assign" => {
                // {"name": in-game name, "cam": cam's name, or "" for automatic}
                let cfg = self.cfg();
                let a = get(get(&cfg, "cams"), "assign");
                let mut assign = if truthy(a) { a.as_object().cloned().unwrap_or_default() } else { Default::default() };
                let n = g("name")?;
                let name = if truthy(n) { py_str(n) } else { String::new() };
                let cam = g("cam")?;
                if truthy(cam) {
                    assign.insert(name, json!(py_str(cam)));
                } else {
                    assign.remove(&name);
                }
                self.config.set("cams.assign", Value::Object(assign)).map_err(PyErr::value)?;
                self.changed_config();
            }
            "/api/reset" => {
                let sv = g("section")?;
                let section = if truthy(sv) { py_str(sv) } else { String::new() }; // ("overlay.layout": a part of one)
                let all = defaults();
                let mut default = Some(&all);
                for k in section.split('.') {
                    default = default.and_then(|d| d.as_object()).and_then(|d| d.get(k));
                }
                let Some(d) = default.filter(|d| d.is_object()) else {
                    return Err(PyErr::value(format!("no settings called {}", crate::py::repr_str(&section))));
                };
                self.config.set(&section, d.clone()).map_err(PyErr::value)?;
                self.changed_config();
                self.log.info(format!("Reset the {} settings", section));
            }
            "/api/logo" => {
                let logo = self.add_logo(g("name")?, g("data")?)?;
                let team = g("team")?;
                if team == "left" || team == "right" {
                    let t = py_str(team);
                    self.changed_match(&json!({ t: {"logo": logo} }))?;
                }
            }
            "/api/map-art" => {
                // {"map", "data": a data: URL, or "" to take the picture added here away}
                let d = g("data")?;
                let d2 = if truthy(d) { d.clone() } else { json!("") };
                let map = g("map")?.clone();
                self.art().save(&map, &d2)?;
                let what = if truthy(d) { "new" } else { "removed the" };
                self.log.info(format!("Map bans: {} picture for {}", what, py_str(&map)));
                self.changed_config();
            }
            "/api/map-bans/custom" => {
                // {"add": name} / {"remove": name}: maps added by hand
                let cfg = self.cfg();
                let c = get(get(&cfg, "map_bans"), "custom");
                let mut custom: Vec<Value> = if truthy(c) { py_iter(c) } else { vec![] };
                let add = g("add")?;
                if truthy(add) {
                    let name = mapbans::clean_name(add);
                    if name.is_empty() {
                        return Err(PyErr::value("type the map's name"));
                    }
                    let known: Vec<String> = mapbans::all_maps(&cfg).iter().map(|m| m.to_lowercase()).collect();
                    if !known.contains(&name.to_lowercase()) {
                        custom.push(json!(name));
                    }
                }
                let rm = g("remove")?;
                if truthy(rm) {
                    custom.retain(|m| m != rm);
                }
                self.config.set("map_bans.custom", Value::Array(custom)).map_err(PyErr::value)?;
                self.changed_config();
            }
            "/api/demo" => self.scanner.set_demo(truthy(g("on")?)),
            "/api/overlay-window" => {
                let ow = self.overlay_window.lock().clone();
                let Some(ow) = ow else { return Err(PyErr::value("Show HUD on screen needs the Windows desktop app")) };
                ow.set(truthy(g("open")?), body.get("screen"), body.get("url"))?;
            }
            "/api/role" => {
                // (a browser on another device never switches this PC's client: it opens the one this PC is on)
                let role = g("role")?.clone();
                let remote = req.header("x-scc-remote-ip").is_some_and(|v| !v.is_empty());
                let cur = self.role();
                let differs = cur.as_ref().map(|c| json!(c)) != Some(role.clone());
                if !(remote && cur.is_some() && differs) {
                    self.set_role(&role)?;
                }
            }
            "/api/network" => self.set_network(truthy(g("on")?))?,
            "/api/update/check" => self.updater.check(),
            "/api/update/install" => return Err(PyErr::value("Updates can only be installed in the desktop app")),
            "/api/update/rollback" => return Err(PyErr::value("Going back only works in the desktop app")),
            _ => return Ok(Some(not_found())),
        }
        Ok(None)
    }

    /// The cams for the stream (`publishers()` with the players already read).
    pub fn publishers_now(&self, players: &[Value]) -> Vec<Value> {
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
}

/// `start(app)`: the web server and the scanner. An error if the port is taken.
pub fn start(app: &Arc<HudApp>) -> std::io::Result<()> {
    let cfg = app.cfg();
    let port = scc_core::util::int(get(&cfg, "http_port"), 8780) as u16;
    let hp = scc_core::util::int(get(&cfg, "https_port"), 0);
    let https_port = if hp != 0 { hp as u16 } else { port + 10 };
    let servers = app.start_servers(&app.host(), port, Some(https_port))?;
    let port = servers.port;
    *app.server.lock() = Some(servers);
    // (browser control switched on or off in SCC Broadcast Engine: listen on the network, or stop)
    let w = Arc::downgrade(app);
    *app.browser_watch.lock() = Some(remoteaccess::watch(
        move || {
            if let Some(a) = w.upgrade() {
                a.restart_server();
            }
        },
        2.0,
    ));
    app.scanner.start();
    app.start_following();
    let _ = std::thread::Builder::new().name("cod-fonts".into()).spawn(|| {
        fonts::installed(false, None); // (the font list, ready for the panel)
    });
    app.updater.check_in_background();
    // Custom design: design your own HUD (or bring in a .psd / .fig / .sccgfx) on this HUD's data.
    let w = Arc::downgrade(app);
    let builder = hud_builder::start(hud_builder::Options {
        game: "cod".into(),
        title: "CoD HUD".into(),
        snapshot: Arc::new(move || match w.upgrade() {
            Some(a) => a.builder_snapshot().map_err(|e| e.to_string()),
            None => Err("the HUD stopped".to_string()),
        }),
        data_dir: app.dirs.data.clone(),
        port: None,
        host_url: hud_builder::HostUrl::Fixed(format!("http://127.0.0.1:{}", port)),
    });
    *app.builder.lock() = builder;
    app.log.info(format!("CoD HUD {} running - control panel http://localhost:{}/control", app.updater.current, port));
    app.log.info(format!("Overlay (browser source, 1920x1080): http://localhost:{}/overlay", port));
    let _ = defaults;
    Ok(())
}
