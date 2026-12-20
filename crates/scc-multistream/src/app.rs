//! Port of apps/multistream/multistream/app.py: the control panel's page
//! and its API, on this PC only (127.0.0.1).
//!
//! Multistream works off stream keys alone: paste each platform's key,
//! switch it on, and it goes live when OBS / vMix streams in. Every change
//! applies (and is saved) at once; there's no Save button to forget.

use crate::log::{log, since};
use crate::relay::Relay;
use crate::selftest::Runner;
use crate::settings::{missing, server_of, Settings, PLATFORMS};
use crate::updater::{clean_up_old_update, Updater};
use parking_lot::Mutex;
use scc_core::http::{Req, Resp, Server};
use scc_core::pyjson::{py_str, truthy};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::Arc;

pub struct StreamApp {
    pub settings: Arc<Settings>,
    pub relay: Arc<Relay>,
    pub updater: Updater,
    pub test: Arc<Runner>,
    pub web_dir: PathBuf,
    pub data_dir: PathBuf,
    /// Don't start the relay with the panel (the API test's `relay.start = lambda: None`).
    pub no_relay: bool,
    server: Mutex<Option<Server>>,
}

impl StreamApp {
    /// `StreamApp(settings, relay)`
    pub fn new(settings: Arc<Settings>, relay: Option<Arc<Relay>>) -> StreamApp {
        let relay = relay.unwrap_or_else(|| Arc::new(Relay::new(settings.clone(), None)));
        let data_dir = crate::config::data_dir();
        StreamApp {
            settings,
            relay,
            updater: Updater::new(data_dir.clone(), Some(crate::log::get())),
            test: Arc::new(Runner::new()),
            web_dir: crate::config::web_dir(),
            data_dir,
            no_relay: false,
            server: Mutex::new(None),
        }
    }

    /// `state()`
    pub fn state(&self) -> Value {
        let dests: Vec<Value> = self
            .settings
            .destinations()
            .iter()
            .map(|d| {
                let mut m = Map::new();
                for k in ["id", "platform", "name", "enabled", "key", "video", "bitrate"] {
                    m.insert(k.into(), d.get(k).cloned().unwrap_or(Value::Null));
                }
                m.insert("server".into(), json!(server_of(d)));
                m.insert("missing".into(), json!(missing(d)));
                let fixed = d.get("platform").and_then(crate::settings::platform).map(|p| p.fixed).unwrap_or(false);
                m.insert("fixed".into(), json!(fixed));
                Value::Object(m)
            })
            .collect();
        let mut platforms = Map::new();
        for p in PLATFORMS.iter() {
            platforms.insert(p.key.into(), json!({"name": p.name, "server": p.server, "help": p.help, "fixed": p.fixed}));
        }
        json!({"destinations": dests, "relay": self.relay.state(), "platforms": platforms,
               "test": self.test.info(), "update": self.updater.info()})
    }

    pub fn port(&self) -> Option<u16> {
        self.server.lock().as_ref().map(|s| s.port)
    }
}

/// `_send(body, ctype, status)`: no CORS header (pages on other sites can't
/// read the keys).
fn send(body: Vec<u8>, ctype: &str, status: u16) -> Resp {
    Resp::new(status).header("Content-Type", ctype).header("Cache-Control", "no-store").body(body)
}

fn js(v: &Value, status: u16) -> Resp {
    send(scc_core::pyjson::dumps(v).into_bytes(), "application/json", status)
}

/// BaseHTTPRequestHandler's `send_error(code, message)` page.
fn http_error(code: u16, message: &str, explain: &str) -> Resp {
    let body = format!(
        "<!DOCTYPE HTML>\n<html lang=\"en\">\n    <head>\n        <meta charset=\"utf-8\">\n        <title>Error response</title>\n    </head>\n    <body>\n        <h1>Error response</h1>\n        <p>Error code: {}</p>\n        <p>Message: {}.</p>\n        <p>Error code explanation: {} - {}.</p>\n    </body>\n</html>\n",
        code, message, code, explain
    );
    Resp::new(code).header("Content-Type", "text/html;charset=utf-8").header("Connection", "close").body(body)
}

/// `urlparse(origin).hostname`
fn hostname(url: &str) -> Option<String> {
    // scheme: letters first, then letters, digits, + - .
    let rest = match url.find(':') {
        Some(i)
            if i > 0
                && url[..i].chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
                && url[..i].chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) =>
        {
            &url[i + 1..]
        }
        _ => url,
    };
    let rest = rest.strip_prefix("//")?;
    let netloc = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = netloc.rsplit('@').next().unwrap_or("");
    let host = if let Some(h) = host.strip_prefix('[') {
        h.split(']').next().unwrap_or("")
    } else {
        host.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        None
    } else {
        Some(host.to_lowercase())
    }
}

/// `int(x or 0)` of /api/log's `after` (None: Python's ValueError).
fn after_of(query: &str) -> Option<i128> {
    let mut after: Option<&str> = None;
    for p in query.split('&') {
        if let Some((k, v)) = p.split_once('=') {
            if k == "after" {
                after = Some(v);
            }
        }
    }
    match after {
        None | Some("") => Some(0),
        Some(v) => {
            let t = crate::settings::py_strip(v);
            let (neg, d) = match t.strip_prefix('-') {
                Some(r) => (true, r),
                None => (false, t.strip_prefix('+').unwrap_or(t)),
            };
            if d.is_empty() || d.starts_with('_') || d.ends_with('_') || d.contains("__") || !d.chars().all(|c| c.is_ascii_digit() || c == '_') {
                return None;
            }
            let n: i128 = d.replace('_', "").parse().unwrap_or(i128::MAX);
            Some(if neg { -n } else { n })
        }
    }
}

/// `json.loads(body or b"{}")`: Err(the ValueError's message).
fn body_of(req: &Req) -> Result<Value, String> {
    if req.body.is_empty() {
        return Ok(json!({}));
    }
    let text = std::str::from_utf8(&req.body).map_err(|e| {
        let pos = e.valid_up_to();
        format!("'utf-8' codec can't decode byte 0x{:02x} in position {}: invalid start byte", req.body[pos], pos)
    })?;
    if let Some(msg) = scc_core::pyjson::loads_error(text) {
        return Err(msg);
    }
    scc_core::pyjson::loads(text).map_err(|e| e.to_string())
}

/// What `body.get(...)` does on a body that isn't an object (an
/// AttributeError the Python doesn't catch: its connection just closes; here
/// a 500 says so).
fn not_a_dict(v: &Value) -> Resp {
    let t = match v {
        Value::Array(_) => "list",
        Value::String(_) => "str",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::Bool(_) => "bool",
        _ => "NoneType",
    };
    js(&json!({"error": format!("'{}' object has no attribute 'get'", t)}), 500)
}

pub fn handle(app: &Arc<StreamApp>, req: Req) -> Resp {
    match req.method.as_str() {
        "GET" => do_get(app, &req),
        "POST" => do_post(app, &req),
        m => http_error(501, &format!("Unsupported method ({})", py_repr(m)), "Server does not support this operation"),
    }
}

fn py_repr(s: &str) -> String {
    crate::settings::py_repr_str(s)
}

fn do_get(app: &Arc<StreamApp>, req: &Req) -> Resp {
    let mut path = req.path.as_str();
    if path == "/" {
        path = "/index.html";
    }
    if path == "/api/state" {
        return js(&app.state(), 200);
    }
    if path == "/api/log" {
        return match after_of(&req.query) {
            Some(after) => js(&json!({"lines": since(after)}), 200),
            None => js(&json!({"error": "invalid literal for int() with base 10"}), 500),
        };
    }
    let rel = scc_core::util::unquote(path);
    match scc_core::paths::safe_join(&app.web_dir, &rel) {
        Some(full) => match std::fs::read(&full) {
            Ok(b) => send(b, &scc_core::http::mime_for(&full), 200),
            Err(_) => js(&json!({"error": "not found"}), 404),
        },
        None => js(&json!({"error": "not found"}), 404),
    }
}

fn do_post(app: &Arc<StreamApp>, req: &Req) -> Resp {
    // Pages on other sites can't drive the relay (or read keys) through the browser.
    if let Some(origin) = req.header("origin") {
        if origin != "null" {
            let h = hostname(origin);
            if h.as_deref() != Some("127.0.0.1") && h.as_deref() != Some("localhost") {
                return js(&json!({"error": "forbidden"}), 403);
            }
        }
    }
    let path = req.path.as_str();
    let body = match body_of(req) {
        Ok(b) => b,
        Err(e) => return js(&json!({"error": e}), 400),
    };
    let bad = |e: String| js(&json!({"error": e}), 400);
    match path {
        "/api/destination" => {
            let Some(d) = body.as_object() else { return not_a_dict(&body) };
            let dest = match app.settings.update_destination(d) {
                Ok(x) => x,
                Err(e) => return bad(e.to_string()),
            };
            let name = py_str(dest.get("name").unwrap_or(&Value::Null));
            if d.contains_key("enabled") {
                let on = truthy(dest.get("enabled").unwrap_or(&Value::Null));
                log(format!("{}: switched {}", name, if on { "on" } else { "off" }), "info");
            } else if d.contains_key("key") {
                let saved = truthy(dest.get("key").unwrap_or(&Value::Null));
                log(format!("{}: stream key {}", name, if saved { "saved" } else { "cleared" }), "info");
            }
        }
        "/api/destination/remove" => {
            let Some(d) = body.as_object() else { return not_a_dict(&body) };
            if let Err(e) = app.settings.remove_destination(d.get("id").unwrap_or(&Value::Null)) {
                return bad(e.to_string());
            }
        }
        "/api/lan" => {
            let Some(d) = body.as_object() else { return not_a_dict(&body) };
            let lan = truthy(d.get("lan").unwrap_or(&Value::Null));
            if let Err(e) = app.settings.set(&[("lan", json!(lan))]) {
                return bad(e.to_string());
            }
            if let Err(e) = app.relay.restart(Some(lan)) {
                return bad(crate::procs::os_error_str(&e));
            }
        }
        "/api/restart" => {
            if let Err(e) = app.relay.restart(None) {
                return bad(crate::procs::os_error_str(&e));
            }
        }
        "/api/test" => app.test.start(),
        _ => return js(&json!({"error": "not found"}), 404),
    }
    if let Err((kind, msg)) = app.relay.poke() {
        // (ValueError is caught and said; the Python drops the connection on the others)
        return js(&json!({"error": msg}), if kind == "ValueError" { 400 } else { 500 });
    }
    js(&app.state(), 200)
}

/// `start(app, port)`: serve the page on 127.0.0.1:port and start the
/// relay. Err when the port is taken (or MediaMTX couldn't be started).
pub fn start(app: &Arc<StreamApp>, port: u16) -> std::io::Result<u16> {
    let a = app.clone();
    let server = scc_core::http::serve("127.0.0.1", port, Arc::new(move |req: Req| handle(&a, req)))?;
    let port = server.port;
    *app.server.lock() = Some(server);
    clean_up_old_update(&app.data_dir);
    if !app.no_relay {
        if let Err(e) = app.relay.start() {
            stop(app);
            return Err(e);
        }
    }
    log(format!("SCC Multistream {} running at http://127.0.0.1:{}/", app.updater.current, port), "info");
    Ok(port)
}

/// `stop(app)`: the relay (every FFmpeg and MediaMTX), the test if one is
/// running, the panel.
pub fn stop(app: &StreamApp) {
    app.test.stop();
    if !app.no_relay {
        app.relay.stop();
    }
    if let Some(s) = app.server.lock().take() {
        s.stop();
    }
}
