//! Port of sccbe/rosnet.py: run of show templates between PCs on the network.
//!
//! Each SCC Broadcast Engine listens on [`NET_PORT`] (all networks) for "who
//! are you?" (GET /api/ros/hello) and "here are some templates" (POST
//! /api/ros/receive), and, when Browser control is on, for a browser on
//! another device: its page (/) asks for this PC's browser code, then lists
//! this PC's game HUDs to control. Everything else stays on 127.0.0.1:8770.
//!
//! Finding the other PCs: the GFX Engine's list of engines it has heard on
//! the network, the Control PC, and every address on this PC's own networks
//! (each /24) answering on NET_PORT.

use crate::log::log;
use crate::ros::{read_doc, RunOfShow};
use scc_core::http::{Req, Resp, Server};
use scc_core::pyjson;
use scc_shared::{netpeers, remoteaccess};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub const NET_PORT: u16 = 8771;
static PORT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(NET_PORT);

/// The port other PCs are reached on ([`NET_PORT`]; tests change it).
pub fn net_port() -> u16 {
    PORT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Tests: another port in place of [`NET_PORT`] (the Python tests set `rosnet.NET_PORT`).
pub fn set_net_port(p: u16) {
    PORT.store(p, std::sync::atomic::Ordering::Relaxed);
}
pub const APP: &str = "scc-broadcast-engine";
pub const MAX_BODY: usize = 4 * 1024 * 1024;

pub fn pc_name() -> String {
    let n = netpeers::hostname();
    if n.is_empty() {
        "This PC".into()
    } else {
        n
    }
}

/// This PC's IPv4 addresses on private networks.
pub fn own_addresses() -> Vec<String> {
    netpeers::own_addresses()
}

/// "192.168.2.41", "STREAM-PC", "http://192.168.2.41:8770/..." -> http://host:NET_PORT.
pub fn address(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Type the other PC's address (e.g. 192.168.2.41)".into());
    }
    let full = if text.contains("://") { text.to_string() } else { format!("http://{}", text) };
    let host = crate::config::url_parts(&full).map(|p| p.1).unwrap_or_default();
    if host.is_empty() {
        return Err(format!("That doesn't look like an address: {}", text));
    }
    let host = if host.contains(':') { format!("[{}]", host) } else { host };
    Ok(format!("http://{}:{}", host, net_port()))
}

fn host_of(base: &str) -> String {
    crate::config::url_parts(base).map(|p| p.1).unwrap_or_default()
}

pub fn hello(base: &str, timeout: f64) -> Result<Value, String> {
    let h = crate::net::get_json(&format!("{}/api/ros/hello", base), timeout).map_err(|e| e.to_string())?;
    if h.get("app").and_then(Value::as_str) != Some(APP) {
        return Err("That isn't an SCC Broadcast Engine".into());
    }
    Ok(h)
}

/// Runs f over items with up to `workers` threads, keeping the order.
pub fn pool_map<T: Sync, R: Send>(items: &[T], workers: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let n = items.len();
    if n == 0 {
        return vec![];
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out: Vec<parking_lot::Mutex<Option<R>>> = (0..n).map(|_| parking_lot::Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..workers.min(n) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if i >= n {
                    break;
                }
                *out[i].lock() = Some(f(&items[i]));
            });
        }
    });
    out.into_iter().map(|m| m.into_inner().expect("done")).collect()
}

/// The other SCC Broadcast Engines answering: [{"name", "address", "version", "templates"}].
pub fn find(hints: &[String], scan: bool) -> Vec<Value> {
    let own = own_addresses();
    let mut mine: Vec<String> = own.clone();
    mine.push("127.0.0.1".into());
    mine.push("localhost".into());
    let mut hosts: Vec<String> = vec![];
    for h in hints {
        let Ok(a) = address(h) else { continue };
        let host = host_of(&a);
        if !host.is_empty() && !mine.contains(&host) && !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    if scan {
        for ip in netpeers::candidates(Some(&own), &mine) {
            if !hosts.contains(&ip) {
                hosts.push(ip);
            }
        }
    }
    let up: Vec<String> = pool_map(&hosts, 128, |h| crate::net::reachable(h, net_port(), 0.4))
        .into_iter()
        .zip(hosts.iter())
        .filter(|(ok, _)| *ok)
        .map(|(_, h)| h.clone())
        .collect();
    let mut found: Vec<Value> = pool_map(&up, 128, |host| {
        let h = hello(&format!("http://{}:{}", host, net_port()), 1.5).ok()?;
        let name: String = h.get("name").filter(|v| pyjson::truthy(v)).map(pyjson::py_str).unwrap_or_else(|| host.clone()).chars().take(60).collect();
        Some(json!({"name": name, "address": host,
                    "version": h.get("version").filter(|v| pyjson::truthy(v)).map(pyjson::py_str).unwrap_or_default(),
                    "templates": h.get("templates").and_then(Value::as_i64).unwrap_or(0)}))
    })
    .into_iter()
    .flatten()
    .collect();
    found.sort_by_key(|x| x["name"].as_str().unwrap_or("").to_lowercase());
    found
}

/// Send an export_doc to another PC. Returns its answer ({"added", "replaced", "name"}).
pub fn send(to: &str, doc: &Value, mode: &str, timeout: f64) -> Result<Value, String> {
    let base = address(to)?;
    let body = json!({"doc": doc, "mode": mode, "from": pc_name()});
    match crate::net::post_json(&format!("{}/api/ros/receive", base), &body, timeout) {
        Ok(v) => Ok(v),
        Err(e @ crate::net::Error::Http { .. }) => {
            Err(e.error_text().unwrap_or_else(|| format!("That PC said {}", e.code().unwrap_or(0))))
        }
        Err(e) => Err(format!(
            "Can't reach an SCC Broadcast Engine at {} ({}). Is it open on that PC? On another network (VLAN), Settings > Network > Check another PC says what's in the way.",
            host_of(&base),
            e
        )),
    }
}

/// `html.escape`.
pub fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// Browser control: this PC's game HUDs, each a link to its control page.
pub fn hub_page(huds: &[Value], host: &str) -> String {
    let host = if host.contains(':') { format!("[{}]", host) } else { host.to_string() };
    let rows: String = huds
        .iter()
        .map(|h| {
            format!(
                "<a class='hud' href='http://{}:{}{}'><span class='dot'></span>{}<small>{}</small></a>",
                html_escape(&host),
                h["port"].as_i64().unwrap_or(0),
                html_escape(h["path"].as_str().unwrap_or("")),
                html_escape(h["title"].as_str().unwrap_or("")),
                if h.get("role").and_then(Value::as_str) == Some("observer") { "Observer Client" } else { "Control" }
            )
        })
        .collect();
    let body = format!(
        "<h1>{}</h1><p>Pick a game HUD to control from this browser.</p>{}<p class='foot'>The HUD works as it does on that PC: what you change here goes on air.</p>",
        html_escape(&pc_name()),
        if rows.is_empty() {
            "<p>No game HUD is running on this PC. Switch one on in SCC Broadcast Engine there (Settings &gt; Parts on this PC).</p>".to_string()
        } else {
            rows
        }
    );
    remoteaccess::page("Browser control", &body)
}

pub type Huds = Arc<dyn Fn() -> Vec<Value> + Send + Sync>;

fn json_reply(data: &Value, code: u16) -> Resp {
    Resp::new(code)
        .header("Content-Type", "application/json")
        .header("Cache-Control", "no-store")
        .body(pyjson::dumps(data))
}

/// Browser control's own pages: Some when it answered.
fn browser(req: &Req, huds: &Option<Huds>) -> Option<Resp> {
    if req.path == remoteaccess::LOGIN {
        return Some(remoteaccess::login(req, "this PC's HUDs", remoteaccess::LOGIN, "/"));
    }
    if (req.path == "/" || req.path == "/index.html") && req.method == "GET" {
        let s = remoteaccess::load();
        let html = "text/html; charset=utf-8";
        if !s.on {
            return Some(remoteaccess::write(403, remoteaccess::off_page(), html, &[]));
        }
        if !remoteaccess::authorized(req, &s) {
            return Some(remoteaccess::write(200, remoteaccess::login_page("/", "", "this PC's HUDs", remoteaccess::LOGIN), html, &[]));
        }
        let mut host = remoteaccess::host_of(req.header("host").unwrap_or(""));
        if host.is_empty() {
            host = pc_name();
        }
        let list = huds.as_ref().map(|f| f()).unwrap_or_default();
        return Some(remoteaccess::write(200, hub_page(&list, &host), html, &[]));
    }
    None
}

pub fn handle(ros: &RunOfShow, huds: &Option<Huds>, req: Req) -> Resp {
    if req.method == "GET" || req.method == "HEAD" {
        if let Some(r) = browser(&req, huds) {
            return r;
        }
        if req.path == "/api/ros/hello" {
            return json_reply(
                &json!({"app": APP, "name": pc_name(), "version": crate::version::VERSION, "templates": ros.templates().len()}),
                200,
            );
        }
        return json_reply(&json!({"error": "not found"}), 404);
    }
    if req.method != "POST" {
        return Resp::new(501)
            .header("Content-Type", "text/html;charset=utf-8")
            .body(format!("Unsupported method ('{}')", req.method));
    }
    if let Some(r) = browser(&req, huds) {
        return r;
    }
    if req.path != "/api/ros/receive" {
        return json_reply(&json!({"error": "not found"}), 404);
    }
    // JSON only: a web page can't send that to another PC without asking first.
    let ctype = req.header("content-type").unwrap_or("").split(';').next().unwrap_or("").trim().to_string();
    if ctype != "application/json" {
        return json_reply(&json!({"error": "Expected JSON"}), 415);
    }
    let n = req.header("content-length").and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(0);
    if n <= 0 || n as usize > MAX_BODY {
        return json_reply(&json!({"error": "Too big"}), 413);
    }
    let r = (|| -> Result<(Vec<Value>, String, Value), String> {
        let text = String::from_utf8(req.body.to_vec()).map_err(|e| e.to_string())?;
        let body = pyjson::loads(&text).map_err(|e| pyjson::loads_error(&text).unwrap_or_else(|| e.to_string()))?;
        if !body.is_object() {
            return Err(format!("'{}' object has no attribute 'get'", py_type(&body)));
        }
        let templates = read_doc(body.get("doc").unwrap_or(&Value::Null))?;
        let source: String = body
            .get("from")
            .filter(|v| pyjson::truthy(v))
            .map(pyjson::py_str)
            .unwrap_or_else(|| req.client.clone())
            .chars()
            .take(60)
            .collect();
        let mode = body.get("mode").filter(|v| pyjson::truthy(v)).map(pyjson::py_str).unwrap_or_else(|| "keep".into());
        let result = ros.import_templates(&templates, &mode, &source)?;
        Ok((templates, source, result))
    })();
    match r {
        Err(e) => json_reply(&json!({"error": e}), 400),
        Ok((templates, source, mut result)) => {
            let names: Vec<String> = result["added"]
                .as_array()
                .into_iter()
                .flatten()
                .chain(result["replaced"].as_array().into_iter().flatten())
                .map(pyjson::py_str)
                .collect();
            log(format!("Run of show: got {} template(s) from {} ({})", templates.len(), source, names.join(", ")), "info");
            result["name"] = Value::String(pc_name());
            json_reply(&result, 200)
        }
    }
}

fn py_type(v: &Value) -> &'static str {
    match v {
        Value::Array(_) => "list",
        Value::String(_) => "str",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::Bool(_) => "bool",
        Value::Null => "NoneType",
        Value::Object(_) => "dict",
    }
}

pub fn start(ros: Arc<RunOfShow>, port: u16, huds: Option<Huds>) -> Option<Server> {
    let handler: scc_core::http::Handler = Arc::new(move |req| handle(&ros, &huds, req));
    match scc_core::http::serve("0.0.0.0", port, handler) {
        Ok(s) => Some(s),
        Err(e) => {
            log(format!("Run of show: can't take templates from other PCs (port {}: {})", port, crate::net::py_oserror(&e)), "warn");
            None
        }
    }
}

#[allow(dead_code)]
fn _unused(_: Duration) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(address("192.168.2.41").unwrap(), "http://192.168.2.41:8771");
        assert_eq!(address("http://STREAM-PC:8770/x").unwrap(), "http://stream-pc:8771");
        assert!(address("  ").is_err());
    }

    #[test]
    fn hub_page_lists_huds() {
        let p = hub_page(&[json!({"key": "val", "title": "VALORANT", "port": 8778, "role": null, "path": "/control"})], "10.0.0.5");
        assert!(p.contains("href='http://10.0.0.5:8778/control'"));
        assert!(p.contains("<small>Control</small>"));
        assert!(hub_page(&[], "x").contains("No game HUD is running"));
    }

    #[test]
    fn pool_keeps_order() {
        let v: Vec<i32> = (0..50).collect();
        assert_eq!(pool_map(&v, 8, |x| x * 2), v.iter().map(|x| x * 2).collect::<Vec<_>>());
    }
}
