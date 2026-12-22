//! Port of apps/valhud/valhud/app.py's web server: `make_handler` (every
//! route, the state stream), `Server` (http and its https twin, restarted on
//! a new host), `start(app)`, and the helpers beside them (`parse_range`,
//! `overlay_location`, `check_gfx`, `find_gfx`).

use crate::app::{HudApp, STREAM_AGAIN, STREAM_GAP};
use crate::config::{self, web_file};
use crate::game;
use crate::{fonts, mapbans, outputs, recolor, startpick};
use scc_core::http::{self, Req, Resp, Server};
use scc_core::pyjson::{dumps, py_str, truthy};
use scc_core::util::{get, int, monotonic, now, s, unquote};
use scc_hudbuilder::{embed as hud_builder, hudedit};
use scc_shared::{appearance, perf, remoteaccess};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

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

/// 'bytes=100-' -> (100, size - 1); None if absent or unusable.
pub fn parse_range(header: Option<&str>, size: u64) -> Option<(u64, u64)> {
    let h = header.unwrap_or("").trim();
    let r = h.strip_prefix("bytes=")?;
    let (a, b) = r.split_once('-')?;
    if !a.chars().all(|c| c.is_ascii_digit()) || !b.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if size == 0 || (a.is_empty() && b.is_empty()) {
        return None;
    }
    let (start, end) = if !a.is_empty() {
        let start: u64 = a.parse().ok()?;
        let end = if !b.is_empty() { b.parse::<u64>().ok()?.min(size - 1) } else { size - 1 };
        (start, end)
    } else {
        let n: u64 = b.parse().ok()?;
        (size.saturating_sub(n), size - 1)
    };
    if start <= end && end < size {
        Some((start, end))
    } else {
        None
    }
}

pub const DESIGNS: [(&str, &str); 2] = [("scc2027", "SCC 2027"), ("default2026", "Default 2026")];

/// Where /overlay (board false) or /scoreboard (board true) goes for the HUD
/// design picked in Control, or the one asked for with ?design=.
pub fn overlay_location(cfg: &Value, board: bool, query: &str) -> String {
    let asked = http::parse_qs(query).get("design").and_then(|v| v.first().cloned()).unwrap_or_default();
    let known = |d: &str| DESIGNS.iter().any(|(k, _)| *k == d);
    let mut design = if known(&asked) {
        asked
    } else {
        let d = get(cfg, "hud_design");
        if truthy(d) {
            py_str(d)
        } else {
            "scc2027".into()
        }
    };
    if !known(&design) {
        design = "scc2027".into();
    }
    if design == "scc2027" {
        let q: Vec<&str> = [query, if board { "part=board" } else { "" }].into_iter().filter(|x| !x.is_empty()).collect();
        let q = q.join("&");
        return format!("/scc2027/index.html{}", if q.is_empty() { String::new() } else { format!("?{}", q) });
    }
    format!("/{}/Console.html{}", if board { "scoreboard" } else { "hud" }, if query.is_empty() { String::new() } else { format!("?{}", query) })
}

/// Observer client: is the GFX PC's HUD reachable at this address?
pub fn check_gfx(text: &str) -> Value {
    let base = match crate::overlay_window::gfx_base_url(text) {
        Ok(b) => b,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    // Straight to the GFX PC on the network, never through a web proxy.
    let got = crate::net::request(crate::net::direct(false), "GET", &format!("{}/api/state", base), &[], None, 3.0)
        .map_err(|e| e.reason())
        .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string()));
    let ok = match got {
        Ok(v) => v.get("game").is_some(),
        Err(reason) => {
            return json!({"ok": false, "error": format!(
                "Can't reach the HUD at {} ({}). Check the address, that VALORANT HUD is running there, and that \"Let other PCs on the network read the HUD\" is ticked.",
                base, reason)})
        }
    };
    if !ok {
        return json!({"ok": false, "error": format!("{} isn't a VALORANT HUD", base)});
    }
    json!({"ok": true, "overlay": format!("{}/overlay", base)})
}

/// The GFX PCs on this network with the HUD running (and letting other PCs
/// read it): [{"ip", "overlay", "teams"}].
pub fn find_gfx(port: u16, log: &scc_core::log::Log) -> Vec<Value> {
    let is_gfx = |state: &Value| state.get("game").is_some() && get(get(state, "app"), "role") != "observer";
    let mut out = Vec::new();
    for hit in crate::discover::find_huds(port, &is_gfx, 0.35, None) {
        let cfg = get(&hit["state"], "config");
        let teams: Vec<String> = ["left", "right"].iter().map(|sd| s(get(get(cfg, sd), "name"))).filter(|t| !t.is_empty()).collect();
        out.push(json!({"ip": hit["ip"], "overlay": format!("{}/overlay", s(&hit["url"])), "teams": teams.join(" vs ")}));
    }
    let ips: String = out.iter().map(|h| format!(", {}", s(&h["ip"]))).collect();
    log.info(format!("Looked for the HUD on the network: {} found{}", out.len(), ips));
    out
}

fn is_local(addr: &str) -> bool {
    addr == "127.0.0.1" || addr == "::1" || addr.starts_with("127.")
}

/// `self._send(literal)` for the handler's own fixed JSON texts.
fn raw(body: &str, status: u16) -> Resp {
    Resp::send(body.to_string(), "application/json", status)
}

fn not_found() -> Resp {
    raw(r#"{"error":"not found"}"#, 404)
}

fn err400(e: impl std::fmt::Display) -> Resp {
    Resp::json_status(&json!({"error": e.to_string()}), 400)
}

/// The body as Python's `json.loads(self.rfile.read(length) or b"{}")`.
fn body_of(req: &Req) -> Result<Value, String> {
    if req.body.is_empty() {
        return Ok(json!({}));
    }
    req.json()
}

/// Python's `AttributeError` for `body.get` on something that isn't a dict.
fn no_get(v: &Value) -> String {
    let t = match v {
        Value::Array(_) => "list",
        Value::String(_) => "str",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::Bool(_) => "bool",
        Value::Null => "NoneType",
        Value::Object(_) => "dict",
    };
    format!("'{}' object has no attribute 'get'", t)
}

/// `body[key]` (KeyError: `'key'`).
fn need<'a>(body: &'a Value, key: &str) -> Result<&'a Value, String> {
    body.get(key).ok_or_else(|| format!("'{}'", key))
}

impl HudApp {
    /// Scan names' result (`/api/reader/names`): kept by agent, not seat
    /// (they used to go in as typed names by seat, and stayed on those seats
    /// the next map).
    pub fn use_scanned_names(
        &self,
        names: &std::collections::BTreeMap<scc_valreader::reader::Side, std::collections::BTreeMap<i64, String>>,
        missed: &[String],
    ) -> Result<(), String> {
        let two = self.config.key("team_size") == json!(2);
        let agents: std::collections::HashMap<(String, i64), Value> = self
            .shown
            .lock()
            .state
            .get("players")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|p| ((s(get(p, "team")), get(p, "slot").as_i64().unwrap_or(0)), p.get("agent").cloned().unwrap_or(Value::Null)))
            .collect();
        let mut scanned = Vec::new();
        for (side, seats) in names {
            let side_s = side.as_str().to_string();
            for (seat, name) in seats {
                let seat = if two {
                    match game::seat_2v2(&side_s, *seat) {
                        Some(x) => x,
                        None => continue,
                    }
                } else {
                    *seat
                };
                if let Some(a) = agents.get(&(side_s.clone(), seat)).filter(|a| truthy(a)) {
                    scanned.push(json!({"team": side_s, "agent": a, "name": name}));
                }
            }
        }
        self.config.update(&json!({"scanned_names": scanned})).map_err(|e| e.to_string())?;
        let found = scanned.len();
        let size = {
            let t = self.config.key("team_size");
            if truthy(&t) {
                int(&t, 5)
            } else {
                5
            }
        };
        self.log.info(format!(
            "Scanned names: {} of {} placed{}",
            found,
            2 * size,
            if missed.is_empty() { String::new() } else { format!("; couldn't tell whose: {}", missed.join(", ")) }
        ));
        self.core.lock().last_scan = json!({"found": found, "missed": missed});
        Ok(())
    }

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

    pub fn set_network(self: &Arc<Self>, enabled: &Value) -> Result<(), String> {
        let on = truthy(enabled);
        self.config.update(&json!({"allow_network": on})).map_err(|e| e.to_string())?;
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

    fn static_file(&self, req: &Req, rel: &str) -> Resp {
        let rel_u = unquote(rel);
        let Some(path) = web_file(&self.dirs, &rel_u) else { return not_found() };
        let ctype = http::mime_for(&path);
        let body = match recolor::served(&path, &rel_u, &recolor::colours(&self.cfg())) {
            Ok(b) => b,
            Err(e) => {
                self.log.warn(format!("Couldn't recolour {}: {}", rel, scc_shared::enginelink::py_oserror(&e)));
                None
            }
        };
        if let Some(b) = body {
            return Resp::send(b, &ctype, 200);
        }
        let Ok(meta) = std::fs::metadata(&path) else { return not_found() };
        let size = meta.len();
        let span = parse_range(req.header("range"), size);
        if span.is_none() && size < 8 * 1024 * 1024 {
            return match std::fs::read(&path) {
                Ok(b) => Resp::send(b, &ctype, 200),
                Err(_) => not_found(),
            };
        }
        // Big files (background videos) are streamed, with byte ranges so the
        // browser can seek and loop.
        let (start, end) = span.unwrap_or((0, size.saturating_sub(1)));
        let mut resp = Resp::stream(if span.is_some() { 206 } else { 200 }, &ctype, move |tx| {
            use std::io::{Read, Seek, SeekFrom};
            let Ok(mut f) = std::fs::File::open(&path) else { return };
            if f.seek(SeekFrom::Start(start)).is_err() {
                return;
            }
            let mut left = end - start + 1;
            let mut buf = vec![0u8; 256 * 1024];
            while left > 0 {
                let n = (left as usize).min(buf.len());
                let Ok(got) = f.read(&mut buf[..n]) else { return };
                if got == 0 || !tx.send(buf[..got].to_vec()) {
                    return;
                }
                left -= got as u64;
            }
        });
        resp.headers.retain(|(k, _)| k != "Access-Control-Allow-Origin");
        resp = resp.header("Accept-Ranges", "bytes").header("Content-Length", (end - start + 1).to_string());
        if span.is_some() {
            resp = resp.header("Content-Range", format!("bytes {}-{}/{}", start, end, size));
        }
        resp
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
        let local = is_local(&req.client);
        let q = |k: &str| req.qs().get(k).and_then(|v| v.first().cloned());
        let with_query = |page: &str| if req.query.is_empty() { page.to_string() } else { format!("{}?{}", page, req.query) };
        match path {
            "/" => Resp::new(302).header("Location", "/control"),
            "/api/observer/check" => {
                // Observer client: can this PC reach the GFX PC's HUD?
                if !local {
                    return raw(r#"{"error":"forbidden"}"#, 403);
                }
                Resp::json(&check_gfx(&q("url").unwrap_or_default()))
            }
            "/api/reader/windows" => {
                // Control > Live data > Game window: the open windows to pick from.
                if !local {
                    return raw(r#"{"error":"forbidden"}"#, 403);
                }
                let wins: Vec<Value> = scc_valreader::capture::game_windows()
                    .iter()
                    .map(|w| {
                        let j = w.to_json();
                        let mut o = Map::new();
                        for k in ["title", "exe", "width", "height", "screen", "valorant"] {
                            o.insert(k.into(), j.get(k).cloned().unwrap_or(Value::Null));
                        }
                        Value::Object(o)
                    })
                    .collect();
                Resp::json(&json!({"windows": wins, "screens": scc_shared::dpi::monitors().len()}))
            }
            "/api/observer/find" => {
                // Observer client: the GFX PCs running the HUD on this network.
                if !local {
                    return raw(r#"{"error":"forbidden"}"#, 403);
                }
                let port = int(&self.config.key("http_port"), 8778) as u16;
                Resp::json(&json!({"huds": find_gfx(port, &self.log)}))
            }
            "/overlay" | "/scoreboard" | "/hud" | "/hud/" | "/scoreboard/" => {
                // The HUD design picked in Control (?design= to see another).
                let board = path.starts_with("/scoreboard");
                Resp::new(302).header("Location", overlay_location(&self.cfg(), board, &req.query))
            }
            "/agent-select" | "/agent-select/" => {
                // The chosen look (?look= to see another).
                let look = match req.qs().get("look").and_then(|v| v.first().cloned()) {
                    Some(l) => json!(l),
                    None => get(&self.config.key("agent_select"), "look").clone(),
                };
                let page = if look != "champions" { "/select/Console.html" } else { "/agent-select-champions.html" };
                Resp::new(302).header("Location", with_query(page))
            }
            "/map-bans" | "/map-bans/" => Resp::new(302).header("Location", with_query("/mapbans/index.html")),
            "/api/map-bans" => {
                let cfg = self.cfg();
                let bo = match q("bo") {
                    Some(b) => json!(b),
                    None => {
                        let b = get(&cfg, "best_of");
                        json!(if truthy(b) { py_str(b) } else { "3".into() })
                    }
                };
                Resp::json(&mapbans::view(&cfg, &bo))
            }
            "/control" | "/start" | "/observer" => self.static_file(req, &format!("{}.html", &path[1..])),
            "/api/state" => Resp::send(self.state_json().as_ref().clone(), "application/json", 200),
            "/api/engine" => Resp::json(&self.engine.status()),
            "/api/log" => {
                let after = q("after").map(|a| a.trim().parse::<u64>().unwrap_or(0)).unwrap_or(0);
                Resp::json(&Value::Array(self.log.since(after)))
            }
            "/api/state/stream" => self.stream(),
            "/api/perf" => {
                // SCC Broadcast Engine's Settings > Performance
                if !local {
                    return raw(r#"{"error":"forbidden"}"#, 403);
                }
                Resp::json(&perf::report(Some("val"), true))
            }
            "/hud.json" => Resp::json(&json!([self.current_fields()])),
            "/hud.csv" => Resp::send(outputs::to_csv(&self.current_fields()), "text/csv; charset=utf-8", 200),
            "/hud.xml" => Resp::send(outputs::to_xml(&self.current_fields()), "application/xml; charset=utf-8", 200),
            "/api/fonts" => Resp::json(&json!({"fonts": fonts::families()})),
            "/api/logos" => Resp::json(&json!(self.list_logos())),
            _ => {
                if let Some(name) = path.strip_prefix("/map-art/") {
                    let Some(art) = self.map_art.path(&unquote(name)) else { return not_found() };
                    return match std::fs::read(&art) {
                        Ok(b) => Resp::send(b, &http::mime_for(&art), 200),
                        Err(_) => not_found(),
                    };
                }
                if let Some(name) = path.strip_prefix("/fonts/local/") {
                    // An installed font, for the player cam's name and K / D / A.
                    let Some(file) = fonts::path_of(&unquote(name)) else { return not_found() };
                    let Ok(body) = std::fs::read(&file) else { return not_found() };
                    let otf = file.to_string_lossy().to_lowercase().ends_with(".otf");
                    return Resp::new(200)
                        .header("Content-Type", if otf { "font/otf" } else { "font/ttf" })
                        .header("Cache-Control", "max-age=3600")
                        .header("Access-Control-Allow-Origin", "*")
                        .body(body);
                }
                self.static_file(req, path.trim_start_matches('/'))
            }
        }
    }

    /// The state pushed to a page whenever what it says changes (at most
    /// every STREAM_GAP; again every STREAM_AGAIN regardless), as server-sent
    /// events. Ends when the page goes, or the app stops.
    fn stream(self: &Arc<Self>) -> Resp {
        let w = Arc::downgrade(self);
        Resp::sse(move |tx| {
            let mut seen: u64 = u64::MAX;
            let mut says = None;
            let mut sent = f64::NEG_INFINITY;
            loop {
                let Some(app) = w.upgrade() else { return };
                if app.is_stopped() {
                    return;
                }
                let (text, now_says) = app.state_now();
                let t = monotonic();
                if Some(&now_says) != says.as_ref() || t - sent >= STREAM_AGAIN {
                    let mut msg = Vec::with_capacity(text.len() + 8);
                    msg.extend_from_slice(b"data: ");
                    msg.extend_from_slice(&text);
                    msg.extend_from_slice(b"\n\n");
                    if !tx.send(msg) {
                        return;
                    }
                    says = Some(now_says);
                    sent = t;
                }
                seen = if seen == u64::MAX { app.changes.version() } else { app.wait_change(seen, 1.0) };
                if tx.closed() {
                    return;
                }
                if !app.is_stopped() {
                    app.stop_wait((STREAM_GAP - (monotonic() - t)).max(0.0));
                }
            }
        })
    }

    fn do_post(self: &Arc<Self>, req: &Req) -> Resp {
        if req.path == "/api/perf/frame" {
            // An overlay page's frame rate (Settings > Performance), from any PC showing it.
            let n = req.body.len().min(4096);
            let body: Result<Value, String> = if n == 0 {
                Ok(json!({}))
            } else {
                let text = String::from_utf8_lossy(&req.body[..n]);
                scc_core::pyjson::loads(&text)
                    .map_err(|e| scc_core::pyjson::loads_error(&text).unwrap_or_else(|| e.to_string()))
            };
            return match body.and_then(|b| perf::frame_report("val", &b, &req.client)) {
                Ok(v) => Resp::json(&v),
                Err(e) => err400(e),
            };
        }
        let r = self.do_post_inner(req);
        self.forget_state(); // (the next look at the state sees the change)
        self.changed();
        r
    }

    fn do_post_inner(self: &Arc<Self>, req: &Req) -> Resp {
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
            let r = body_of(req).and_then(|b| {
                if !b.is_object() {
                    return Err(no_get(&b));
                }
                self.cam_post(path, &b, Some(&req.client)).unwrap_or_else(|| Ok(Value::Null))
            });
            return match r {
                Ok(v) => Resp::json(&v),
                Err(e) => err400(e),
            };
        }
        // An observer PC's screen reader sends its readings here.
        let lan_feed = path == "/api/ingest" && truthy(&self.config.key("allow_network"));
        if !is_local(&req.client) && !lan_feed {
            return raw(r#"{"error":"Changes can only be made on the HUD PC"}"#, 403);
        }
        if path == "/api/custom-design" {
            // Custom design: HUD Builder, built in.
            let b = self.builder.lock().clone();
            return match hud_builder::open_window(b.as_deref(), "Custom design · VALORANT HUD") {
                Ok(url) => Resp::json(&json!({"url": url})),
                Err(e) => err400(e),
            };
        }
        if path.starts_with("/api/engine/") {
            // Connect to GFX Engine (see enginelink).
            return match body_of(req) {
                Ok(body) => match self.engine.handle("POST", path, &body) {
                    None => not_found(),
                    Some(Ok(v)) => Resp::json(&v),
                    Some(Err(e)) => err400(e),
                },
                Err(e) => err400(e),
            };
        }
        let r = (|| -> Result<Option<Resp>, String> {
            let body = body_of(req)?;
            let is_obj = body.is_object();
            let g = |k: &str| -> Result<Option<&Value>, String> {
                if is_obj {
                    Ok(body.get(k))
                } else {
                    Err(no_get(&body))
                }
            };
            match path {
                "/api/config" => {
                    if !is_obj {
                        return Err(format!("'{}' object has no attribute 'items'", no_get(&body).split('\'').nth(1).unwrap_or("")));
                    }
                    let was = self.config.key("team_size");
                    self.config.update(&body).map_err(|e| e.to_string())?;
                    if self.mode() == "demo" && self.config.key("team_size") != was {
                        self.set_mode("demo", None)?; // the demo match again, with the new team size
                    }
                }
                "/api/maps" => {
                    let maps = g("maps")?.cloned().unwrap_or(Value::Null);
                    self.edit_maps(&maps, g("current_map")?)?;
                }
                "/api/swap" => self.swap_sides(true),
                "/api/team-ign" => {
                    let (side, ign) = (g("side")?.cloned().unwrap_or(Value::Null), g("ign")?.cloned().unwrap_or(Value::Null));
                    self.set_team_ign(&side, &ign)?;
                }
                "/api/sponsor" => {
                    let filename = g("filename")?.cloned().unwrap_or(Value::Null);
                    let saved = self.save_sponsor(&filename, need(&body, "data")?)?;
                    return Ok(Some(Resp::json(&json!({"path": saved}))));
                }
                "/api/sponsors" => {
                    // (never without a list: that would take every sponsor out)
                    let Some(list) = g("sponsors")? else { return Err("sponsors must be a list".into()) };
                    let items: Vec<Value> = match &list {
                        Value::Array(a) => a.clone(),
                        Value::String(t) => t.chars().map(|c| json!(c.to_string())).collect(),
                        Value::Object(o) => o.keys().map(|k| json!(k)).collect(),
                        other => return Err(format!("'{}' object is not iterable", no_get(other).split('\'').nth(1).unwrap_or(""))),
                    };
                    let sponsors: Vec<String> = items.iter().map(py_str).filter(|p| web_file(&self.dirs, p).is_some()).collect();
                    let secs_v = g("seconds")?.cloned().unwrap_or(Value::Null);
                    let secs = if truthy(&secs_v) {
                        match &secs_v {
                            Value::Number(n) => n.as_f64().unwrap_or(4.0),
                            Value::String(t) => t.trim().parse::<f64>().map_err(|_| format!("could not convert string to float: '{}'", t))?,
                            Value::Bool(b) => *b as i64 as f64,
                            _ => return Err("float() argument must be a string or a real number".into()),
                        }
                    } else {
                        4.0
                    };
                    #[allow(clippy::manual_clamp)] // (a NaN comes out as 60, as the Python's min/max)
                    let seconds = secs.min(60.0).max(1.0);
                    self.config.update(&json!({"sponsors": sponsors, "sponsor_seconds": seconds})).map_err(|e| e.to_string())?;
                    self.log.info(if !sponsors.is_empty() {
                        format!("Sponsors saved: {} logo(s), {} s each", sponsors.len(), crate::py::fmt_g(seconds))
                    } else {
                        "Sponsors saved: none (no sponsor logos on the HUD)".into()
                    });
                }
                "/api/logo" => {
                    let side = need(&body, "side")?.clone();
                    let filename = g("filename")?.cloned().unwrap_or(Value::Null);
                    let data = need(&body, "data")?.clone();
                    self.save_logo(&side, &filename, &data)?;
                }
                "/api/mode" => {
                    let mode = need(&body, "mode")?.clone();
                    let speed = g("speed")?.cloned();
                    let m = match &mode {
                        Value::String(t) => t.clone(),
                        other => scc_core::pyjson::py_str(other),
                    };
                    if !mode.is_string() {
                        return Err(format!("Unknown mode {}", match &mode { Value::Null => "None".into(), Value::Bool(b) => if *b { "True".into() } else { "False".into() }, other => dumps(other) }));
                    }
                    self.set_mode(&m, speed.as_ref())?;
                }
                "/api/network" => self.set_network(need(&body, "enabled")?)?,
                "/api/open" => self.open_folder(need(&body, "folder")?)?,
                "/api/ingest" => {
                    // Live match data (partial updates, see game).
                    let reply = self.ingest(body.clone())?;
                    return Ok(Some(Resp::json(&reply)));
                }
                "/api/update/check" => self.updater.check(),
                "/api/update/install" => return Err("Updates can only be installed in the desktop app".into()),
                "/api/update/rollback" => return Err("Going back only works in the desktop app".into()),
                "/api/overlay-window" => {
                    let ow = self.overlay_window.lock().clone();
                    let Some(ow) = ow else { return Err("The HUD window is only available in the desktop app".into()) };
                    let url = g("url")?.cloned().filter(|u| !u.is_null());
                    if let Some(u) = &url {
                        self.config.update(&json!({"observer_url": u})).map_err(|e| e.to_string())?;
                    }
                    let open = g("open")?.cloned().filter(|o| !o.is_null()).map(|o| truthy(&o));
                    let screen = g("screen")?.cloned().filter(|o| !o.is_null());
                    let show = g("show")?.cloned();
                    ow.set(open, screen.as_ref(), url.as_ref().map(py_str).as_deref(), show.as_ref())?;
                }
                "/api/reader/names" => {
                    let (names, missed) = self.reader.scan_names()?;
                    self.use_scanned_names(&names, &missed)?;
                }
                "/api/report" => {
                    self.problem_report()?;
                    self.open_folder(&json!("frames"))?;
                }
                "/api/reader/save" => {
                    let saved = self.reader.save_frame(&self.dirs.data.join("frames"))?;
                    self.log.info(format!("Saved the screen and what was read from it: {}", saved.to_string_lossy()));
                    self.open_folder(&json!("frames"))?;
                }
                "/api/reader/spectate" => {
                    let on = g("enabled")?.map(truthy).unwrap_or(false);
                    self.reader.set_spectate(on)?;
                }
                "/api/reader" => {
                    let en = g("enabled")?.cloned().unwrap_or(Value::Null);
                    self.set_reader(&en)?;
                }
                "/api/agent-select" => self.agent_select_update(&body, "control panel")?,
                "/api/agent-select/demo" => {
                    let on = g("on")?.map(truthy).unwrap_or(false);
                    self.agent_select_demo(on);
                }
                "/api/role" => {
                    // (a browser on another device never switches this PC's client: it opens the one this PC is on)
                    let role = g("role")?.cloned().unwrap_or(Value::Null);
                    let remote = req.header("x-scc-remote-ip").is_some();
                    let cur = self.role();
                    if !(remote && cur.is_some() && Some(&role) != cur.as_ref().map(|c| json!(c)).as_ref()) {
                        match &role {
                            Value::Null => self.set_role(None)?,
                            Value::String(t) => self.set_role(Some(t))?,
                            other => return Err(format!("Unknown client: {}", dumps(other))),
                        }
                    }
                }
                _ => return Ok(Some(not_found())),
            }
            Ok(None)
        })();
        match r {
            Ok(Some(resp)) => resp,
            Ok(None) => {
                self.refresh(false);
                Resp::json(&self.snapshot())
            }
            Err(e) => err400(e),
        }
    }
}

/// `start(app)`: the web server and the game poller. An error if the port is taken.
pub fn start(app: &Arc<HudApp>) -> std::io::Result<()> {
    let cfg = app.cfg();
    let port = int(get(&cfg, "http_port"), 8778) as u16;
    let hp = int(get(&cfg, "https_port"), 0);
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
    if truthy(&app.config.key("screen_reader")) {
        app.reader.set_enabled(true);
    }
    app.updater.check_in_background();
    let _ = std::thread::Builder::new().name("val-fonts".into()).spawn(|| {
        fonts::installed(false, None); // (the font list, ready for the panel)
    });
    let a = app.clone();
    scc_core::guard::spawn("val-poller", app.log.clone(), move || a.run_poller());
    // Custom design: design your own HUD on this HUD's data.
    let w = Arc::downgrade(app);
    let builder = hud_builder::start(hud_builder::Options {
        game: "valorant".into(),
        title: "VALORANT HUD".into(),
        snapshot: Arc::new(move || match w.upgrade() {
            Some(a) => Ok(a.builder_snapshot()),
            None => Err("the HUD stopped".to_string()),
        }),
        data_dir: app.dirs.data.clone(),
        port: None,
        host_url: hud_builder::HostUrl::Fixed(format!("http://127.0.0.1:{}", port)),
    });
    *app.builder.lock() = builder;
    app.log.info(format!("VALORANT HUD {} running - control panel http://localhost:{}/control", app.updater.current, port));
    app.log.info(format!("Overlay (browser source, 1920x1080): http://localhost:{}/overlay", port));
    app.log.info(format!(
        "vMix data source: http://localhost:{}/hud.csv  - file: {}",
        port,
        config::output_dir(&cfg, &app.dirs.data).to_string_lossy()
    ));
    let _ = now();
    Ok(())
}
