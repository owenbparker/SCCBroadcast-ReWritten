//! Port of apps/owhud/owhud/app.py's web server: `make_handler` (every
//! route, the overlay's and map bans' event stream), `Server` (restarted on
//! a new host), `start(app)`, and the helpers beside them (`check_gfx`,
//! `is_gfx`, `find_gfx`, `set_network`).

use crate::app::{save_upload, text, HudApp, SIDES};
use crate::config::web_file;
use crate::{heroes, maps, scoreboard, startpick};
use scc_core::http::{self, Req, Resp, Server};
use scc_core::pyjson::{py_str, truthy};
use scc_core::util::{get, unquote};
use scc_hudbuilder::{embed as hud_builder, hudedit};
use scc_shared::boardwatch::BoardWatch;
use scc_shared::{appearance, remoteaccess};
use serde_json::{json, Map, Value};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

/// `PAGES`: a path -> a redirect ("/...") or the web file it serves.
pub fn page(path: &str) -> Option<&'static str> {
    match path {
        "/" => Some("/start"),
        "/start" => Some("start.html"),
        "/observer" => Some("observer.html"),
        "/control" => Some("control.html"),
        "/overlay" | "/scoreboard" => Some("overlay.html"),
        "/map-bans" | "/mapbans" => Some("mapbans.html"),
        _ => None,
    }
}

/// `is_gfx(state)`: a GFX Controller's /api/state (not another Observer Client's).
pub fn is_gfx(state: &Value) -> bool {
    state.is_object()
        && state.get("map_bans").is_some()
        && state.get("styles").is_some()
        && get(state.get("app").filter(|a| truthy(a)).unwrap_or(&Value::Null), "role") != "observer"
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
    match got {
        Ok(v) if is_gfx(&v) => json!({"ok": true, "overlay": format!("{}/overlay", base)}),
        Ok(_) => json!({"ok": false, "error": format!("{} isn't an Overwatch HUD (or it's an Observer Client)", base)}),
        Err(reason) => json!({"ok": false, "error": format!(
            "Can't reach the HUD at {} ({}). Check the address, that Overwatch HUD is running there, and that \"Let other PCs on the network read the HUD\" is ticked.",
            base, reason)}),
    }
}

/// `find_gfx(port)`.
pub fn find_gfx(port: u16, log: &scc_core::log::Log) -> Vec<Value> {
    let mut out = Vec::new();
    for hit in crate::discover::find_huds(port, &is_gfx, 0.35, None) {
        let c = get(&hit["state"], "config");
        let teams: Vec<String> = ["left", "right"].iter().map(|sd| get(get(c, sd), "name")).filter(|t| truthy(t)).map(py_str).collect();
        out.push(json!({"ip": hit["ip"], "overlay": format!("{}/overlay", text(&hit["url"])), "teams": teams.join(" vs ")}));
    }
    let ips: String = out.iter().map(|h| format!(", {}", text(&h["ip"]))).collect();
    log.info(format!("Looked for the HUD on the network: {} found{}", out.len(), ips));
    out
}

fn is_local(addr: &str) -> bool {
    addr == "127.0.0.1" || addr == "::1" || addr.starts_with("127.")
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

fn json_or_500(v: Result<Value, String>) -> Resp {
    match v {
        Ok(v) => Resp::json(&v),
        Err(e) => Resp::error(e, 500),
    }
}

fn err400(e: impl std::fmt::Display) -> Resp {
    Resp::error(e.to_string(), 400)
}

fn no_get(v: &Value) -> String {
    format!("'{}' object has no attribute 'get'", crate::py::type_name(v))
}

/// `body.get(key)` of a dict body.
fn g<'a>(body: &'a Value, key: &str) -> &'a Value {
    get(body, key)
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
    pub fn set_network(self: &Arc<Self>, on: bool) -> Result<(), String> {
        self.config.update(&json!({"allow_network": on})).map_err(|e| scc_shared::enginelink::py_oserror(&e))?;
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
        if let Some(r) = startpick::handle(req, data) {
            return r;
        }
        let q = |k: &str| req.qs().get(k).and_then(|v| v.first().cloned());
        let mut path = req.path.clone();
        if path == "/api/observer/check" || path == "/api/observer/find" {
            // Observer Client: finding the GFX PC's HUD (from this PC only).
            if !is_local(&req.client) {
                return Resp::error("forbidden", 403);
            }
            if path.ends_with("check") {
                return Resp::json(&check_gfx(&q("url").unwrap_or_default()));
            }
            let port = scc_core::util::int(&self.config.key("http_port"), 8785) as u16;
            return Resp::json(&json!({"huds": find_gfx(port, &self.log)}));
        }
        if let Some(target) = page(&path) {
            if target.starts_with('/') {
                return Resp::redirect(target).header("Content-Length", "0");
            }
            path = format!("/{}", target);
        }
        match path.as_str() {
            // (a broken series: Python's handler fails without answering; here a 500)
            "/api/state" => return json_or_500(self.snapshot()),
            "/api/overlay" => return json_or_500(self.overlay()),
            "/api/map-bans" => return json_or_500(self.map_bans()),
            "/api/stream" => return self.stream(q("what").unwrap_or_else(|| "overlay".into()) == "map-bans"),
            "/api/engine" => return Resp::json(&self.engine.status()),
            "/api/log" => {
                let after = match q("after") {
                    None => 0,
                    Some(a) => match crate::py::to_int(&json!(a)) {
                        Ok(n) => n.max(0) as u64,
                        Err(e) => return Resp::error(e.to_string(), 500),
                    },
                };
                return Resp::json(&json!({"lines": self.log.since(after)}));
            }
            _ => {}
        }
        if let Some(rest) = path.strip_prefix("/heroes/") {
            let name = unquote(rest);
            let stem = name.rsplit_once('.').map(|x| x.0).unwrap_or(&name);
            let hero = heroes::find(stem);
            let full = heroes::picture(&self.dirs.heroes(), if hero.is_empty() { "-" } else { hero });
            return match full {
                Some(f) => file(&f),
                None => Resp::error("no picture of that hero", 404),
            };
        }
        if let Some(rest) = path.strip_prefix("/map-art/") {
            let full = maps::find(&unquote(rest)).and_then(|n| maps::art(&self.dirs, n).0);
            return match full {
                Some(f) => file(&f),
                None => Resp::error("no picture of that map", 404),
            };
        }
        match web_file(&self.dirs, &unquote(&path)) {
            Some(f) => file(&f),
            None => Resp::not_found(),
        }
    }

    /// `_stream(what)`: server-sent events: the overlay or the map bans,
    /// whenever they change (and every 5 s).
    fn stream(self: &Arc<Self>, map_bans: bool) -> Resp {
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
                    let Ok(data) = (if map_bans { app.map_bans() } else { app.overlay() }) else { return };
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
        if let Some(r) = startpick::handle(req, data) {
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
            return Resp::error(no_get(&body), 500);
        }
        let path = req.path.as_str();
        if path == "/api/custom-design" {
            let b = self.builder.lock().clone();
            return match hud_builder::open_window(b.as_deref(), "Custom design · Overwatch HUD") {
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
        match self.post_route(req, path, body) {
            Ok(Some(resp)) => resp,
            Ok(None) => match self.snapshot() {
                Ok(v) => Resp::json(&v),
                Err(e) => err400(e),
            },
            Err(e) => err400(e),
        }
    }

    fn post_route(self: &Arc<Self>, req: &Req, path: &str, mut body: Value) -> Result<Option<Resp>, String> {
        let side_v = g(&body, "side").clone();
        let side = side_v.as_str();
        match path {
            "/api/config" => {
                let mb = g(&body, "map_bans").clone();
                let has = |k: &str| match &mb {
                    Value::Object(o) => o.contains_key(k),
                    Value::Array(a) => a.contains(&json!(k)),
                    Value::String(s) => s.contains(k),
                    _ => false,
                };
                if has("rules") || has("team_a") || body.get("first_to").is_some() {
                    // (a new veto)
                    let o = body.as_object_mut().unwrap();
                    let m = o.entry("map_bans").or_insert_with(|| json!({}));
                    if let Some(mo) = m.as_object_mut() {
                        mo.entry("steps").or_insert_with(|| json!([]));
                    }
                }
                self.config.update(&body).map_err(|e| scc_shared::enginelink::py_oserror(&e))?;
                self.changed();
            }
            "/api/result" => {
                if !matches!(side, Some("left" | "right" | "draw")) {
                    return Err("side must be left, right or draw".into());
                }
                let d = g(&body, "delta");
                let d = if truthy(d) { crate::py::to_int(d)? } else { 1 };
                self.map_result(side.unwrap(), if d > 0 { 1 } else { -1 })?;
            }
            "/api/swap" => self.swap_sides(true),
            "/api/series/reset" => {
                self.config.update(&json!({"map_bans": {"steps": [], "results": []}})).map_err(|e| scc_shared::enginelink::py_oserror(&e))?;
                self.log.info("New series: map bans and scores cleared");
                self.changed();
            }
            "/api/stats/screenshot" => {
                let info = self.read_screenshot(g(&body, "data"))?;
                return Ok(Some(Resp::json(&with_read(self.snapshot()?, info))));
            }
            "/api/stats/workshop" => {
                if body.get("folder").is_some() {
                    let f = crate::workshop::py_strip(&text(&body["folder"])).to_string();
                    self.config.update(&json!({"workshop_dir": f})).map_err(|e| scc_shared::enginelink::py_oserror(&e))?;
                    self.changed();
                    return Ok(Some(Resp::json(&self.snapshot()?)));
                }
                let t = match g(&body, "text") {
                    Value::Null => None,
                    Value::String(s) => Some(s.clone()),
                    other => return Err(format!("'{}' object has no attribute 'splitlines'", crate::py::type_name(other))),
                };
                let info = self.read_workshop_log(t.as_deref(), &text(g(&body, "name")))?;
                return Ok(Some(Resp::json(&with_read(self.snapshot()?, info))));
            }
            "/api/stats" => {
                if truthy(g(&body, "swap")) {
                    self.swap_stats()?;
                } else if truthy(g(&body, "clear")) {
                    self.clear_stats(truthy(g(&body, "names")))?;
                } else {
                    self.set_stats(side.filter(|_| side_v.is_string()), g(&body, "players"))?;
                }
            }
            "/api/role" => {
                // (a browser on another device never switches this PC's client: it opens the one this PC is on)
                let remote = req.header("x-scc-remote-ip").is_some_and(|ip| !ip.is_empty());
                let role = g(&body, "role").clone();
                let cur = self.role();
                let differs = match (&role, &cur) {
                    (Value::String(r), Some(c)) => r != c,
                    _ => true,
                };
                if !(remote && cur.is_some() && differs) {
                    self.set_role(&role)?;
                }
            }
            "/api/overlay-window" => {
                let Some(ow) = self.overlay_window.lock().clone() else {
                    return Err("Show HUD on game needs the Windows desktop app".into());
                };
                ow.set(truthy(g(&body, "open")), body.get("screen"), body.get("url")).map_err(|e| e.to_string())?;
            }
            "/api/network" => self.set_network(truthy(g(&body, "on")))?,
            "/api/logo" => {
                // A team's logo (side) or the tournament logo; no picture: back to none.
                let target = match side {
                    Some(s) if SIDES.contains(&s) => s,
                    _ => "tournament",
                };
                let logo = if truthy(g(&body, "data")) {
                    format!("logos/{}", save_upload(&self.dirs.logos(), target, &body["data"], true)?)
                } else {
                    String::new()
                };
                let change = if target != "tournament" {
                    let mut m = Map::new();
                    m.insert(target.into(), json!({"logo": logo}));
                    Value::Object(m)
                } else {
                    json!({"tournament_logo": logo, "tournament_logo_wide": ""})
                };
                self.config.update(&change).map_err(|e| scc_shared::enginelink::py_oserror(&e))?;
                self.changed();
            }
            "/api/map-art" => {
                let Some(name) = maps::find_v(g(&body, "map")) else { return Err("no such map".into()) };
                if truthy(g(&body, "data")) {
                    save_upload(&self.dirs.uploads(), &maps::slug(name), &body["data"], false)?;
                    self.log.info(format!("New picture for {}", name));
                } else {
                    for ext in [".png", ".jpg", ".webp", ".svg"] {
                        let p = self.dirs.uploads().join(format!("{}{}", maps::slug(name), ext));
                        if p.is_file() {
                            std::fs::remove_file(&p).map_err(|e| crate::py::oserror(&e, &p).to_string())?;
                        }
                    }
                }
                self.changed();
            }
            "/api/update/check" => self.updater.check(),
            "/api/update/install" => return Err("Updates can only be installed in the desktop app".into()),
            "/api/update/rollback" => return Err("Going back only works in the desktop app".into()),
            _ => return Ok(Some(Resp::not_found())),
        }
        Ok(None)
    }
}

fn with_read(snap: Value, info: Value) -> Value {
    let mut m = snap.as_object().cloned().unwrap_or_default();
    m.insert("read".into(), info);
    Value::Object(m)
}

/// `start(app)`: the web server (an error if the port is taken), browser
/// control's watch, the hero pictures, the Workshop log's watch, the
/// scoreboard watch and Custom design.
pub fn start(app: &Arc<HudApp>) -> std::io::Result<u16> {
    let port = scc_core::util::int(&app.config.key("http_port"), 8785) as u16;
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
    scc_shared::ocrtable::set_font(Some(app.dirs.web.join("fonts").join("Inter.ttf")));
    app.heroes.fetch_missing();
    app.watch_workshop();
    let (wg, wt, we, wl) = (Arc::downgrade(app), Arc::downgrade(app), Arc::downgrade(app), app.log.clone());
    let board = BoardWatch::new(
        move || match wg.upgrade() {
            Some(a) => a.board_grab(),
            None => (None, String::new()),
        },
        |img: &scc_capture::RgbImage| {
            let gray = scc_shared::ocrtable::to_gray(&img.rgb, img.width as u32, img.height as u32);
            scoreboard::read_screen(&gray).map_err(|e| match e {
                scoreboard::ReadError::NoOcr => "No module named 'winrt'".to_string(),
                scoreboard::ReadError::Runtime(m) => m,
            })
        },
        move |teams| wt.upgrade().and_then(|a| a.take_board(teams).ok()),
        move || we.upgrade().is_some_and(|a| a.board_enabled()),
    )
    .with_log(move |l| wl.info(l.to_string()));
    *app.board.lock() = Some(board.start());
    app.updater.check_in_background();
    // Custom design: design your own HUD (or bring in a .psd / .fig / .sccgfx) on this HUD's data.
    let wb = Arc::downgrade(app);
    let builder = hud_builder::start(hud_builder::Options {
        game: "overwatch".into(),
        title: "Overwatch HUD".into(),
        snapshot: Arc::new(move || match wb.upgrade() {
            Some(a) => a.builder_snapshot(),
            None => Err("the HUD stopped".into()),
        }),
        data_dir: app.dirs.data.clone(),
        port: None,
        host_url: hud_builder::HostUrl::Fixed(format!("http://127.0.0.1:{}", port)),
    });
    *app.builder.lock() = builder;
    app.log.info(format!("Overwatch HUD {} running - control panel http://localhost:{}/control", app.updater.current, port));
    app.log.info(format!("Overlay (browser source, 1920x1080): http://localhost:{}/overlay", port));
    app.log.info(format!("Map bans (browser source, 1920x1080): http://localhost:{}/map-bans", port));
    Ok(port)
}
