//! Port of apps/lolhud/lolhud/app.py's web server: `make_handler` (every
//! route), `Server` (http and its https twin for the player cam page,
//! restarted on a new host), `start(app)`, and the helpers beside them
//! (`parse_range`, `find_gfx`, `check_gfx`).

use crate::app::{draft_page, py_type, HudApp, Servers};
use crate::cams::seat_by_riot_id;
use crate::{companion, outputs, profiles, psd_import, startpick};
use scc_core::http::{self, Req, Resp, Server};
use scc_core::pyjson::{py_str, truthy};
use scc_core::util::{get, int, now, unquote};
use scc_hudbuilder::{embed as hud_builder, hudedit};
use scc_shared::{appearance, remoteaccess};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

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

/// `find_gfx(port)`: the GFX PCs on this network with the HUD running (and
/// letting other PCs read it): [{"ip", "overlay", "teams"}].
pub fn find_gfx(port: u16, log: &scc_core::log::Log) -> Vec<Value> {
    let is_gfx = |state: &Value| state.get("detail").is_some() && get(get(state, "app"), "role") != "observer";
    let mut out = Vec::new();
    for hit in crate::discover::find_huds(port, &is_gfx, 0.35, None) {
        let cfg = get(&hit["state"], "config");
        let teams: Vec<String> =
            ["left", "right"].iter().map(|sd| get(get(cfg, sd), "name")).filter(|t| truthy(t)).map(py_str).collect();
        out.push(json!({"ip": hit["ip"], "overlay": format!("{}/overlay", py_str(&hit["url"])), "teams": teams.join(" vs ")}));
    }
    let ips: String = out.iter().map(|h| format!(", {}", py_str(&h["ip"]))).collect();
    log.info(format!("Looked for the HUD on the network: {} found{}", out.len(), ips));
    out
}

/// `check_gfx(text)`: observer client: is the GFX PC's HUD reachable at this address?
pub fn check_gfx(text: &str) -> Value {
    let base = match crate::overlay_window::gfx_base_url(text) {
        Ok(b) => b,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    // Straight to the GFX PC on the network, never through a web proxy.
    let got = crate::net::get(crate::net::local_agent(), &format!("{}/api/state", base), &[], 3.0)
        .map_err(|e| e.reason())
        .and_then(|b| crate::net::loads(&b).map_err(|e| e.reason()));
    let ok = match got {
        Ok(v) => v.get("fields").is_some(),
        Err(reason) => {
            return json!({"ok": false, "error": format!(
                "Can't reach the HUD at {} ({}). Check the address, that League HUD is running there, and that \"Let other PCs on the network read the HUD\" is ticked.",
                base, reason)})
        }
    };
    if !ok {
        return json!({"ok": false, "error": format!("{} isn't a League HUD", base)});
    }
    json!({"ok": true, "overlay": format!("{}/overlay", base)})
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
    format!("'{}' object has no attribute 'get'", py_type(v))
}

/// `body[key]` (KeyError: `'key'`).
fn need<'a>(body: &'a Value, key: &str) -> Result<&'a Value, String> {
    body.get(key).ok_or_else(|| format!("'{}'", key))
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
            let hosts: Vec<String> = ["localhost".to_string(), "127.0.0.1".to_string()]
                .into_iter()
                .chain(crate::app::lan_ip())
                .collect();
            if let Some((c, k)) = crate::tls::ensure_cert(&self.dirs.data.join("certs"), &hosts, &self.log) {
                match self.bind(host, hp, Some((&c, &k))) {
                    Ok(s) => https = Some(s),
                    Err(e) => self.log.warn(format!(
                        "Couldn't start https on port {} ({}); browser cams won't work",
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

    /// `set_companion_lan(enabled)`: let Bitfocus Companion on another PC control this app.
    pub fn set_companion_lan(self: &Arc<Self>, enabled: &Value) -> Result<(), String> {
        let on = truthy(enabled);
        self.config.update(&json!({"companion_lan": on})).map_err(|e| e.to_string())?;
        self.restart_server();
        self.log.info(if on {
            "Companion on other PCs can now control this app"
        } else {
            "Companion can only control this app from this PC"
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
                let allow = self.config.with(|c| truthy(get(c, "allow_network")) || truthy(get(c, "companion_lan")));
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

    /// `_static(rel)`: a web file, with byte ranges for big ones.
    fn static_file(&self, req: &Req, rel: &str) -> Resp {
        let rel_u = unquote(rel);
        let Some(path) = self.dirs.web_file(&rel_u) else { return not_found() };
        let ctype = http::mime_for(&path);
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
        match path {
            "/" => Resp::new(302).header("Location", "/control"),
            "/api/sync" => Resp::json(&self.match_sync.public()),
            "/api/draft" => Resp::json(&self.draft_view()),
            "/draft" | "/draft/" => {
                // The chosen look (?layout= to see another).
                let layout = q("layout").unwrap_or_else(|| self.draft_layout());
                self.static_file(req, draft_page(&layout))
            }
            "/api/companion" => Resp::json(&companion::state(self)),
            "/api/companion/describe" => Resp::json(&companion::describe()),
            "/api/observer/check" => {
                // Observer client: can this PC reach the GFX PC's HUD?
                if !local {
                    return raw(r#"{"error":"forbidden"}"#, 403);
                }
                Resp::json(&check_gfx(&q("url").unwrap_or_default()))
            }
            "/api/observer/find" => {
                // Observer client: the GFX PCs running the HUD on this network.
                if !local {
                    return raw(r#"{"error":"forbidden"}"#, 403);
                }
                let port = int(&self.config.key("http_port"), 8777) as u16;
                Resp::json(&json!({"huds": find_gfx(port, &self.log)}))
            }
            "/overlay" | "/control" | "/start" | "/observer" | "/cam" => self.static_file(req, &format!("{}.html", &path[1..])),
            "/api/state" => Resp::json(&self.snapshot()),
            "/api/engine" => Resp::json(&self.engine.status()),
            "/api/log" => {
                let after = q("after").map(|a| a.trim().parse::<u64>().unwrap_or(0)).unwrap_or(0);
                Resp::json(&Value::Array(self.log.since(after)))
            }
            "/hud.json" => Resp::json(&json!([self.fields()])),
            "/hud.csv" => Resp::send(outputs::to_csv(&self.fields()), "text/csv; charset=utf-8", 200),
            "/hud.xml" => Resp::send(outputs::to_xml(&self.fields()), "application/xml; charset=utf-8", 200),
            "/api/logos" => Resp::json(&json!(self.list_logos())),
            "/api/profiles" => Resp::json(&Value::Array(profiles::listing(&self.dirs))),
            "/api/profile" => {
                let pid = q("id").unwrap_or_else(|| py_str(&self.config.key("profile")));
                let data = profiles::load(&self.dirs, &pid)
                    .ok()
                    .flatten()
                    .filter(truthy)
                    .or_else(|| profiles::load(&self.dirs, profiles::DEFAULT_PROFILE).ok().flatten());
                Resp::json(&data.unwrap_or(Value::Null))
            }
            _ => self.static_file(req, path.trim_start_matches('/')),
        }
    }

    /// `_cam_post(path, body)`: webcam messages, also taken from other PCs on the network.
    fn cam_post(&self, path: &str, body: &Value, client: &str) -> Result<Value, String> {
        let s = |v: Option<&Value>| match v {
            Some(x) if truthy(x) => py_str(x),
            _ => String::new(),
        };
        match path {
            "/api/cam/poll" => {
                let roster = self.shown.read().state["detail"].get("roster").cloned();
                // A Player Cam that found its player's Riot ID takes that
                // player's seat in the game: no picking a team and role.
                let mut seat = body.get("seat").cloned();
                let mut claim = truthy(get(body, "claim"));
                let found = if truthy(get(body, "riot_id")) { seat_by_riot_id(body.get("riot_id"), roster.as_ref()) } else { None };
                let id = s(body.get("id"));
                if let Some(f) = &found {
                    claim = claim || self.cams.seat_of(&id).as_deref() != Some(f.as_str());
                    seat = Some(json!(f));
                }
                let wait = match body.get("wait") {
                    Some(w) => w.clone(),
                    None => json!(20),
                };
                let mut result = self.cams.poll(&id, seat.as_ref(), claim, body.get("label"), Some(&wait))?;
                result["by_riot_id"] = json!(found.is_some());
                let cfg = self.cfg();
                let mut teams = Map::new();
                for side in ["left", "right"] {
                    let players: Vec<Value> = roster
                        .as_ref()
                        .and_then(|r| r.get(side))
                        .and_then(Value::as_array)
                        .map(|a| a.iter().map(|p| p.get("name").cloned().unwrap_or(Value::Null)).collect())
                        .unwrap_or_default();
                    teams.insert(side.into(), json!({"name": cfg[side]["name"], "tricode": cfg[side]["tricode"], "players": players}));
                }
                result["teams"] = Value::Object(teams);
                Ok(result)
            }
            "/api/cam/send" => {
                let data = body.get("data").cloned().unwrap_or(Value::Null);
                self.cams.send(&s(body.get("to")), &s(body.get("from")), &data, Some(client))?;
                Ok(json!({"ok": true}))
            }
            "/api/cam/list" => {
                // The cams connected now, for the GFX Engine's Camera Control Room.
                let cfg = self.cfg();
                let roster = self.shown.read().state["detail"].get("roster").filter(|r| truthy(r)).cloned().unwrap_or(json!({}));
                let mut all = self.cams.all_cams();
                all.sort_by_key(|c| {
                    let seat = py_str(get(c, "seat"));
                    if seat.is_empty() {
                        "z".to_string()
                    } else {
                        seat
                    }
                });
                let mut cams = Vec::new();
                for publ in all {
                    let seat = py_str(get(&publ, "seat"));
                    if seat.is_empty() {
                        cams.push(json!({"id": publ["id"], "label": publ["label"], "seat": "", "team": "", "name": "No player picked yet"}));
                        continue;
                    }
                    let (side, slot) = seat.split_once('-').unwrap_or((&seat, "1"));
                    let slot: usize = slot.parse().unwrap_or(1);
                    let players = roster.get(side).and_then(Value::as_array).cloned().unwrap_or_default();
                    let name = if players.len() >= slot { players[slot - 1].get("name").cloned().unwrap_or(Value::Null) } else { json!("") };
                    let t = get(&cfg, side);
                    let team = if truthy(get(t, "tricode")) { t["tricode"].clone() } else { get(t, "name").clone() };
                    let role = ["Top", "Jungle", "Mid", "Bot", "Support"].get(slot.wrapping_sub(1)).copied().unwrap_or("");
                    cams.push(json!({"id": publ["id"], "label": publ["label"], "seat": seat, "team": team,
                                     "name": if truthy(&name) { name } else { json!(role) }}));
                }
                Ok(json!({"game": "lol", "cams": cams}))
            }
            "/api/cams/focus" => {
                let focus = match body.get("focus") {
                    Some(f) if truthy(f) => f.clone(),
                    _ => json!({}),
                };
                let mut f = Map::new();
                for side in ["left", "right"] {
                    let v = focus.get(side).cloned().unwrap_or(Value::Null);
                    let ok = v.as_f64().map(|n| [1.0, 2.0, 3.0, 4.0, 5.0].contains(&n)).unwrap_or(false) || v == json!(true);
                    f.insert(side.into(), if ok { v } else { Value::Null });
                }
                let seen = match body.get("seen") {
                    Some(s) if truthy(s) => s.clone(),
                    _ => json!([]),
                };
                self.cams.report(&Value::Object(f), seen, "screen");
                Ok(json!({"ok": true}))
            }
            _ => Err("not found".into()),
        }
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
        match path {
            "/api/companion" => {
                // Bitfocus Companion: from this PC, or from another PC when allowed.
                if !local && !truthy(&self.config.key("companion_lan")) {
                    return Resp::json_status(
                        &json!({"error": "Companion on another PC isn't allowed to control this app: tick it in the app's Companion section"}),
                        403,
                    );
                }
                return match body_of(req).and_then(|b| if b.is_object() { companion::act(self, &b) } else { Err(no_get(&b)) }) {
                    Ok(v) => Resp::json(&v),
                    Err(e) => err400(e),
                };
            }
            "/api/draft/ingest" => {
                // An observer PC's reading of champ select.
                let r = body_of(req).and_then(|b| {
                    if !b.is_object() {
                        return Err(no_get(&b));
                    }
                    let draft = b.get("draft").cloned().unwrap_or(Value::Null);
                    if !draft.is_null() && !draft.is_object() {
                        return Err("Expected a draft object".into());
                    }
                    self.push_draft(if draft.is_null() { None } else { Some(&draft) }, "observer");
                    Ok(())
                });
                return match r {
                    Ok(()) => raw(r#"{"ok":true}"#, 200),
                    Err(e) => err400(e),
                };
            }
            "/api/sync" => {
                // Observer clients: sync commands (all clients, or this PC's game).
                let r = body_of(req).and_then(|b| {
                    if !b.is_object() {
                        return Err(no_get(&b));
                    }
                    let scope = if get(&b, "scope") == "gfx" { "gfx" } else { "all" };
                    let t = get(&b, "time");
                    let secs = if truthy(t) { crate::py::float_strict(t)? } else { 0.0 };
                    Ok(self.match_sync.issue(secs, scope))
                });
                return match r {
                    Ok(v) => Resp::json(&v),
                    Err(e) => err400(e),
                };
            }
            "/api/cam/poll" | "/api/cam/send" | "/api/cam/list" | "/api/cams/focus" => {
                let r = body_of(req).and_then(|b| if b.is_object() { self.cam_post(path, &b, &req.client) } else { Err(no_get(&b)) });
                return match r {
                    Ok(v) => Resp::json(&v),
                    Err(e) => err400(e),
                };
            }
            _ => {}
        }
        // Other PCs may read the HUD (when allowed), but only this PC can change it.
        if !local {
            return raw(r#"{"error":"Changes can only be made on the HUD PC"}"#, 403);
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
        if path == "/api/media" {
            // A background video, sent as raw bytes (too big for JSON).
            let length = req.header("content-length").and_then(|l| l.trim().parse::<u64>().ok()).unwrap_or(0);
            let r = (|| -> Result<Value, String> {
                let name = req.qs().get("filename").and_then(|v| v.first().cloned()).unwrap_or_default();
                let saved = self.save_media(&name, &req.body, length)?;
                let for_draft = req.qs().get("for").and_then(|v| v.first().cloned()).unwrap_or_default() == "draft";
                if for_draft {
                    self.config.update(&json!({"draft": {"bg_video": saved}})).map_err(|e| e.to_string())?;
                } else {
                    self.config.update(&json!({"bg_video": saved})).map_err(|e| e.to_string())?;
                }
                let base = saved.rsplit('/').next().unwrap_or("");
                self.log.info(format!("Background video set: {} ({} MB)", base, crate::py::fixed(length as f64 / 1e6, 1)));
                self.refresh(false);
                Ok(self.snapshot())
            })();
            return match r {
                Ok(v) => Resp::json(&v),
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
            let gv = |k: &str| -> Result<Value, String> { Ok(g(k)?.cloned().unwrap_or(Value::Null)) };
            match path {
                "/api/config" => {
                    if !is_obj {
                        return Err(format!("'{}' object has no attribute 'items'", py_type(&body)));
                    }
                    let before = self.cfg();
                    self.config.update(&body).map_err(|e| e.to_string())?;
                    self.series_check(&before);
                }
                "/api/sponsor" => {
                    let filename = gv("filename")?;
                    let saved = self.save_sponsor(&filename, need(&body, "data")?)?;
                    return Ok(Some(Resp::json(&json!({"path": saved}))));
                }
                "/api/sponsors" => {
                    let list = match g("sponsors")? {
                        Some(v) => v.clone(),
                        None => json!([]),
                    };
                    let items: Vec<Value> = match &list {
                        Value::Array(a) => a.clone(),
                        Value::String(t) => t.chars().map(|c| json!(c.to_string())).collect(),
                        Value::Object(o) => o.keys().map(|k| json!(k)).collect(),
                        other => return Err(format!("'{}' object is not iterable", py_type(other))),
                    };
                    let sponsors: Vec<String> = items.iter().map(py_str).filter(|p| self.dirs.web_file(p).is_some()).collect();
                    let secs_v = gv("seconds")?;
                    let secs = if truthy(&secs_v) { crate::py::float_strict(&secs_v)? } else { 5.0 };
                    let seconds = secs.min(60.0).max(1.0);
                    let white: Vec<Value> = self
                        .config
                        .with(|c| get(get(c, "sponsor_box"), "white").as_array().cloned())
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|p| sponsors.iter().any(|s| json!(s) == *p))
                        .collect();
                    self.config
                        .update(&json!({"sponsor_box": {"sponsors": sponsors, "seconds": crate::py::fnum(seconds), "white": white}}))
                        .map_err(|e| e.to_string())?;
                    self.log.info(if !sponsors.is_empty() {
                        format!("Sponsors saved: {} logo(s), {} s each", sponsors.len(), crate::py::fmt_g(seconds))
                    } else {
                        "Sponsors saved: none (the box shows just the background loop)".into()
                    });
                }
                "/api/logo" => {
                    let side = need(&body, "side")?.clone();
                    let filename = gv("filename")?;
                    let data = need(&body, "data")?.clone();
                    self.save_logo(&side, &filename, &data)?;
                }
                "/api/mode" => {
                    let mode = need(&body, "mode")?.clone();
                    let speed = g("speed")?.cloned();
                    self.set_mode(&mode, speed.as_ref())?;
                }
                "/api/network" => self.set_network(need(&body, "enabled")?)?,
                "/api/open" => self.open_folder(need(&body, "folder")?)?,
                "/api/custom-design" => {
                    let b = self.builder.lock().clone();
                    hud_builder::open_window(b.as_deref(), "Custom design · League HUD")?;
                }
                "/api/profiles/import" => {
                    let filename = gv("filename")?;
                    self.log.info(format!("Importing {}...", if filename.is_null() { "None".into() } else { py_str(&filename) }));
                    let data = crate::app::b64decode(need(&body, "data")?)?;
                    let name = gv("name")?;
                    let name_s = if name.is_null() { None } else { Some(py_str(&name)) };
                    let fname = if filename.is_null() { String::new() } else { py_str(&filename) };
                    let report = match psd_import::import_upload(&self.dirs, name_s.as_deref(), &fname, &data) {
                        Ok(r) => r,
                        Err(psd_import::ImportErr::Value(e)) => return Err(e),
                        Err(psd_import::ImportErr::Other(e)) => {
                            // a PSD the reader can't handle
                            self.log.error(format!("PSD import failed: {}", e));
                            return Err(format!("Couldn't read that PSD: {}", e));
                        }
                    };
                    self.config.update(&json!({"profile": report["id"]})).map_err(|e| e.to_string())?;
                    let missing: Vec<String> = report["missing_fonts"].as_array().map(|a| a.iter().map(py_str).collect()).unwrap_or_default();
                    self.log.info(format!(
                        "Imported HUD profile '{}': {} live fields{}",
                        py_str(&report["name"]),
                        report["fields"].as_array().map(|a| a.len()).or_else(|| report["fields"].as_object().map(|o| o.len())).unwrap_or(0),
                        if missing.is_empty() { String::new() } else { format!("; fonts to add: {}", missing.join(", ")) }
                    ));
                    self.refresh(false);
                    let mut out = Map::new();
                    out.insert("report".into(), report);
                    if let Value::Object(snap) = self.snapshot() {
                        out.extend(snap);
                    }
                    return Ok(Some(Resp::json(&Value::Object(out))));
                }
                "/api/profiles/font" => {
                    let id = py_str(need(&body, "id")?);
                    let filename = gv("filename")?;
                    let fname = if filename.is_null() { String::new() } else { py_str(&filename) };
                    let data = crate::app::b64decode(need(&body, "data")?)?;
                    let result = psd_import::add_font(&self.dirs, &id, &fname, &data)?;
                    let matched = get(&result, "matched");
                    self.log.info(format!(
                        "Font added to '{}'{}",
                        id,
                        if truthy(matched) { format!(" for {}", py_str(matched)) } else { String::new() }
                    ));
                }
                "/api/profiles/delete" => {
                    let id = need(&body, "id")?.clone();
                    profiles::delete(&self.dirs, &py_str(&id))?;
                    if self.config.key("profile") == id {
                        self.config.update(&json!({"profile": profiles::DEFAULT_PROFILE})).map_err(|e| e.to_string())?;
                    }
                    self.log.info(format!("Deleted HUD profile {}", py_str(&id)));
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
                    let open = g("open")?.map(truthy).unwrap_or(false);
                    let screen = g("screen")?.cloned().filter(|o| !o.is_null());
                    ow.set(open, screen.as_ref(), url.as_ref().map(py_str).as_deref())?;
                }
                "/api/animation/preview" => {
                    let name = gv("name")?;
                    let side = gv("side")?;
                    if name != "first_blood" || !(side == "left" || side == "right") {
                        return Err("Unknown animation".into());
                    }
                    *self.preview.lock() = json!({"name": name, "side": side, "id": crate::py::fnum(now())});
                }
                "/api/role" => {
                    // (a browser on another device never switches this PC's client: it opens the one this PC is on)
                    let role = gv("role")?;
                    let remote = req.header("x-scc-remote-ip").is_some();
                    let cur = self.role();
                    let differs = cur.as_ref().map(|c| json!(c) != role).unwrap_or(false);
                    if !(remote && cur.is_some() && differs) {
                        match &role {
                            Value::Null => self.set_role(None)?,
                            Value::String(t) => self.set_role(Some(t))?,
                            other => return Err(format!("Unknown client: {}", py_str(other))),
                        }
                    }
                }
                "/api/draft/read" => self.set_draft_read(truthy(&gv("enabled")?))?,
                "/api/draft/logo" => {
                    let filename = gv("filename")?;
                    self.save_draft_logo(&filename, need(&body, "data")?)?;
                }
                "/api/draft/demo" => self.draft_demo(truthy(&gv("on")?)),
                "/api/fearless/record" => {
                    self.record_fearless(None)?;
                }
                "/api/fearless/remove" => {
                    let mut games: Vec<Value> =
                        self.config.with(|c| get(get(c, "fearless"), "games").as_array().cloned()).unwrap_or_default();
                    let idx = crate::py::int_strict(need(&body, "index")?)?;
                    let n = games.len() as i64;
                    let i = if idx < 0 { idx + n } else { idx };
                    if i < 0 || i >= n {
                        return Err(if n == 0 { "pop from empty list".into() } else { "pop index out of range".into() });
                    }
                    games.remove(i as usize);
                    self.config.update(&json!({"fearless": {"games": games}})).map_err(|e| e.to_string())?;
                }
                "/api/fearless/clear" => {
                    self.config.update(&json!({"fearless": {"games": []}})).map_err(|e| e.to_string())?;
                    self.log.info("Fearless: earlier games' picks cleared");
                }
                "/api/companion/network" => self.set_companion_lan(&gv("enabled")?)?,
                "/api/match/sync-all" => {
                    self.sync_all()?;
                }
                "/api/match/sync-gfx" => {
                    self.sync_gfx_to_me()?;
                }
                "/api/match/enable" => self.enable_time_control(false)?,
                "/api/teams/swap" => self.swap_teams(true),
                "/api/cams/test" => return Ok(Some(Resp::json(&self.director_test()))),
                "/api/screen-gold/test" => return Ok(Some(Resp::json(&self.screen_gold.test()))),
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
    let port = int(get(&cfg, "http_port"), 8777) as u16;
    let hp = int(get(&cfg, "https_port"), 0);
    let https_port = if hp != 0 { hp as u16 } else { port + 2 };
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
    app.screen_gold.start();
    app.director.start();
    app.updater.check_in_background();
    let a = app.clone();
    let _ = std::thread::Builder::new().name("lol-poller".into()).spawn(move || a.run_poller());
    let a = app.clone();
    let _ = std::thread::Builder::new().name("lol-follower".into()).spawn(move || a.run_follower());
    if truthy(get(&app.config.key("draft"), "read")) {
        app.draft_reader.set_enabled(true);
    }
    // Custom design: design your own HUD (or bring in a .psd / .fig / .sccgfx) on this HUD's data.
    let w = Arc::downgrade(app);
    let builder = hud_builder::start(hud_builder::Options {
        game: "lol".into(),
        title: "League HUD".into(),
        snapshot: Arc::new(move || match w.upgrade() {
            Some(a) => Ok(a.builder_snapshot()),
            None => Err("the HUD stopped".to_string()),
        }),
        data_dir: app.dirs.data.clone(),
        port: None,
        host_url: hud_builder::HostUrl::Fixed(format!("http://127.0.0.1:{}", port)),
    });
    *app.builder.lock() = builder;
    app.log.info(format!("League HUD {} running - control panel http://localhost:{}/control", app.updater.current, port));
    app.log.info(format!("Overlay (browser source, 1920x1080): http://localhost:{}/overlay", port));
    app.log.info(format!("vMix data source: http://localhost:{}/hud.csv  - file: {}", port, app.config.output_dir().to_string_lossy()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // (test_hud.py ProfileTests.test_byte_ranges)
    #[test]
    fn byte_ranges() {
        assert_eq!(parse_range(Some("bytes=0-"), 1000), Some((0, 999)));
        assert_eq!(parse_range(Some("bytes=100-199"), 1000), Some((100, 199)));
        assert_eq!(parse_range(Some("bytes=-50"), 1000), Some((950, 999)));
        assert_eq!(parse_range(Some("bytes=2000-"), 1000), None);
        assert_eq!(parse_range(None, 1000), None);
    }
}
