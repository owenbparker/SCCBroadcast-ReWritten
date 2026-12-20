//! Port of apps/rlhud/rlhud/app.py's web server: `make_handler` (every
//! route, the overlay's state stream), `Server` (http and its https twin
//! for browser cams, restarted on a new host), `start(app)`, `look_file`,
//! `check_gfx`, `find_gfx`.

use crate::app::{lan_ip, open_folder, py_err, save_upload, HudApp, Servers};
use crate::config::web_file;
use crate::{look, startpick, statsapi};
use regex::Regex;
use scc_core::http::{self, Req, Resp, Server};
use scc_core::pyjson::{py_str, truthy};
use scc_core::util::{monotonic, now, unquote};
use scc_hudbuilder::{embed as hud_builder, hudedit};
use scc_shared::{appearance, remoteaccess};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

/// `PAGES`: a page's address -> its file (or, starting with "/", where it redirects).
pub const PAGES: &[(&str, &str)] = &[
    ("/", "/start"),
    ("/start", "start.html"),
    ("/control", "control.html"),
    ("/observer", "observer.html"),
    ("/overlay", "overlay.html"),
    ("/overlay-classic", "overlay.html"),
    ("/spectated-cam", "spectated-cam.html"),
    ("/overlay-gerrit2026", "gerrit2026.html"),
    ("/overlay-newgerrit", "newgerrit.html"),
];
/// `DESIGNS`: the built-in designs (config "design"): their page.
pub const DESIGNS: &[(&str, &str)] = &[("classic", "overlay.html"), ("gerrit2026", "gerrit2026.html"), ("newgerrit", "newgerrit.html")];
pub const CAM_PATHS: &[&str] = &["/api/cam/poll", "/api/cam/send", "/api/cam/list"];

fn lookup(table: &[(&str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn is_local(addr: &str) -> bool {
    addr == "127.0.0.1" || addr == "::1" || addr.starts_with("127.")
}

fn err400(e: impl std::fmt::Display) -> Resp {
    Resp::json_status(&json!({"error": e.to_string()}), 400)
}

/// `json.loads(self.rfile.read(length) or b"{}")`.
fn body_of(req: &Req) -> Result<Value, String> {
    if req.body.is_empty() {
        return Ok(json!({}));
    }
    req.json()
}

/// Python's `AttributeError` for `body.get` on something that isn't a dict.
fn need_dict(v: &Value) -> Result<(), String> {
    if v.is_object() {
        Ok(())
    } else {
        Err(format!("'{}' object has no attribute 'get'", crate::py::type_name(v)))
    }
}

/// `check_gfx(text)`: observer client: is the GFX PC's HUD reachable at this address?
pub fn check_gfx(text: &str) -> Value {
    let base = match crate::overlay_window::gfx_base_url(text) {
        Ok(b) => b,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    // Straight to the GFX PC on the network, never through a web proxy.
    let got = scc_shared::enginelink::http_get(&format!("{}/api/state", base), 3.0)
        .map_err(|e| net_reason(&e))
        .and_then(|b| scc_core::pyjson::loads(&String::from_utf8_lossy(&b)).map_err(|e| e.to_string()));
    match got {
        Ok(v) if v.get("game").is_some() => json!({"ok": true, "overlay": format!("{}/overlay", base)}),
        Ok(_) => json!({"ok": false, "error": format!("{} isn't a Rocket League HUD", base)}),
        Err(reason) => json!({"ok": false, "error": format!(
            "Can't reach the HUD at {} ({}). Check the address, that Rocket League HUD is running there, and that \"Let other PCs on the network read the HUD\" is ticked.",
            base, reason)}),
    }
}

/// `getattr(e, "reason", e)` of a urllib error.
fn net_reason(e: &scc_shared::enginelink::NetErr) -> String {
    use scc_shared::enginelink::NetErr;
    match e {
        NetErr::Http { code, reason, .. } => format!("HTTP Error {}: {}", code, reason),
        other => other.to_string(),
    }
}

/// `find_gfx(port)`: the GFX PCs on this network with the HUD running (and
/// letting other PCs read it): [{"ip", "overlay", "teams"}].
pub fn find_gfx(port: u16, log: &scc_core::log::Log) -> Vec<Value> {
    let is_gfx = |state: &Value| {
        state.get("game").is_some()
            && state.get("game").filter(|g| truthy(g)).map(|g| g.get("phase").is_some()).unwrap_or(false)
            && state.get("app").filter(|a| truthy(a)).and_then(|a| a.get("role")) != Some(&json!("observer"))
    };
    let mut out = Vec::new();
    for hit in crate::discover::find_huds(port, &is_gfx, 0.35, None) {
        let cfg = hit["state"].get("config").filter(|c| truthy(c)).cloned().unwrap_or(json!({}));
        let teams: Vec<String> = ["left", "right"]
            .iter()
            .map(|sd| cfg.get(*sd).filter(|t| truthy(t)).and_then(|t| t.get("name")).cloned().unwrap_or(Value::Null))
            .filter(truthy)
            .map(|t| py_str(&t))
            .collect();
        out.push(json!({"ip": hit["ip"], "overlay": format!("{}/overlay", py_str(&hit["url"])), "teams": teams.join(" vs ")}));
    }
    let ips: String = out.iter().map(|h| format!(", {}", py_str(&h["ip"]))).collect();
    log.info(format!("Looked for the HUD on the network: {} found{}", out.len(), ips));
    out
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
            let hosts: Vec<String> = ["localhost".to_string(), "127.0.0.1".to_string()].into_iter().chain(lan_ip()).collect();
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

    /// `set_network(on)`.
    pub fn set_network(self: &Arc<Self>, on: bool) -> Result<(), String> {
        self.config.update(&json!({"allow_network": on})).map_err(|e| py_err(&e))?;
        self.restart_server();
        self.log.info(if on { "Other PCs on your network can now read the HUD" } else { "HUD is now only reachable from this PC" });
        Ok(())
    }

    /// The handler (`do_GET` / `do_POST` / `do_OPTIONS`).
    pub fn handle(self: &Arc<Self>, mut req: Req) -> Resp {
        match req.method.as_str() {
            "OPTIONS" => Resp::new(204)
                .header("Access-Control-Allow-Origin", "*")
                .header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
                .header("Access-Control-Allow-Headers", "Content-Type")
                .header("Content-Length", "0"),
            "GET" | "POST" => {
                // A browser on another device: this PC's browser code first (scc_shared/remoteaccess).
                let allow = self.config.with(|c| truthy(c.get("allow_network").unwrap_or(&Value::Null)));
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

    fn file(path: &Path) -> Resp {
        match std::fs::read(path) {
            Ok(b) => Resp::send(b, &http::mime_for(path), 200),
            Err(_) => Resp::not_found(),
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
        let mut path = req.path.clone();
        // The overlay: the graphic from the GFX Engine when there is one (and it's on).
        if path == "/overlay" {
            let (design, use_look) = self.config.with(|c| {
                let d = c.get("design").filter(|d| truthy(d)).map(py_str).unwrap_or_else(|| "classic".into());
                let u = c.get("look").filter(|l| truthy(l)).and_then(|l| l.get("use")).map(truthy).unwrap_or(true);
                (d, u)
            });
            if design != "classic" && lookup(DESIGNS, &design).is_some() {
                // (a picked built-in design wins over the engine's graphic)
                path = format!("/{}", lookup(DESIGNS, &design).unwrap_or_default());
            } else if use_look && look::current(data).is_some() {
                if let Ok(page) = look::page(data) {
                    return Resp::send(page, "text/html; charset=utf-8", 200);
                }
            }
        }
        if let Some(rel) = path.strip_prefix("/look/") {
            let Some(full) = look::look_file(data, &unquote(rel)) else { return Resp::not_found() };
            if full.to_string_lossy().ends_with("index.html") {
                return match look::page(data) {
                    Ok(page) => Resp::send(page, "text/html; charset=utf-8", 200),
                    Err(_) => Resp::not_found(),
                };
            }
            return Self::file(&full);
        }
        if let Some(target) = lookup(PAGES, &path) {
            if target.starts_with('/') {
                return Resp::new(302).header("Location", target).header("Content-Length", "0");
            }
            path = format!("/{}", target);
        }
        match path.as_str() {
            "/api/state" => return Resp::json(&self.snapshot()),
            "/api/stream" => return self.stream(),
            "/api/engine" => return Resp::json(&self.engine.status()),
            "/api/log" => {
                let after = req.qs().get("after").and_then(|v| v.first().cloned()).unwrap_or_else(|| "0".into());
                // (int("x") raises in the Python: the request fails)
                let Ok(after) = after.trim().parse::<i64>() else { return Resp::error("bad after", 400) };
                return Resp::json(&json!({"lines": self.log.since(after.max(0) as u64)}));
            }
            "/api/observer/check" | "/api/observer/find" => {
                if !is_local(&req.client) {
                    return Resp::json_status(&json!({"error": "forbidden"}), 403);
                }
                if path.ends_with("check") {
                    let url = req.qs().get("url").and_then(|v| v.first().cloned()).unwrap_or_default();
                    return Resp::json(&check_gfx(&url));
                }
                let port = crate::py::int(&self.config.key("http_port")).unwrap_or(8781) as u16;
                return Resp::json(&json!({"huds": find_gfx(port, &self.log)}));
            }
            _ => {}
        }
        match web_file(&self.dirs, &unquote(&path)) {
            Some(full) => Self::file(&full),
            None => Resp::not_found(),
        }
    }

    /// `_stream()`: server-sent events: the overlay's state, whenever it
    /// changes (up to 30 a second, and at least once a second).
    fn stream(self: &Arc<Self>) -> Resp {
        let w = Arc::downgrade(self);
        Resp::sse(move |tx| {
            let mut last: Option<(u64, u64)> = None;
            let mut sent = f64::NEG_INFINITY;
            let mut seen = match w.upgrade() {
                Some(a) => a.changes.version(),
                None => return,
            };
            loop {
                let Some(app) = w.upgrade() else { return };
                if app.is_stopped() || tx.closed() {
                    return;
                }
                seen = app.changes.wait_past(seen, Duration::from_secs(1));
                let key = (app.state.version(), app.config.version());
                let t = monotonic();
                if Some(key) == last && t - sent < 1.0 {
                    continue;
                }
                if t - sent < 1.0 / 30.0 {
                    std::thread::sleep(Duration::from_secs_f64(1.0 / 30.0 - (t - sent)));
                }
                last = Some(key);
                sent = monotonic();
                let text = scc_core::pyjson::dumps(&app.overlay_state());
                drop(app);
                let mut msg = Vec::with_capacity(text.len() + 8);
                msg.extend_from_slice(b"data: ");
                msg.extend_from_slice(text.as_bytes());
                msg.extend_from_slice(b"\n\n");
                if !tx.send(msg) {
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
        let local = is_local(&req.client);
        let allow = truthy(&self.config.key("allow_network"));
        if CAM_PATHS.contains(&path) {
            // Player cams, from any PC on the network (when it's let in).
            if !local && !allow {
                return Resp::json_status(&json!({"error": "Tick \"Let other PCs on the network read the HUD\" on the HUD's PC"}), 403);
            }
            let length = req.header("content-length").and_then(|l| l.trim().parse::<i64>().ok()).unwrap_or(0);
            let r = if length > 256 * 1024 {
                Err("Too big".to_string())
            } else {
                body_of(req).and_then(|b| {
                    need_dict(&b)?;
                    self.cam_post(path, &b, &req.client)
                })
            };
            return match r {
                Ok(v) => Resp::json(&v),
                Err(e) => err400(e),
            };
        }
        // Observer PCs send the game here over the network.
        if !local && !(path == "/api/ingest" && allow) {
            return Resp::json_status(&json!({"error": "settings can only be changed on the HUD's own PC"}), 403);
        }
        if path == "/api/stinger/upload" {
            // NEW GERRIT's replay stinger, your own: the file itself (?name=...), MOV / WebM / MP4.
            let name = req.q("name").unwrap_or_else(|| "stinger".into());
            let length = req.header("content-length").and_then(|l| l.trim().parse::<i64>().ok()).unwrap_or(0);
            return match self.stinger.save_upload(&name, &req.body, length) {
                Ok(reply) => {
                    let mut snap = self.snapshot();
                    snap["upload"] = reply;
                    Resp::json(&snap).header("Connection", "close")
                }
                Err(e) => err400(e).header("Connection", "close"),
            };
        }
        let r = body_of(req).and_then(|body| self.post_route(req, path, &body));
        match r {
            Ok(Some(resp)) => resp,
            Ok(None) => Resp::json(&self.snapshot()),
            Err(e) => err400(e),
        }
    }

    /// The POST routes after the body was read: Some(reply), or None for the snapshot.
    fn post_route(self: &Arc<Self>, req: &Req, path: &str, body: &Value) -> Result<Option<Resp>, String> {
        let g = |k: &str| body.get(k).cloned().unwrap_or(Value::Null);
        let as_dict = || need_dict(body);
        match path {
            "/api/ingest" => {
                as_dict()?;
                let m = g("messages");
                self.ingest(if truthy(&m) { &m } else { &Value::Null })?;
                return Ok(Some(Resp::json(&json!({"ok": true}))));
            }
            "/api/custom-design" => {
                // Custom design: HUD Builder, built in.
                let b = self.builder.lock().clone();
                return Ok(Some(match hud_builder::open_window(b.as_deref(), "Custom design · Rocket League HUD") {
                    Ok(url) => Resp::json(&json!({"url": url})),
                    Err(e) => err400(e),
                }));
            }
            p if p.starts_with("/api/engine/") => {
                // Connect to GFX Engine (see enginelink).
                return match self.engine.handle("POST", path, body) {
                    None => Ok(Some(Resp::not_found())),
                    Some(Ok(v)) => Ok(Some(Resp::json(&v))),
                    Some(Err(e)) => Err(e.to_string()),
                };
            }
            "/api/config" => {
                self.config.update(body).map_err(|e| py_err(&e))?;
                if body.get("stats_api").is_some() {
                    self.apply_reading();
                }
                self.changed();
            }
            "/api/swap" => self.swap_sides(true),
            "/api/clear-stats" => {
                self.state.clear();
                self.csv.forget_match();
                self.log.info("Match stats cleared by hand");
                self.changed();
            }
            "/api/csv" => {
                // Stats to CSV: {"on": bool, "folder": "C:\\..."} ("" = the default folder)
                as_dict()?;
                let mut changes = Map::new();
                if let Some(on) = body.get("on") {
                    changes.insert("on".into(), json!(truthy(on)));
                }
                if body.get("folder").is_some() {
                    let f = g("folder");
                    let text = if truthy(&f) { py_str(&f) } else { String::new() };
                    let mut folder = text.trim().trim_matches('"').to_string();
                    if !folder.is_empty() {
                        let p = crate::config::normpath(&absolute(&expanduser(&folder)));
                        std::fs::create_dir_all(&p).map_err(|e| py_err_path(&e, &p))?;
                        folder = p.to_string_lossy().into_owned();
                    }
                    changes.insert("folder".into(), json!(folder));
                }
                self.config.update(&json!({"csv_export": changes})).map_err(|e| py_err(&e))?;
                let (on, folder) = self.csv.settings();
                self.log.info(format!("Stats to CSV {}", if on { format!("on, into {}", folder.display()) } else { "off".into() }));
            }
            "/api/csv/open" => open_folder(&self.csv.folder())?,
            "/api/reader" => self.set_reading(truthy(&g("enabled")))?,
            "/api/statsapi/enable" => {
                let (done, failed) = statsapi::enable(30, statsapi::DEFAULT_PORT, statsapi::DEFAULT_WEB_PORT);
                self.ini_status(true);
                for f in &failed {
                    self.log.error(format!("Couldn't turn on the Stats API in {}", f));
                }
                if done.is_empty() {
                    return Err(if failed.is_empty() {
                        "Rocket League's settings folder wasn't found on this PC. Is Rocket League installed?".into()
                    } else {
                        format!("Couldn't change Rocket League's settings:\n{}", failed.join("\n"))
                    });
                }
                self.log.info(format!("Turned on Rocket League's Stats API in {} (restart Rocket League)", done.join(", ")));
                if !failed.is_empty() {
                    return Ok(Some(Resp::json(&json!({"ok": true, "done": done, "failed": failed,
                        "warning": format!("Some settings files couldn't be changed:\n{}", failed.join("\n"))}))));
                }
            }
            "/api/demo" => self.set_demo(truthy(&g("on"))),
            "/api/role" => {
                // (a browser on another device never switches this PC's client: it opens the one this PC is on)
                let role = g("role");
                let remote = req.header("x-scc-remote-ip").is_some();
                let cur = self.role();
                let differs = cur.as_ref().map(|c| json!(c) != role).unwrap_or(false);
                if !(remote && cur.is_some() && differs) {
                    self.set_role(&role)?;
                }
            }
            "/api/network" => self.set_network(truthy(&g("on")))?,
            "/api/logo" => {
                let logo = save_upload(&self.dirs.logos(), "logos/", &g("name"), &g("data"))?;
                let side = g("side");
                if side == "left" || side == "right" {
                    self.config.update(&json!({py_str(&side): {"logo": logo}})).map_err(|e| py_err(&e))?;
                }
                self.changed();
            }
            "/api/sponsor" => {
                let sponsor = save_upload(&self.dirs.sponsors(), "sponsors/", &g("name"), &g("data"))?;
                let mut list = match self.config.key("sponsors") {
                    Value::Array(a) => a,
                    other => return Err(format!("can only concatenate {} (not \"list\") to {}", crate::py::type_name(&other), crate::py::type_name(&other))),
                };
                list.push(json!(sponsor));
                self.config.update(&json!({"sponsors": list})).map_err(|e| py_err(&e))?;
                self.changed();
            }
            "/api/stinger/remove" => self.stinger.use_engine()?,
            "/api/stinger/preview" => self.set_preview(&g("team")),
            "/api/look/check" => self.look.check_now(),
            "/api/look/upload" => {
                // A graphic exported from the GFX Engine (Composer > Add to a HUD, or Export), as a zip.
                static RE: OnceLock<Regex> = OnceLock::new();
                let re = RE.get_or_init(|| Regex::new(r"(?s)^data:[^;,]*;base64,(.+)$").unwrap());
                let d = g("data");
                let text = if truthy(&d) { py_str(&d) } else { String::new() };
                let Some(m) = re.captures(&text) else { return Err("Send the .zip the GFX Engine exported".into()) };
                let blob = crate::py::b64decode(&m[1])?;
                let n = g("name");
                let raw = if truthy(&n) { py_str(&n) } else { "Graphic".into() };
                let name = crate::replaystinger::splitext(crate::replaystinger::basename(&raw)).0;
                let meta = look::install(data_dir(self), &blob, &json!({"name": name, "rev": 0, "at": now(), "engine": "", "from": "a file"}))?;
                self.log.info(format!("Overlay is now \"{}\" (from a file)", py_str(&meta["name"])));
                self.config.update(&json!({"look": {"use": true}})).map_err(|e| py_err(&e))?;
                self.changed();
            }
            "/api/look/remove" => {
                look::remove(data_dir(self));
                self.log.info("Overlay back to the built-in one");
                self.changed();
            }
            "/api/cams" => {
                // {"links": [{"name", "link"}], "hidden": [...], "on": bool}
                as_dict()?;
                let mut changes = Map::new();
                for k in ["links", "hidden", "on"] {
                    if let Some(v) = body.get(k) {
                        changes.insert(k.into(), v.clone());
                    }
                }
                if let Some(links) = changes.get("links").cloned() {
                    let items: Vec<Value> = match &links {
                        Value::Array(a) => a.clone(),
                        Value::Object(o) => o.keys().map(|k| json!(k)).collect(),
                        Value::String(s) => s.chars().map(|c| json!(c.to_string())).collect(),
                        other => return Err(format!("'{}' object is not iterable", crate::py::type_name(other))),
                    };
                    let cut = |v: Option<&Value>, n: usize| -> String {
                        let t = match v {
                            Some(x) if truthy(x) => py_str(x),
                            _ => String::new(),
                        };
                        t.chars().take(n).collect()
                    };
                    let cleaned: Vec<Value> = items
                        .iter()
                        .filter(|e| e.is_object())
                        .map(|e| json!({"name": cut(e.get("name"), 32), "link": cut(e.get("link"), 500)}))
                        .take(16)
                        .collect();
                    changes.insert("links".into(), Value::Array(cleaned));
                }
                self.config.update(&json!({"cams": changes})).map_err(|e| py_err(&e))?;
                self.changed();
            }
            "/api/overlay-window" => {
                let ow = self.overlay_window.lock().clone();
                let Some(ow) = ow else { return Err("The HUD window needs the Windows desktop app".into()) };
                let screen = body.get("screen").filter(|s| !s.is_null()).cloned();
                let url = body.get("url").filter(|u| !u.is_null()).map(py_str);
                ow.set(truthy(&g("open")), screen.as_ref(), url.as_deref())?;
            }
            "/api/update/check" => self.updater.check(),
            "/api/update/install" => return Err("Updates can only be installed in the desktop app".into()),
            "/api/update/rollback" => return Err("Going back only works in the desktop app".into()),
            _ => return Ok(Some(Resp::not_found())),
        }
        Ok(None)
    }
}

fn data_dir(app: &HudApp) -> &Path {
    &app.dirs.data
}

/// `os.path.expanduser(path)`.
fn expanduser(p: &str) -> std::path::PathBuf {
    if p == "~" || p.starts_with("~/") || p.starts_with("~\\") {
        if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
            let mut h = std::path::PathBuf::from(home);
            if p.len() > 2 {
                h.push(&p[2..]);
            }
            return h;
        }
    }
    std::path::PathBuf::from(p)
}

/// `os.path.abspath(path)` (before normpath).
fn absolute(p: &Path) -> std::path::PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().map(|d| d.join(p)).unwrap_or_else(|_| p.to_path_buf())
    }
}

/// `str(OSError)` with the file name, as `os.makedirs` raises it.
fn py_err_path(e: &std::io::Error, p: &Path) -> String {
    match e.raw_os_error() {
        Some(n) if !cfg!(windows) => format!("[Errno {}] {}: '{}'", n, scc_rlcsv::strerror(e), p.display()),
        Some(n) => format!("[WinError {}] {}: '{}'", n, scc_rlcsv::strerror(e), p.display()),
        None => py_err(e),
    }
}

/// `start(app)`: the web server (an error if the port is taken), reading
/// the game if set to, the observer's sender, Custom design.
pub fn start(app: &Arc<HudApp>) -> std::io::Result<()> {
    let cfg = app.cfg();
    let port = crate::py::int(&cfg["http_port"]).unwrap_or(8781) as u16;
    let hp = cfg.get("https_port").map(crate::py::int0).unwrap_or(0);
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
    app.apply_reading();
    let a = app.clone();
    let _ = std::thread::Builder::new().name("rl-send".into()).spawn(move || a.send_loop());
    app.updater.check_in_background();
    // Custom design: design your own HUD (or bring in a .psd / .fig / .sccgfx) on this HUD's data.
    let w = Arc::downgrade(app);
    let builder = hud_builder::start(hud_builder::Options {
        game: "rl".into(),
        title: "Rocket League HUD".into(),
        snapshot: Arc::new(move || match w.upgrade() {
            Some(a) => Ok(a.builder_snapshot()),
            None => Err("the HUD stopped".to_string()),
        }),
        data_dir: app.dirs.data.clone(),
        port: None,
        host_url: hud_builder::HostUrl::Fixed(format!("http://127.0.0.1:{}", port)),
    });
    *app.builder.lock() = builder;
    app.log.info(format!("Rocket League HUD {} running - control panel http://localhost:{}/control", app.updater.current, port));
    app.log.info(format!("Overlay (browser source, 1920x1080): http://localhost:{}/overlay", port));
    Ok(())
}
