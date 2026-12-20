//! Port of apps/smashhud/smashhud/app.py's web server: `make_handler`
//! (every route, the scoreboard's event stream), `Server` (restarted on a
//! new host), `start(app)`, `set_network`, `_box`.

use crate::app::{key_of, save_upload, HudApp};
use crate::config::web_file;
use crate::crews::SIDES;
use crate::py::{to_float, to_int, type_name, PyErr};
use scc_core::http::{self, Req, Resp, Server};
use scc_core::pyjson::truthy;
use scc_core::util::{get, unquote};
use scc_hudbuilder::{embed as hud_builder, hudedit};
use scc_shared::{appearance, remoteaccess};
use serde_json::{json, Map, Value};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

/// `PAGES`: a path -> a redirect ("/...") or the web file it serves.
pub fn page(path: &str) -> Option<&'static str> {
    match path {
        "/" | "/start" => Some("/control"),
        "/control" => Some("control.html"),
        "/scoreboard" | "/overlay" => Some("scoreboard.html"),
        _ => None,
    }
}

fn is_local(addr: &str) -> bool {
    addr == "127.0.0.1" || addr == "::1" || addr.starts_with("127.")
}

/// Python's `round(x, 5)`.
fn round5(x: f64) -> f64 {
    format!("{:.5}", x).parse().unwrap_or(x)
}

/// `_box(value)`: a box from the control panel: [x0, y0, x1, y1] fractions, or None.
pub fn box_of(value: &Value) -> Result<Value, PyErr> {
    if !truthy(value) {
        return Ok(Value::Null);
    }
    let items: Vec<Value> = match value {
        Value::Array(a) => a.clone(),
        Value::String(s) => s.chars().map(|c| json!(c.to_string())).collect(),
        Value::Object(o) => o.keys().map(|k| json!(k)).collect(),
        other => return Err(PyErr::type_(format!("'{}' object is not iterable", type_name(other)))),
    };
    let mut v = Vec::new();
    for x in items.iter().take(5) {
        v.push(1f64.min(0f64.max(to_float(x)?)));
        if v.len() > 4 {
            return Err(PyErr::value("too many values to unpack (expected 4)"));
        }
    }
    if v.len() < 4 {
        return Err(PyErr::value(format!("not enough values to unpack (expected 4, got {})", v.len())));
    }
    let (x0, x1) = if v[0] <= v[2] { (v[0], v[2]) } else { (v[2], v[0]) };
    let (y0, y1) = if v[1] <= v[3] { (v[1], v[3]) } else { (v[3], v[1]) };
    if x1 - x0 < 0.005 || y1 - y0 < 0.005 {
        return Err(PyErr::value("That box is too small: drag around the stock icons"));
    }
    Ok(json!([round5(x0), round5(y0), round5(x1), round5(y1)]))
}

/// `_file(full)`: the file with its type (`mimetypes.guess_type`; .js is
/// application/javascript, as hudbuilder's import sets it in the Python app).
pub fn file(path: &std::path::Path) -> Resp {
    let ctype = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("js")) {
        "application/javascript".to_string()
    } else {
        http::mime_for(path)
    };
    match std::fs::read(path) {
        Ok(b) => Resp::send(b, &ctype, 200),
        Err(_) => Resp::not_found(),
    }
}

fn err400(e: impl std::fmt::Display) -> Resp {
    Resp::error(e.to_string(), 400)
}

/// A Python exception the handler catches (`ValueError, KeyError,
/// TypeError, OSError`: a 400) or not (the request fails: a 500 here).
fn caught(e: &PyErr) -> bool {
    matches!(e.kind, "ValueError" | "KeyError" | "KeyError*" | "TypeError" | "OSError" | "Error")
}

impl HudApp {
    fn bind(self: &Arc<Self>, host: &str, port: u16) -> std::io::Result<Server> {
        let w: Weak<HudApp> = Arc::downgrade(self);
        http::serve(
            host,
            port,
            Arc::new(move |req: Req| match w.upgrade() {
                Some(app) => app.handle(req),
                None => Resp::error("the HUD stopped", 503),
            }),
        )
    }

    /// `Server.restart(host)`: listens again on the same port when the host changed.
    pub fn restart_server(self: &Arc<Self>) {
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

    /// `set_network(on)`.
    pub fn set_network(self: &Arc<Self>, on: bool) -> Result<(), PyErr> {
        self.update(json!({"allow_network": on}))?;
        self.restart_server();
        self.log.info(if on { "Other PCs on your network can now read the HUD" } else { "HUD is now only reachable from this PC" });
        Ok(())
    }

    /// The handler (`do_GET` / `do_POST` / `do_OPTIONS`).
    pub fn handle(self: &Arc<Self>, mut req: Req) -> Resp {
        match req.method.as_str() {
            "OPTIONS" => Resp::options(),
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
        let data = &self.dirs.data;
        if let Some(r) = appearance::handle(req, data) {
            return r;
        }
        if let Some(r) = hudedit::handle(req, data) {
            return r;
        }
        let q = |k: &str| req.qs().get(k).and_then(|v| v.first().cloned());
        let mut path = req.path.clone();
        if let Some(target) = page(&path) {
            if target.starts_with('/') {
                return Resp::redirect(target).header("Content-Length", "0");
            }
            path = format!("/{}", target);
        }
        match path.as_str() {
            // (a broken setting: Python's handler fails without answering; here a 500)
            "/api/state" => {
                return match self.snapshot() {
                    Ok(v) => Resp::json(&v),
                    Err(e) => Resp::error(e.to_string(), 500),
                }
            }
            "/api/stream" => return self.stream(),
            "/api/engine" => return Resp::json(&self.engine.status()),
            "/api/log" => {
                let after = match q("after") {
                    None => 0,
                    Some(a) => match to_int(&json!(a)) {
                        Ok(n) => n.max(0) as u64,
                        Err(e) => return Resp::error(e.to_string(), 500),
                    },
                };
                return Resp::json(&json!({"lines": self.log.since(after)}));
            }
            "/api/reader/sources" => return Resp::json(&crate::capture::sources()),
            "/api/reader/frame" => {
                let fresh = q("fresh").unwrap_or_else(|| "1".into()) != "0";
                let running = self.reader.running();
                return match self.reader.snapshot_jpeg(fresh && !running) {
                    Some(jpeg) => Resp::send(jpeg, "image/jpeg", 200),
                    None => {
                        let e = self.reader.error.lock().clone().filter(|e| !e.is_empty());
                        Resp::error(e.unwrap_or_else(|| "no picture".into()), 404)
                    }
                };
            }
            _ => {}
        }
        match web_file(&self.dirs, &unquote(&path)) {
            Some(f) => file(&f),
            None => Resp::not_found(),
        }
    }

    /// `_stream()`: server-sent events: the scoreboard, whenever it changes
    /// (and every 5 s).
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
                    let Ok(data) = app.scoreboard() else { return };
                    if !tx.event(&data) {
                        return;
                    }
                }
                if tx.closed() {
                    return;
                }
                app.wait(1.0);
            }
        })
    }

    fn do_post(self: &Arc<Self>, req: &Req) -> Resp {
        let data = &self.dirs.data;
        if let Some(r) = appearance::handle(req, data) {
            return r;
        }
        if let Some(r) = hudedit::handle(req, data) {
            return r;
        }
        if !is_local(&req.client) {
            return Resp::error("settings can only be changed on the HUD's own PC", 403);
        }
        let body = match req.json() {
            Ok(b) => b,
            Err(e) => return err400(e),
        };
        if !body.is_object() {
            // (Python: an AttributeError the handler doesn't catch)
            return Resp::error(format!("'{}' object has no attribute 'get'", type_name(&body)), 500);
        }
        let side = get(&body, "side").clone();
        let side = match &side {
            Value::Null => None,
            Value::String(s) if SIDES.contains(&s.as_str()) => Some(s.clone()),
            _ => return err400("side must be left or right"),
        };
        let path = req.path.as_str();
        if path == "/api/custom-design" {
            // Custom design: HUD Builder, built in.
            let b = self.builder.lock().clone();
            return match hud_builder::open_window(b.as_deref(), "Custom design · Smash HUD") {
                Ok(url) => Resp::json(&json!({"url": url})),
                Err(e) => err400(e),
            };
        }
        if path.starts_with("/api/engine/") {
            // Connect to GFX Engine (see enginelink).
            return match self.engine.handle("POST", path, &body) {
                None => Resp::not_found(),
                Some(Ok(v)) => Resp::json(&v),
                Some(Err(e)) => err400(e),
            };
        }
        let r = self.post_route(path, side.as_deref(), body).and_then(|done| match done {
            Some(resp) => Ok(resp),
            None => self.snapshot().map(|v| Resp::json(&v)),
        });
        match r {
            Ok(resp) => resp,
            Err(e) if caught(&e) => err400(e),
            Err(e) => Resp::error(e.to_string(), 500),
        }
    }

    fn post_route(self: &Arc<Self>, path: &str, side: Option<&str>, mut body: Value) -> Result<Option<Resp>, PyErr> {
        let g = |k: &str| body.get(k).cloned().unwrap_or(Value::Null);
        let delta_or = |d: i64| -> Result<i64, PyErr> {
            let v = g("delta");
            if truthy(&v) {
                to_int(&v)
            } else {
                Ok(d)
            }
        };
        match path {
            "/api/config" => {
                // (the score goes through /api/stocks)
                body.as_object_mut().unwrap().remove("crews");
                self.update(body.clone())?;
                if body.get("reader").is_some() {
                    self.reader.apply()?;
                }
                self.changed();
            }
            "/api/stocks" => {
                if truthy(&g("reset")) {
                    self.reset_stocks(&g("total"))?;
                } else if body.get("value").is_some() {
                    self.set_stocks(side, &g("value"))?;
                } else {
                    self.lose(side, -delta_or(0)?, "manual")?;
                }
            }
            "/api/swap" => self.swap_sides(true)?,
            "/api/per-game" => {
                let v = g("value");
                let n = if truthy(&v) { to_int(&v)? } else { 3 };
                self.update(json!({"crews": {"per_game": 1.max(5.min(n))}}))?;
                self.reader.apply()?;
                self.changed();
            }
            "/api/wins" => {
                let cfg = self.cfg();
                let t = match side {
                    Some(s) => crate::py::item(&cfg, s)?.clone(),
                    None => return Err(PyErr::key_none()),
                };
                let need = (to_int(crate::py::item(&cfg, "best_of")?)? + 1).div_euclid(2);
                let w = crate::py::item(&t, "wins")?;
                let wins = if truthy(w) { to_int(w)? } else { 0 };
                let mut m = Map::new();
                m.insert(key_of(side), json!({"wins": 0.max(need.min(wins + delta_or(0)?))}));
                self.update(Value::Object(m))?;
                self.changed();
            }
            "/api/player" => self.next_player(side, "manual", delta_or(1)?)?,
            "/api/reader" => {
                self.update(json!({"reader": {"on": truthy(&g("on"))}}))?;
                self.reader.apply()?;
                self.changed();
            }
            "/api/reader/box" => {
                let mut boxes = Map::new();
                boxes.insert(key_of(side), box_of(&g("box"))?);
                self.update(json!({"reader": {"boxes": boxes}}))?;
                self.reader.reset();
                self.changed();
            }
            "/api/notice/clear" => {
                *self.notice.lock() = None;
                self.changed();
            }
            "/api/demo" => self.set_demo(truthy(&g("on"))),
            "/api/network" => self.set_network(truthy(&g("on")))?,
            "/api/logo" => {
                let logo = if truthy(&g("data")) { save_upload(&self.dirs.logos(), "logos/", &g("name"), &g("data"))? } else { String::new() };
                // (one of its own: shown 1:1 or wide)
                self.update(json!({"tournament_logo": logo, "tournament_logo_wide": ""}))?;
                self.changed();
            }
            "/api/sponsor" => {
                let sponsor = save_upload(&self.dirs.sponsors(), "sponsors/", &g("name"), &g("data"))?;
                let mut list = match self.config.key("sponsors") {
                    Value::Array(a) => a,
                    other => {
                        return Err(PyErr::type_(format!("can only concatenate {} (not \"list\") to {}", type_name(&other), type_name(&other))))
                    }
                };
                list.push(json!(sponsor));
                self.update(json!({"sponsors": list}))?;
                self.changed();
            }
            "/api/update/check" => self.updater.check(),
            "/api/update/install" => return Err(PyErr::value("Updates can only be installed in the desktop app")),
            "/api/update/rollback" => return Err(PyErr::value("Going back only works in the desktop app")),
            _ => return Ok(Some(Resp::not_found())),
        }
        Ok(None)
    }
}

/// `start(app)`: the web server (an error if the port is taken), browser
/// control's watch, the reader if it's on, and Custom design.
pub fn start(app: &Arc<HudApp>) -> std::io::Result<u16> {
    let port = scc_core::util::int(&app.config.key("http_port"), 8784) as u16;
    let host = app.host();
    let server = app.bind(&host, port)?;
    let port = server.port;
    *app.server.lock() = Some((server, host));
    let w = Arc::downgrade(app);
    // (browser control switched on or off in SCC Broadcast Engine: listen on the network, or stop)
    *app.browser_watch.lock() = Some(remoteaccess::watch(
        move || {
            if let Some(a) = w.upgrade() {
                a.restart_server();
            }
        },
        2.0,
    ));
    if let Err(e) = app.reader.apply() {
        app.log.error(format!("Couldn't start the stock reader: {}", e));
    }
    app.updater.check_in_background();
    // Custom design: design your own HUD (or bring in a .psd / .fig / .sccgfx) on this HUD's data.
    let wb = Arc::downgrade(app);
    let builder = hud_builder::start(hud_builder::Options {
        game: "smash".into(),
        title: "Smash HUD".into(),
        snapshot: Arc::new(move || match wb.upgrade() {
            Some(a) => a.builder_snapshot().map_err(|e| e.to_string()),
            None => Err("the HUD stopped".into()),
        }),
        data_dir: app.dirs.data.clone(),
        port: None,
        host_url: hud_builder::HostUrl::Fixed(format!("http://127.0.0.1:{}", port)),
    });
    *app.builder.lock() = builder;
    app.log.info(format!("Smash HUD {} running - control panel http://localhost:{}/control", app.updater.current, port));
    app.log.info(format!("Scoreboard (browser source, 1920x1080): http://localhost:{}/scoreboard", port));
    Ok(port)
}
