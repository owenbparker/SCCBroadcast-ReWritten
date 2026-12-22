//! Port of apps/gfxengine/gfxengine/app.py: the request handler
//! (`make_handler`) and the web server (`Server`, `start`).
//!
//! Same paths, JSON and status codes as the Python. The handler answers on
//! the blocking pool of scc-core's server; `/api/stream` (server-sent events)
//! runs in its own thread and sends only the state parts that changed.

use crate::engine::{is_local, key_check, new_key, open_folder, Engine, Part};
use crate::error::{need, need_str, Error, R};
use crate::py::{self, g};
use crate::{companion, config, discover, export, matchstats, project, share, wsshare};
use parking_lot::Mutex;
use regex::Regex;
use scc_core::http::{self, Req, Resp};
use scc_core::pyjson;
use scc_core::util::{quote, unquote};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

pub const SHELL_PREFIX: &str = "/sccbe";
const NOT_ALLOWED: &str = "This engine doesn't allow other PCs (Outputs > Network)";
/// Files up to this size are read whole; bigger ones are sent bit by bit.
const READ_WHOLE: u64 = 8 << 20;

fn log() -> Arc<scc_core::log::Log> {
    crate::log()
}

fn host_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^[A-Za-z0-9.\-]+(:\d{1,5})?$|^\[[0-9A-Fa-f:.]+\](:\d{1,5})?$").unwrap())
}

fn web_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^https?://").unwrap())
}

/// `SCCBE_SHELL` (set by the app): its own pages, for /sccbe/...
pub fn shell_url() -> String {
    std::env::var("SCCBE_SHELL").unwrap_or_default()
}

/// `PAGES`
fn page(path: &str) -> Option<&'static str> {
    match path {
        "/" => Some("/control"),
        "/control" => Some("control.html"),
        "/output" => Some("output.html"),
        _ => None,
    }
}

/// `mimetypes.guess_type` with the types app.py adds.
pub fn mime(path: &Path) -> String {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "ttc" => "font/collection".into(),
        _ => http::mime_for_ext(&ext).into(),
    }
}

/// `parse_range(header, size)`
pub fn parse_range(header: Option<&str>, size: u64) -> Option<(u64, u64)> {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"^bytes=(\d*)-(\d*)$").unwrap());
    let c = re.captures(header.unwrap_or(""))?;
    let (a, b) = (&c[1], &c[2]);
    if a.is_empty() && b.is_empty() {
        return None;
    }
    let (start, end): (u64, i128) = if !a.is_empty() {
        let s = a.parse::<u64>().ok()?;
        let e = if b.is_empty() { size as i128 - 1 } else { b.parse::<i128>().ok()? };
        (s, e)
    } else {
        let n = b.parse::<u64>().ok()?;
        (size.saturating_sub(n), size as i128 - 1)
    };
    if start >= size || (start as i128) > end {
        return None;
    }
    Some((start, (end.min(size as i128 - 1)) as u64))
}

fn jr(v: &Value) -> Resp {
    Resp::json(v)
}

fn js(v: &Value, status: u16) -> Resp {
    Resp::json_status(v, status)
}

fn not_found() -> Resp {
    js(&json!({"error": "not found"}), 404)
}

/// `_file(path, cache)`: Range, Accept-Ranges, max-age=3600 or no-cache.
pub fn file(path: &Path, req: &Req, cache: bool) -> Resp {
    let Ok(meta) = std::fs::metadata(path) else { return not_found() };
    let size = meta.len();
    let ctype = mime(path);
    let span = parse_range(req.header("range"), size);
    let (start, end) = span.unwrap_or((0, size.saturating_sub(1)));
    let length = if size == 0 { 0 } else { end - start + 1 };
    let status = if span.is_some() { 206 } else { 200 };
    let mut resp = if length <= READ_WHOLE || req.method == "HEAD" {
        let body = if req.method == "HEAD" { Vec::new() } else { read_span(path, start, length).unwrap_or_default() };
        Resp::new(status).body(body)
    } else {
        let p = path.to_path_buf();
        let mut r = Resp::stream(status, &ctype, move |tx| {
            use std::io::{Read, Seek, SeekFrom};
            let Ok(mut f) = std::fs::File::open(&p) else { return };
            if f.seek(SeekFrom::Start(start)).is_err() {
                return;
            }
            let mut left = length;
            let mut buf = vec![0u8; 1 << 20];
            while left > 0 {
                let n = (left.min(1 << 20)) as usize;
                match f.read(&mut buf[..n]) {
                    Ok(0) | Err(_) => break,
                    Ok(k) => {
                        if !tx.send(buf[..k].to_vec()) {
                            return;
                        }
                        left -= k as u64;
                    }
                }
            }
        });
        r.headers.clear();
        r
    };
    resp = resp.header("Content-Type", ctype).header("Accept-Ranges", "bytes").header("Content-Length", length.to_string());
    if span.is_some() {
        resp = resp.header("Content-Range", format!("bytes {}-{}/{}", start, end, size));
    }
    resp.header("Cache-Control", if cache { "max-age=3600" } else { "no-cache" }).header("Access-Control-Allow-Origin", "*")
}

fn read_span(path: &Path, start: u64, length: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::with_capacity(length as usize);
    f.take(length).read_to_end(&mut buf)?;
    Ok(buf)
}

/// A header value as hyper takes it: the Python sends latin-1, which hyper
/// refuses; characters outside ASCII are left out (`filename*` has them).
fn header_safe(s: &str) -> String {
    s.chars().filter(|c| (' '..='~').contains(c)).collect()
}

fn attachment(plain: &str, full: Option<&str>, ext: &str) -> String {
    let mut h = format!("attachment; filename=\"{}{}\"", header_safe(plain), ext);
    if let Some(n) = full {
        h.push_str(&format!("; filename*=UTF-8''{}{}", quote(n), ext));
    }
    h
}

/// Python's `str.encode("ascii", "ignore").decode().strip()`.
fn ascii_plain(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii()).collect::<String>().trim().to_string()
}

/// The handler's error replies.
fn error_resp(e: &Error, id: &str) -> Resp {
    match e {
        Error::Key(_) => js(&json!({"error": format!("Missing or unknown: {}", e.message())}), 400),
        Error::Paired(m, code) => js(&json!({"error": m, "code": code, "id": id}), 409),
        Error::KeyNeeded(m) => js(&json!({"error": m, "code": "key_needed"}), 400),
        Error::Value(m) => js(&json!({"error": m}), 400),
    }
}

/// `int(x)` for a JSON value (ValueError / TypeError as Python says them).
fn py_int(v: &Value) -> R<i64> {
    match v {
        Value::Bool(b) => Ok(*b as i64),
        Value::Number(n) => Ok(n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0).trunc() as i64)),
        Value::String(s) => {
            let t = s.trim().replace('_', "");
            t.parse::<i64>().map_err(|_| Error::Value(format!("invalid literal for int() with base 10: {}", crate::error::py_repr(s))))
        }
        other => Err(Error::Value(format!(
            "int() argument must be a string, a bytes-like object or a real number, not '{}'",
            py_type(other)
        ))),
    }
}

fn py_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `float(text)` (ValueError as Python says it).
fn py_float_of(s: &str) -> R<f64> {
    let t = s.trim();
    let l = t.to_ascii_lowercase();
    let v = match l.trim_start_matches(['+', '-']) {
        "inf" | "infinity" => Some(if l.starts_with('-') { f64::NEG_INFINITY } else { f64::INFINITY }),
        "nan" => Some(f64::NAN),
        _ => t.replace('_', "").parse::<f64>().ok().filter(|_| !t.is_empty()),
    };
    v.ok_or_else(|| Error::Value(format!("could not convert string to float: {}", crate::error::py_repr(s))))
}

/// `ipaddress.IPv4Address(text)`'s complaint, or None when it's an address.
pub fn ipv4_problem(addr: &str) -> Option<String> {
    let r = crate::error::py_repr(addr);
    if addr.is_empty() {
        return Some("Address cannot be empty".into());
    }
    let octets: Vec<&str> = addr.split('.').collect();
    if octets.len() != 4 {
        return Some(format!("Expected 4 octets in {}", r));
    }
    for o in octets {
        if o.is_empty() {
            return Some(format!("Empty octet not permitted in {}", r));
        }
        if !o.chars().all(|c| c.is_ascii_digit()) {
            return Some(format!("Only decimal digits permitted in {} in {}", crate::error::py_repr(o), r));
        }
        if o.len() > 3 {
            return Some(format!("At most 3 characters permitted in {} in {}", crate::error::py_repr(o), r));
        }
        if o != "0" && o.starts_with('0') {
            return Some(format!("Leading zeros are not permitted in {} in {}", crate::error::py_repr(o), r));
        }
        let n: u32 = o.parse().unwrap_or(0);
        if n > 255 {
            return Some(format!("Octet {} (> 255) not permitted in {}", n, r));
        }
    }
    None
}

/// `str(x or "")`
fn s_or(v: Option<&Value>) -> String {
    match v {
        Some(v) if py::truthy(v) => py::pystr(v),
        _ => String::new(),
    }
}

/// `body.get(k)` with JSON null as None.
fn opt<'a>(body: &'a Value, k: &str) -> Option<&'a Value> {
    body.get(k).filter(|v| !v.is_null())
}

/// `body.get(k, default)` as text (a null is Python's None: "").
fn get_str(body: &Value, k: &str, default: &str) -> String {
    match body.get(k) {
        None => default.to_string(),
        Some(Value::Null) => String::new(),
        Some(v) => py::pystr(v),
    }
}

// --- the server ---------------------------------------------------------

struct Inner {
    address: Option<String>,
    httpds: Vec<(String, http::Server)>,
}

/// The web server: on every network card, or on this PC (127.0.0.1) and one
/// network only (settings "network_address"). Other PCs are turned away
/// unless allowed, so allowing them needs no restart; changing the network
/// rebinds.
pub struct Server {
    me: Weak<Server>,
    engine: Weak<Engine>,
    pub port: u16,
    inner: Mutex<Inner>,
}

impl Server {
    pub fn new(engine: &Arc<Engine>, port: u16, address: &str) -> std::io::Result<Arc<Server>> {
        let s = Arc::new_cyclic(|me| Server {
            me: me.clone(),
            engine: Arc::downgrade(engine),
            port,
            inner: Mutex::new(Inner { address: None, httpds: Vec::new() }),
        });
        s.bind(address, true)?;
        Ok(s)
    }

    fn handler(&self) -> http::Handler {
        let engine = self.engine.clone();
        Arc::new(move |req: Req| match engine.upgrade() {
            Some(e) => handle(&e, req),
            None => js(&json!({"error": "The engine has stopped"}), 503),
        })
    }

    fn serve(&self, inner: &mut Inner, host: &str) -> std::io::Result<()> {
        let srv = http::serve(host, self.port, self.handler())?;
        inner.httpds.push((host.to_string(), srv));
        Ok(())
    }

    fn close(inner: &mut Inner) {
        for (_, s) in inner.httpds.drain(..) {
            s.stop();
        }
    }

    fn bind(&self, address: &str, first: bool) -> std::io::Result<()> {
        let mut inner = self.inner.lock();
        Self::close(&mut inner);
        if !first {
            // (the old listeners let go of the port)
            std::thread::sleep(Duration::from_millis(50));
        }
        inner.address = Some(address.to_string());
        if address.is_empty() {
            return self.serve(&mut inner, "0.0.0.0");
        }
        self.serve(&mut inner, "127.0.0.1")?;
        match self.serve(&mut inner, address) {
            Ok(()) => {
                if !first {
                    log().info(format!("Other PCs now reach this engine on {} only", address));
                }
            }
            Err(_) => {
                log().log(format!("This PC isn't on {} right now: only this PC can use the engine until it is", address), "warn");
                let me = self.me.clone();
                let a = address.to_string();
                let _ = std::thread::Builder::new().name("gfx-rebind".into()).spawn(move || retry(me, a));
            }
        }
        Ok(())
    }

    pub fn address(&self) -> Option<String> {
        self.inner.lock().address.clone()
    }

    /// Listens on another network (a moment later: the request that asked
    /// for it gets its answer first).
    pub fn rebind(&self, address: &str) {
        if self.inner.lock().address.as_deref() == Some(address) {
            return;
        }
        let me = self.me.clone();
        let a = address.to_string();
        let _ = std::thread::Builder::new().name("gfx-rebind".into()).spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            if let Some(s) = me.upgrade() {
                if let Err(e) = s.bind(&a, false) {
                    log().log(format!("Couldn't listen on {}: {}", if a.is_empty() { "every network" } else { &a }, e), "error");
                }
            }
        });
    }

    pub fn stop(&self) {
        let mut inner = self.inner.lock();
        inner.address = None;
        Self::close(&mut inner);
    }
}

/// `_retry`: binds the chosen network once this PC is on it.
fn retry(me: Weak<Server>, address: String) {
    loop {
        std::thread::sleep(Duration::from_secs(10));
        let Some(s) = me.upgrade() else { return };
        let mut inner = s.inner.lock();
        if inner.address.as_deref() != Some(address.as_str()) || inner.httpds.iter().any(|(h, _)| *h == address) {
            return;
        }
        if s.serve(&mut inner, &address).is_ok() {
            log().info(format!("On {} now: other PCs can reach this engine there", address));
            return;
        }
    }
}

/// `start(engine)`: starts the web server (an error if the port is taken).
pub fn start(engine: &Arc<Engine>) -> std::io::Result<Arc<Server>> {
    let s = engine.settings.get();
    let port = py::pyint(g(&s, "http_port")).unwrap_or(config::PORT as i64) as u16;
    let server = Server::new(engine, port, &py::or_str(g(&s, "network_address")))?;
    *engine.server.lock() = Some(server.clone());
    clean_up_old_update(&engine.data_dir);
    engine.updater.check_in_background();
    {
        let sources = engine.cur().sources.clone();
        let _ = std::thread::Builder::new().name("gfx-sources".into()).spawn(move || sources.refresh(None));
    }
    log().info(format!("GFX Engine {} running - control panel http://localhost:{}/control", engine.updater.current, port));
    log().info(format!("Program output (browser source, 1920x1080): http://localhost:{}/output", port));
    Ok(server)
}

/// `clean_up_old_update`: the previous update's download, 30 s after starting.
fn clean_up_old_update(data_dir: &Path) {
    let dir = data_dir.join("_update");
    if dir.is_dir() {
        let _ = std::thread::Builder::new().name("gfx-cleanup".into()).spawn(move || {
            std::thread::sleep(Duration::from_secs(30));
            let _ = std::fs::remove_dir_all(&dir);
        });
    }
}

// --- the handler --------------------------------------------------------

/// One request (`Handler.do_*`).
pub fn handle(e: &Arc<Engine>, req: Req) -> Resp {
    match req.method.as_str() {
        "OPTIONS" => Resp::new(204)
            .header("Access-Control-Allow-Origin", "*")
            .header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
            .header("Access-Control-Allow-Headers", "Content-Type, X-Filename, X-SCC-Key")
            .header("Content-Length", "0"),
        "GET" | "HEAD" => get(e, &req),
        "POST" => post(e, &req),
        _ => js(&json!({"error": "Unsupported method"}), 501),
    }
}

fn allowed(e: &Engine, req: &Req) -> bool {
    is_local(&req.client) || py::truthy(g(&e.settings.get(), "allow_network"))
}

fn key_problem(e: &Engine, req: &Req) -> Option<&'static str> {
    let s = e.settings.get();
    let given = match req.header("x-scc-key") {
        Some(h) if !h.is_empty() => h.to_string(),
        _ => req.q("key").unwrap_or_default(),
    };
    key_check(&req.client, req.header("origin"), req.header("host"), &given, &py::or_str(g(&s, "network_key")), py::truthy(g(&s, "require_key")))
}

fn http_port(e: &Engine) -> i64 {
    py::pyint(g(&e.settings.get(), "http_port")).unwrap_or(config::PORT as i64)
}

/// `_shell`: /sccbe/... passed on to SCC Broadcast Engine's own pages.
fn shell(e: &Engine, req: &Req, path: &str, body: Option<Vec<u8>>) -> Resp {
    let base = shell_url();
    if base.is_empty() {
        return js(&json!({"error": "Only in SCC Broadcast Engine"}), 404);
    }
    let mut host = req.header("host").unwrap_or("").trim().to_string();
    if !host_re().is_match(&host) {
        host = format!("127.0.0.1:{}", http_port(e));
    }
    let rest = match &path[SHELL_PREFIX.len()..] {
        "" => "/",
        r => r,
    };
    let url = format!("{}{}{}", base, rest, if req.query.is_empty() { String::new() } else { format!("?{}", req.query) });
    let agent = crate::net::lan_agent();
    let remote = format!("http://{}", host);
    let timeout = Some(Duration::from_secs(20));
    let got = match &body {
        Some(b) => agent
            .post(&url)
            .config()
            .timeout_global(timeout)
            .build()
            .header("X-SCCBE-Remote", &remote)
            .header("Content-Type", "application/json")
            .send(&b[..]),
        None => agent.get(&url).config().timeout_global(timeout).build().header("X-SCCBE-Remote", &remote).call(),
    };
    let resp = match got {
        Ok(r) => r,
        Err(err) => {
            let why = match crate::net::from_ureq(err) {
                scc_shared::enginelink::NetErr::Io(m) => m,
                other => other.reason(),
            };
            return js(&json!({"error": format!("SCC Broadcast Engine's pages aren't answering ({})", why)}), 502);
        }
    };
    let status = resp.status().as_u16();
    let hv = |k: &str| resp.headers().get(k).and_then(|v| v.to_str().ok()).map(String::from);
    let ctype = hv("content-type").filter(|c| !c.is_empty()).unwrap_or_else(|| "application/octet-stream".into());
    let disposition = hv("content-disposition");
    let blob = resp.into_body().with_config().limit(1 << 30).read_to_vec().unwrap_or_default();
    let mut r = Resp::send(blob, &ctype, status);
    if let Some(d) = disposition.filter(|d| !d.is_empty()) {
        r = r.header("Content-Disposition", d);
    }
    r
}

fn get(e: &Arc<Engine>, req: &Req) -> Resp {
    if !allowed(e, req) {
        return js(&json!({"error": NOT_ALLOWED}), 403);
    }
    let mut path = req.path.clone();
    if path == SHELL_PREFIX {
        return Resp::new(302).header("Location", format!("{}/", SHELL_PREFIX)).header("Content-Length", "0");
    }
    if path.starts_with(&format!("{}/", SHELL_PREFIX)) {
        return shell(e, req, &path, None);
    }
    let qs = req.qs();
    if path == "/control" && !shell_url().is_empty() && !qs.contains_key("classic") {
        let Ok(page) = std::fs::read_to_string(config::web_dir().join("control.html")) else { return not_found() };
        let go = format!(
            "<script>if(window.top===window){{var k=new URLSearchParams(location.search).get('key');location.replace('{}/'+(k?'?key='+encodeURIComponent(k):'')+(location.hash||'#engine/control'))}}</script>",
            SHELL_PREFIX
        );
        return Resp::send(page.replacen("<head>", &format!("<head>{}", go), 1), "text/html; charset=utf-8", 200);
    }
    if let Some(r) = scc_shared::appearance::handle(req, &e.data_dir) {
        return r;
    }
    if let Some(target) = page(&path) {
        if target.starts_with('/') {
            return Resp::new(302).header("Location", target).header("Content-Length", "0");
        }
        path = format!("/{}", target);
    }
    let q1 = |k: &str| qs.get(k).and_then(|v| v.first()).cloned();
    match path.as_str() {
        "/api/hello" => {
            return jr(&json!({"app": discover::APP, "name": e.name(), "version": e.updater.current,
                              "port": e.settings.get()["http_port"], "id": e.id,
                              "protocol": scc_shared::enginelink::PROTOCOL}))
        }
        "/api/state" => return Resp::send(e.state_json(None, None), "application/json", 200),
        "/api/stream" => return stream(e.clone()),
        "/api/perf" => {
            if !is_local(&req.client) {
                return js(&json!({"error": "Only on this PC"}), 403);
            }
            return jr(&scc_shared::perf::report(Some("engine"), true));
        }
        "/api/perf/watch" => return jr(&json!({"watch": scc_shared::perf::watched()})),
        "/api/companion" => return jr(&companion::state(e)),
        "/api/assets" => {
            return jr(&json!({"assets": e.cur().assets.list(), "rev": e.assets_rev.load(Ordering::SeqCst)}))
        }
        "/api/transitions" => {
            let p = e.ws().snapshot();
            let t = match p.get("transitions") {
                Some(v) if py::truthy(v) => v.clone(),
                _ => json!([]),
            };
            return jr(&json!({"transitions": t, "id": e.id}));
        }
        "/api/log" => {
            let after = q1("after").and_then(|a| a.trim().parse::<u64>().ok()).unwrap_or(0);
            return jr(&json!({"lines": log().since(after)}));
        }
        "/api/engines" => return jr(&json!({"engines": engines(e)})),
        "/api/scan" => {
            let s = e.settings.get();
            let port = py::pyint(g(&s, "http_port")).unwrap_or(config::PORT as i64) as u16;
            let found = discover::scan(port, &py::or_str(g(&s, "network_address")));
            if let Some(b) = e.beacon.lock().clone() {
                for f in &found {
                    let ip = py::or_str(g(f, "ip"));
                    let name = f.get("name").cloned().unwrap_or_else(|| json!(ip));
                    let version = f.get("version").cloned().unwrap_or_else(|| json!(""));
                    b.add(&ip, g(f, "port"), &name, &version);
                }
            }
            return jr(&json!({"engines": engines(e)}));
        }
        "/api/workspaces" => return jr(&e.workspaces_info()),
        "/api/tournaments" => return jr(&e.tournaments_info()),
        "/api/roster/links" => return jr(&e.roster_links(&Value::Null, &Value::Null)),
        "/api/global" => return global(e, req, &q1("engine").unwrap_or_default()),
        "/api/pack" => return jr(&json!({"graphics": e.pack()})),
        "/api/coloured-loop" => {
            return jr(&e.coloured_loop(
                &q1("src").unwrap_or_default(),
                &q1("color").unwrap_or_default(),
                &q1("brightness").unwrap_or_else(|| "1.6".into()),
            ))
        }
        "/api/stinger-cut" => {
            return match e.stinger_cut(&q1("src").unwrap_or_default()) {
                Ok(c) => jr(&json!({"cut": c})),
                Err(err) => error_resp(&err, &e.id),
            }
        }
        "/api/hud-look" => {
            let game = q1("game").unwrap_or_default();
            if q1("file").as_deref() == Some("1") {
                return match e.hud_look_file(&game) {
                    Ok(b) => Resp::send(b, "application/zip", 200),
                    Err(Error::Key(m)) => js(&json!({"error": m}), 404),
                    Err(err) => error_resp(&err, &e.id),
                };
            }
            return jr(&json!({"look": e.hud_look(&game), "id": e.id}));
        }
        "/api/matches" => {
            let all = e.matches.all();
            let list: Vec<Value> = all.iter().rev().map(matchstats::summary).collect();
            return jr(&json!({"matches": list, "folder": e.matches.folder.to_string_lossy()}));
        }
        "/api/matches/show" => return jr(&e.show_games()),
        "/api/matches/export" => {
            let raw = qs.get("ids").or_else(|| qs.get("id")).cloned().unwrap_or_default().join(",");
            let ids: Vec<&str> = raw.split(',').filter(|i| !i.is_empty()).collect();
            let all = e.matches.all();
            let recs: Vec<Value> =
                all.iter().filter(|r| ids.is_empty() || ids.contains(&py::or_str(g(r, "id")).as_str())).cloned().collect();
            if recs.is_empty() {
                return js(&json!({"error": "No saved match stats yet"}), 404);
            }
            let name = matchstats::export_name(&recs);
            let plain = match ascii_plain(&name) {
                p if p.is_empty() => "match stats".to_string(),
                p => p,
            };
            return match matchstats::export_zip(&recs) {
                Ok(b) => Resp::send(b, "application/zip", 200).header("Content-Disposition", attachment(&plain, Some(&name), ".zip")),
                Err(err) => error_resp(&err.into(), &e.id),
            };
        }
        "/api/hud-looks" => return jr(&json!({"huds": e.hud_looks()})),
        "/api/export" => {
            let ids: Vec<String> = q1("comps").unwrap_or_default().split(',').filter(|i| !i.is_empty()).map(String::from).collect();
            let bus = q1("bus").unwrap_or_else(|| "preview".into());
            let cur = e.cur();
            let values = cur.live.with(|l| l.get(&bus).and_then(|b| b.get("values")).cloned().unwrap_or_else(|| json!({})));
            let tables = e.data_snapshot().get("tables").cloned().unwrap_or_else(|| json!({}));
            let blob = match export::build(&cur.ws, &cur.assets, &ids, &values, &tables) {
                Ok(b) => b,
                Err(err) => return error_resp(&err, &e.id),
            };
            let raw = q1("name").unwrap_or_else(|| cur.ws.name());
            static RE: OnceLock<Regex> = OnceLock::new();
            let re = RE.get_or_init(|| Regex::new(r"[^\w\- ]+").unwrap());
            let name = match re.replace_all(&raw, "").trim() {
                "" => "graphics".to_string(),
                n => n.to_string(),
            };
            return Resp::send(blob, "application/zip", 200).header("Content-Disposition", attachment(&name, Some(&name), ".zip"));
        }
        "/api/workspaces/export" => {
            let wid = q1("id").unwrap_or_else(|| e.workspace_id());
            let (full, name) = match e.export_workspace(&wid) {
                Ok(x) => x,
                Err(Error::Key(m)) => return js(&json!({"error": m}), 404),
                Err(err) => return error_resp(&err, &e.id),
            };
            return send_and_remove(full, &format!("attachment; filename=\"{}{}\"", header_safe(&wsshare::safe_name(&name, "workspace")), wsshare::EXT), req);
        }
        "/api/share" => {
            let ids: Vec<String> = q1("comps").unwrap_or_default().split(',').filter(|i| !i.is_empty()).map(String::from).collect();
            let cur = e.cur();
            let blob = match share::build(&cur.ws, &cur.assets, &ids) {
                Ok(b) => b,
                Err(Error::Key(m)) => return js(&json!({"error": m}), 404),
                Err(err) => return error_resp(&err, &e.id),
            };
            let p = cur.ws.snapshot();
            let mut comps: HashMap<String, String> = HashMap::new();
            for c in py::list(g(&p, "compositions")) {
                comps.insert(py::pystr(g(c, "id")), py::pystr(g(c, "name")));
            }
            let name = if ids.len() == 1 { comps.get(&ids[0]).cloned().unwrap_or_default() } else { py::pystr(g(&p, "name")) };
            let raw = q1("name").unwrap_or(name);
            static RE: OnceLock<Regex> = OnceLock::new();
            let re = RE.get_or_init(|| Regex::new(r"[^\w\- ()&]+").unwrap());
            let name = match re.replace_all(&raw, "").trim() {
                "" => "graphics".to_string(),
                n => n.to_string(),
            };
            let plain = match ascii_plain(&name) {
                p if p.is_empty() => "graphics".to_string(),
                p => p,
            };
            return Resp::send(blob, "application/zip", 200).header("Content-Disposition", attachment(&plain, Some(&name), share::EXT));
        }
        "/api/backup" => {
            let ws = e.ws();
            if let Err(err) = ws.save() {
                return error_resp(&err.into(), &e.id);
            }
            return match zip_folder(&ws.folder) {
                Ok(blob) => Resp::send(blob, "application/zip", 200).header(
                    "Content-Disposition",
                    format!("attachment; filename=\"GFX workspace {}.zip\"", scc_core::util::strftime("%Y-%m-%d")),
                ),
                Err(err) => error_resp(&err.into(), &e.id),
            };
        }
        _ => {}
    }
    if let Some(rest) = path.strip_prefix("/api/workspace-picture/") {
        let wid = unquote(rest.rsplit('/').next().unwrap_or(rest));
        return match e.workspaces.picture(&wid) {
            Some(full) => file(&full, req, false),
            None => not_found(),
        };
    }
    if let Some(rest) = path.strip_prefix("/api/source/") {
        let sid = rest.rsplit('/').next().unwrap_or(rest);
        return jr(&e.cur().sources.table(sid));
    }
    if path.starts_with("/loops-coloured/") {
        let name = path.rsplit('/').next().unwrap_or("");
        return match e.loops.file(name) {
            Some(full) => file(&full, req, true),
            None => not_found(),
        };
    }
    if path.starts_with("/sysfonts/") {
        return match e.system_fonts.file(&unquote(&path[1..])) {
            Some(full) => file(&full, req, true),
            None => not_found(),
        };
    }
    if path.starts_with("/assets/") || path.starts_with("/library/") {
        return match e.cur().assets.path_of(&unquote(&path[1..])) {
            Some(full) if full.is_file() => file(&full, req, false),
            _ => not_found(),
        };
    }
    match config::safe_join(&config::web_dir(), &unquote(&path)) {
        Some(full) => file(&full, req, path.contains("/vendor/") || path.contains("/fonts/")),
        None => not_found(),
    }
}

fn engines(e: &Engine) -> Vec<Value> {
    e.beacon.lock().as_ref().map(|b| b.engines()).unwrap_or_default()
}

/// A file sent then deleted (an exported workspace).
fn send_and_remove(full: PathBuf, disposition: &str, req: &Req) -> Resp {
    let size = std::fs::metadata(&full).map(|m| m.len()).unwrap_or(0);
    let head = req.method == "HEAD";
    let mut r = Resp::stream(200, "application/octet-stream", move |tx| {
        use std::io::Read;
        if !head {
            if let Ok(mut f) = std::fs::File::open(&full) {
                let mut buf = vec![0u8; 1 << 20];
                loop {
                    match f.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if !tx.send(buf[..n].to_vec()) {
                                break;
                            }
                        }
                    }
                }
            }
        }
        let _ = std::fs::remove_file(&full);
    });
    r = r.header("Content-Length", size.to_string()).header("Content-Disposition", disposition);
    r
}

/// `shutil.make_archive(..., "zip", folder)`: the folder's files and
/// folders (os.walk order), deflated.
pub fn zip_folder(folder: &Path) -> std::io::Result<Vec<u8>> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    fn walk(z: &mut zip::ZipWriter<std::io::Cursor<Vec<u8>>>, dir: &Path, rel: &str) -> std::io::Result<()> {
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        for ent in std::fs::read_dir(dir)?.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            if ent.path().is_dir() {
                dirs.push(name);
            } else {
                files.push(name);
            }
        }
        dirs.sort();
        files.sort();
        for d in &dirs {
            let arc = format!("{}{}/", rel, d);
            let t = std::fs::metadata(dir.join(d)).and_then(|m| m.modified()).unwrap_or(std::time::SystemTime::now());
            z.add_directory(arc, crate::ziputil::opts(zip::CompressionMethod::Stored, t)).map_err(std::io::Error::other)?;
        }
        for f in &files {
            let p = dir.join(f);
            if p.is_file() {
                crate::ziputil::write_file(z, &p, &format!("{}{}", rel, f), zip::CompressionMethod::Deflated)?;
            }
        }
        for d in &dirs {
            walk(z, &dir.join(d), &format!("{}{}/", rel, d))?;
        }
        Ok(())
    }
    walk(&mut z, folder, "")?;
    Ok(z.finish().map_err(std::io::Error::other)?.into_inner())
}

/// GET /api/global: Global for game HUDs, logos as addresses on this engine.
fn global(e: &Engine, req: &Req, wanted: &str) -> Resp {
    if let Err(err) = e.check_paired(&json!(wanted)) {
        return error_resp(&err, &e.id);
    }
    let mut gl = e.hud_global();
    let host = req.header("host").filter(|h| !h.is_empty()).map(String::from).unwrap_or_else(|| format!("localhost:{}", http_port(e)));
    let url_of = |logo: &str| -> String {
        if !logo.is_empty() && !web_re().is_match(logo) {
            format!("http://{}/{}", host, quote(logo))
        } else {
            logo.to_string()
        }
    };
    for side in ["left", "right"] {
        if let Some(t) = gl.get_mut(side).and_then(|v| v.as_object_mut()) {
            let logo = py::pystr(t.get("logo").unwrap_or(&Value::Null));
            t.insert("logo_url".into(), json!(url_of(&logo)));
            if let Some(players) = t.get_mut("players").and_then(|p| p.as_array_mut()) {
                for p in players {
                    if let Some(po) = p.as_object_mut() {
                        let photo = py::pystr(po.get("photo").unwrap_or(&Value::Null));
                        po.insert("photo_url".into(), json!(url_of(&photo)));
                    }
                }
            }
        }
    }
    let (square, wide) = crate::globalcfg::tournament_logos(&gl);
    if let Some(o) = gl.as_object_mut() {
        o.insert("tournament_logo_url".into(), json!(url_of(&square)));
        o.insert("tournament_logo_wide_url".into(), json!(url_of(&wide)));
    }
    let footer_white = gl.get("footer_white").map_or(true, |v| *v != json!(false));
    if let Some(sponsors) = gl.get_mut("sponsors").and_then(|v| v.as_array_mut()) {
        for sp in sponsors {
            if let Some(o) = sp.as_object_mut() {
                let white = o.get("white").map_or(true, |v| *v != json!(false)) && footer_white;
                o.insert("white".into(), json!(white));
                let logo = py::pystr(o.get("logo").unwrap_or(&Value::Null));
                let url = if web_re().is_match(&logo) { logo.clone() } else { format!("http://{}/{}", host, quote(&logo)) };
                o.insert("logo_url".into(), json!(url));
            }
        }
    }
    let ws_name = e.ws().snapshot().get("name").cloned().unwrap_or(Value::Null);
    jr(&json!({"global": gl, "workspace": ws_name, "engine": e.name(), "id": e.id}))
}

/// `_stream`: server-sent events, only the parts that changed, at most 30 a
/// second, a ping every 10 s.
fn stream(e: Arc<Engine>) -> Resp {
    Resp::sse(move |tx| {
        let mut last: Option<u64> = None;
        let mut sent: Option<Instant> = None;
        let mut had: HashMap<&'static str, Part> = HashMap::new();
        let frame = Duration::from_secs_f64(1.0 / 30.0);
        loop {
            if last.is_some() {
                e.wait(Duration::from_secs(1), last);
            }
            if tx.closed() {
                return;
            }
            let now = Instant::now();
            let since = sent.map(|s| now - s);
            if Some(e.version()) == last {
                if since.map_or(true, |d| d > Duration::from_secs(10)) {
                    if !tx.send(": ping\n\n") {
                        return;
                    }
                    sent = Some(now);
                }
                continue;
            }
            if let Some(d) = since {
                if d < frame {
                    std::thread::sleep(frame - d);
                }
            }
            last = Some(e.version());
            sent = Some(Instant::now());
            let parts = e.state_parts();
            let keys: Vec<&'static str> = parts
                .iter()
                .filter(|(k, v)| had.get(k).map_or(true, |h| !(Arc::ptr_eq(h, v) || **h == **v)))
                .map(|(k, _)| *k)
                .collect();
            had = parts.iter().map(|(k, v)| (*k, v.clone())).collect();
            let mut msg = String::from("data: ");
            msg.push_str(&e.state_json(Some(&parts), Some(&keys)));
            msg.push_str("\n\n");
            if !tx.send(msg) {
                return;
            }
        }
    })
}

/// The body as JSON (`json.loads(body or b"{}")`).
fn body_json(req: &Req) -> R<Value> {
    if req.body.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    let text = std::str::from_utf8(&req.body).map_err(|err| Error::Value(err.to_string()))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    pyjson::loads(text).map_err(|_| Error::Value(pyjson::loads_error(text).unwrap_or_else(|| "Expecting value: line 1 column 1 (char 0)".into())))
}

fn too_big(limit_mb: u64, len: usize) -> R<()> {
    if len as u64 > limit_mb << 20 {
        return Err(Error::Value(format!("That file is too big ({} MB at most)", limit_mb)));
    }
    Ok(())
}

fn post(e: &Arc<Engine>, req: &Req) -> Resp {
    if !allowed(e, req) {
        return js(&json!({"error": NOT_ALLOWED}), 403);
    }
    if req.path == "/api/perf/frame" {
        if req.body.len() > 4096 {
            return js(&json!({"error": "Too big"}), 400);
        }
        let r = body_json(req).map_err(|err| err.message()).and_then(|b| scc_shared::perf::frame_report("engine", &b, &req.client));
        return match r {
            Ok(v) => jr(&v),
            Err(m) => js(&json!({"error": m}), 400),
        };
    }
    if let Some(problem) = key_problem(e, req) {
        return js(&json!({"error": problem, "code": "key_needed"}), 401).header("Connection", "close");
    }
    let path = req.path.clone();
    if path.starts_with(&format!("{}/", SHELL_PREFIX)) {
        if req.body.len() > 4 << 20 {
            return js(&json!({"error": "Too big"}), 413);
        }
        let b = if req.body.is_empty() { b"{}".to_vec() } else { req.body.to_vec() };
        return shell(e, req, &path, Some(b));
    }
    if let Some(r) = scc_shared::appearance::handle(req, &e.data_dir) {
        return r;
    }
    match post_inner(e, req, &path) {
        Ok(r) => r,
        Err(err) => error_resp(&err, &e.id),
    }
}

fn filename(req: &Req) -> String {
    match req.header("x-filename") {
        Some(h) if !h.is_empty() => unquote(h),
        _ => unquote(&req.q("name").unwrap_or_default()),
    }
}

fn post_inner(e: &Arc<Engine>, req: &Req, path: &str) -> R<Resp> {
    let q1 = |k: &str| req.q(k).unwrap_or_default();
    let local = is_local(&req.client);
    let blob: &[u8] = &req.body;
    let length = blob.len();
    match path {
        "/api/upload" => {
            let name = filename(req);
            let fps = py_float_of(&req.q("fps").unwrap_or_else(|| "0".into()))?;
            let fps = if fps == 0.0 { None } else { Some(fps) };
            let comp = req.q("comp");
            return Ok(jr(&e.upload(&name, blob, length, fps, q1("graphic") == "1", comp.as_deref())?));
        }
        "/api/workspaces/import" => return Ok(jr(&e.import_workspace(&filename(req), blob, length)?)),
        "/api/teams/import" | "/api/teams/logo" | "/api/teams/photo" => {
            too_big(30, length)?;
            if path == "/api/teams/import" {
                let text = String::from_utf8_lossy(blob);
                let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
                let n = e.import_teams(text)?;
                return Ok(jr(&json!({"added": n, "teams": e.teams.list()})));
            }
            let name = filename(req);
            if path == "/api/teams/photo" {
                return Ok(jr(&json!({"photo": e.save_team_photo(&q1("player"), &name, blob)?})));
            }
            let logo = e.save_team_logo(&q1("team"), &name, blob, &q1("game"))?;
            return Ok(jr(&json!({"logo": logo, "teams": e.teams.list()})));
        }
        "/api/results/import" => {
            too_big(30, length)?;
            return Ok(jr(&e.import_results(&filename(req), blob, q1("mode") == "replace")?));
        }
        "/api/tournaments/logo" => {
            too_big(30, length)?;
            return Ok(jr(&e.tournament_logo(&q1("id"), &filename(req), blob, q1("kind") == "wide")?));
        }
        "/api/workspaces/picture" | "/api/global/logo" => {
            let name = filename(req);
            let video = path == "/api/global/logo" && q1("side") == "bgloop";
            too_big(if video { 400 } else { 30 }, length)?;
            if path == "/api/global/logo" {
                return Ok(jr(&json!({"global": e.save_global_logo(&q1("side"), &name, blob)?})));
            }
            return Ok(jr(&json!({"picture": e.set_workspace_picture(&q1("id"), &name, blob)?})));
        }
        _ => {}
    }
    let body = body_json(req)?;
    let mut result = json!({"ok": true});
    let cur = e.cur();
    let ws = &cur.ws;
    let live = &cur.live;
    match path {
        // --- graphics ---
        "/api/aep/render" => {
            let comp = s_or(body.get("comp"));
            result = cur.assets.render_aep(&get_str(&body, "file", ""), if comp.is_empty() { None } else { Some(&comp) }, py::truthy(g(&body, "graphic")))?;
        }
        "/api/comp/new" => {
            let comp = match body.get("comp") {
                Some(c) if py::truthy(c) => c.clone(),
                _ => {
                    let n = s_or(body.get("name"));
                    project::blank_comp(if n.is_empty() { "New graphic" } else { &n })
                }
            };
            let after = opt(&body, "after").map(py::pystr);
            result = json!({"comp": ws.add_comp(Some(comp), after.as_deref())});
        }
        "/api/comp/save" => result = json!({"comp": ws.put_comp(need(&body, "comp")?.clone())?}),
        "/api/comp/tlogo" => {
            result = json!({"comp": ws.set_tournament_logo(&need_str(&body, "id")?, g(&body, "kind") == "wide")?})
        }
        "/api/comp/duplicate" => result = json!({"comp": ws.duplicate_comp(&need_str(&body, "id")?)?}),
        "/api/comp/casters" => {
            let given = match body.get("counts") {
                Some(c) if py::truthy(c) => c.clone(),
                _ => json!([2, 3]),
            };
            let mut counts = Vec::new();
            for n in iter_values(&given)? {
                let k = py_int(&n)?;
                if (2..=6).contains(&k) {
                    counts.push(k as usize);
                }
            }
            if counts.is_empty() {
                counts = vec![2, 3];
            }
            result = json!({"comps": ws.caster_versions(&need_str(&body, "id")?, &counts, project::CASTER_GAP)?});
        }
        "/api/comp/copyanims" => {
            if py::truthy(g(&body, "comp")) {
                let mut comp = body["comp"].clone();
                let source = ws.comp(&need_str(&body, "from")?).ok_or_else(|| Error::Key("No such graphic".into()))?;
                if !comp.is_object() {
                    return Err(Error::Value(format!("'{}' object has no attribute 'get'", py_type(&comp))));
                }
                if project::copy_animations(&mut comp, &source) == 0 {
                    return Err(Error::Value(format!("{} has no animated layers to copy", py::pystr(g(&source, "name")))));
                }
                comp["animFrom"] = source.get("name").cloned().unwrap_or(Value::Null);
                result = json!({"comp": comp});
            } else {
                result = json!({"comp": ws.copy_animations(&need_str(&body, "id")?, &need_str(&body, "from")?)?});
            }
        }
        "/api/comp/delete" => e.delete_comp(&need_str(&body, "id")?),
        "/api/comp/order" => {
            let ids = iter_values(need(&body, "ids")?)?;
            ws.order_comps(&ids);
        }
        "/api/share/send" => {
            let ids: Vec<String> = match body.get("comps") {
                Some(Value::Array(a)) => a.iter().filter(|i| py::truthy(i)).map(py::pystr).collect(),
                Some(v) if py::truthy(v) => iter_values(v)?.iter().filter(|i| py::truthy(i)).map(py::pystr).collect(),
                _ => Vec::new(),
            };
            let blob = share::build(ws, &cur.assets, &ids)?;
            let p = ws.snapshot();
            let name = if ids.len() == 1 {
                py::list(g(&p, "compositions"))
                    .iter()
                    .find(|c| py::pystr(g(c, "id")) == ids[0])
                    .map(|c| py::pystr(g(c, "name")))
                    .unwrap_or_else(|| "graphic".into())
            } else {
                py::pystr(g(&p, "name"))
            };
            let url = s_or(body.get("url"));
            let got = share::send(&blob, &url, &name, &s_or(body.get("key")))?;
            let comps = py::list(g(&got, "comps"));
            log().info(format!("Sent {} graphic(s) to {}", comps.len(), py::str_or_blank_any(body.get("url").unwrap_or(&Value::Null))));
            result = json!({"comps": comps.iter().map(|c| c.get("name").cloned().unwrap_or(Value::Null)).collect::<Vec<_>>()});
        }
        "/api/hud-look" => {
            let look = e.add_to_hud(&s_or(body.get("comp")), &s_or(body.get("game")))?;
            result = json!({"look": look, "huds": e.hud_looks()});
        }
        "/api/layer/paste" => result = e.paste_layers(&s_or(body.get("workspace")), g(&body, "layers"))?,
        "/api/layer/blank" => result = json!({"layer": project::blank_layer(&get_str(&body, "type", "text"), &[])}),
        "/api/project" => {
            if let Some(n) = body.get("name") {
                ws.rename(n);
            }
            if let Some(d) = body.get("stinger_anim_delay") {
                ws.set_stinger_delay(d)?;
            }
        }
        // --- workspaces ---
        "/api/workspaces/create" => {
            let open_it = body.get("open").map_or(true, py::truthy);
            let template = get_str(&body, "template", "scc");
            result = json!({"id": e.create_workspace(&get_str(&body, "name", ""), &template, open_it)?});
        }
        "/api/workspaces/open" => e.open(&need_str(&body, "id")?)?,
        "/api/workspaces/rename" => {
            let name = body.get("name").cloned().unwrap_or_else(|| json!(""));
            e.rename_workspace(&need_str(&body, "id")?, &name)?;
        }
        "/api/workspaces/send" => result = e.send_workspace(&s_or(body.get("id")), &s_or(body.get("url")), &s_or(body.get("key")))?,
        "/api/workspaces/delete" => e.delete_workspace(&need_str(&body, "id")?)?,
        "/api/workspaces/restore" => result = json!({"id": e.restore_workspace(&s_or(body.get("key")))?}),
        "/api/pack/import" => result = json!({"added": e.import_pack(g(&body, "ids"))}),
        // --- the saved tournaments ---
        "/api/tournaments/open" => result = e.open_tournament(g(&body, "id"), None)?,
        "/api/tournaments/new" => result = e.new_tournament(&get_str(&body, "name", ""), py::truthy(g(&body, "copy")))?,
        "/api/tournaments/rename" => result = e.rename_tournament(g(&body, "id"), &get_str(&body, "name", ""))?,
        "/api/tournaments/delete" => result = e.delete_tournament(g(&body, "id"))?,
        // --- global configuration, game HUDs ---
        "/api/global" => {
            let changes = match body.get("global") {
                Some(v) if py::truthy(v) => v.clone(),
                _ => json!({}),
            };
            result = json!({"global": e.set_global(&changes)?});
        }
        "/api/runofshow" => e.set_run_of_show(g(&body, "rows"))?,
        "/api/timer" => result = json!({"global": e.timer(&s_or(body.get("action")), opt(&body, "secs"), opt(&body, "down"))?}),
        "/api/teams" => {
            // (never without a list: that would erase every team)
            let teams = match body.get("teams") {
                Some(Value::Array(a)) => a.clone(),
                Some(v) if py::truthy(v) => iter_values(v)?,
                _ => return Err(Error::Value("teams must be a list".into())),
            };
            result = json!({"teams": e.save_teams(&teams)?});
        }
        "/api/roster/links" => {
            e.check_paired(g(&body, "engine"))?;
            result = e.roster_links(g(&body, "game"), g(&body, "fields"));
        }
        "/api/roster/link" => {
            e.check_paired(g(&body, "engine"))?;
            let player = body.get("player").cloned().unwrap_or_else(|| json!(-1));
            let ign = body.get("ign").cloned().unwrap_or_else(|| json!(""));
            e.link_player(g(&body, "side"), &player, &ign)?;
            result = e.roster_links(g(&body, "game"), g(&body, "fields"));
        }
        "/api/stats/clear" => e.clear_stats(),
        "/api/matches/save" => result = json!({"saved": e.save_match()?}),
        "/api/matches/delete" => e.delete_match(&s_or(body.get("id")))?,
        "/api/matches/edit" => result = json!({"match": e.edit_match(&s_or(body.get("id")), &body)?}),
        "/api/matches/end-stream" => result = json!({"show": e.end_stream(py::truthy(g(&body, "again")))?}),
        "/api/matches/open-folder" => match e.last_show_folder() {
            Some(p) => open_folder(&p),
            None => return Err(crate::error::val("There's no End of stream folder yet")),
        },
        "/api/matches/restore" => {
            result = json!({"restored": e.matches.restore_all()?});
            e.games_restored();
            e.feeds_rev.fetch_add(1, Ordering::SeqCst);
            e.changed();
        }
        "/api/gameflow/clear" => {
            cur.gameflow.clear();
            e.feeds_rev.fetch_add(1, Ordering::SeqCst);
            e.changed();
        }
        "/api/ingest" => {
            e.check_paired(g(&body, "engine"))?;
            e.ingest(&body, &req.client)?;
            result = json!({"ok": true, "global": e.hud_global(), "id": e.id, "name": e.name(),
                            "protocol": scc_shared::enginelink::PROTOCOL});
        }
        // --- on air ---
        "/api/companion" => result = companion::act(e, &body)?,
        "/api/cue" => live.cue(&need_str(&body, "id")?, body.get("on").map_or(true, py::truthy))?,
        "/api/values" => {
            let values = match body.get("values") {
                Some(v) if py::truthy(v) => v.clone(),
                _ => json!({}),
            };
            live.set_values(&need_str(&body, "id")?, &values, &get_str(&body, "bus", "preview"))?;
        }
        "/api/send" => live.send_values(&need_str(&body, "id")?),
        "/api/take" => result = json!({"transition": live.take(opt(&body, "transition"))?}),
        "/api/program" => {
            let t = s_or(body.get("transition"));
            live.program(&need_str(&body, "id")?, py::truthy(g(&body, "on")), if t.is_empty() { "animate" } else { &t })?;
        }
        "/api/clear" => {
            let t = s_or(body.get("transition"));
            live.clear(&get_str(&body, "bus", "program"), if t.is_empty() { "animate" } else { &t });
        }
        "/api/stinger-played" => {
            let total = py_int(body.get("total").filter(|v| py::truthy(v)).unwrap_or(&json!(0)))?;
            let dropped = py_int(body.get("dropped").filter(|v| py::truthy(v)).unwrap_or(&json!(0)))?;
            if total > 0 {
                let pct = py::round0(100.0 * dropped as f64 / total as f64);
                let name: String = s_or(body.get("name")).chars().take(60).collect();
                log().log(
                    format!("Stinger {} on an output ({}): {} of {} frames dropped ({}%)", name, req.client, dropped, total, pct),
                    if pct >= 10 { "warn" } else { "info" },
                );
            }
        }
        // --- transitions, data ---
        "/api/transitions" => ws.set_transitions(need(&body, "transitions")?, body.get("default"))?,
        "/api/sources" => e.set_sources(need(&body, "sources")?)?,
        "/api/source/refresh" => {
            let id = opt(&body, "id").map(py::pystr);
            cur.sources.refresh(id.as_deref());
        }
        // --- files ---
        "/api/asset/delete" => {
            cur.assets.delete(&need_str(&body, "path")?)?;
            ws.touch_assets();
            e.assets_rev.fetch_add(1, Ordering::SeqCst);
            e.changed();
        }
        "/api/open" => {
            if !local {
                return Err(Error::Value("Folders can only be opened on the engine's own PC".into()));
            }
            open_folder(if g(&body, "what") == "assets" { &ws.assets_dir } else { &ws.folder });
        }
        // --- the app ---
        "/api/settings" => {
            if !local {
                return Err(Error::Value("Settings can only be changed on the engine's own PC".into()));
            }
            if py::truthy(g(&body, "network_address")) {
                if let Some(p) = ipv4_problem(&py::pystr(&body["network_address"])) {
                    return Err(Error::Value(p));
                }
            }
            let mut changes = body.clone();
            if let Some(o) = changes.as_object_mut() {
                o.shift_remove("network_key");
            }
            e.settings.update(&changes)?;
            if body.get("network_address").is_some() {
                if let Some(s) = e.server.lock().clone() {
                    s.rebind(&py::or_str(g(&e.settings.get(), "network_address")));
                }
            }
            e.changed();
        }
        "/api/network/key" => {
            let s = e.settings.get();
            let given = req.header("x-scc-key").unwrap_or("");
            let key_ = py::or_str(g(&s, "network_key"));
            if !local && !(!given.is_empty() && crate::engine::constant_eq(given.trim().as_bytes(), key_.as_bytes())) {
                return Err(Error::Value("The pairing code is shown on the engine's own PC".into()));
            }
            if py::truthy(g(&body, "new")) {
                if !local {
                    return Err(Error::Value("A new pairing code can only be made on the engine's own PC".into()));
                }
                e.settings.update_pairs(&[("network_key", json!(new_key()))])?;
                log().info("Made a new pairing code: other PCs need the new one");
            }
            let s = e.settings.get();
            return Ok(jr(&json!({"key": s.get("network_key").cloned().unwrap_or(Value::Null), "require": py::truthy(g(&s, "require_key"))})));
        }
        "/api/camera-looks" => {
            let looks = g(&body, "looks");
            let Some(list) = looks.as_array() else { return Err(Error::Value("Bad camera looks".into())) };
            if pyjson::dumps(looks).chars().count() > 512 * 1024 {
                return Err(Error::Value("Bad camera looks".into()));
            }
            let kept: Vec<Value> = list
                .iter()
                .filter(|lk| lk.is_object() && py::truthy(g(lk, "name")) && g(lk, "cams").is_object())
                .cloned()
                .collect();
            e.settings.update_pairs(&[("camera_looks", Value::Array(kept))])?;
            e.changed();
        }
        "/api/adobe-fonts" => {
            result = json!({"adobe_fonts": e.set_adobe_kit(g(&body, "kit"), py::truthy(g(&body, "refresh")))?});
        }
        "/api/update/check" => {
            e.updater.check();
            e.changed();
        }
        "/api/update/install" => {
            if !local {
                return Err(Error::Value("Updates can only be installed on the engine's own PC".into()));
            }
            // (SCC Broadcast Engine updates everything: sccbe/updater.py)
            return Err(Error::Value("Updates can only be installed in the desktop app".into()));
        }
        "/api/update/rollback" => {
            if !local {
                return Err(Error::Value("Going back can only be done on the engine's own PC".into()));
            }
            return Err(Error::Value("Going back only works in the desktop app".into()));
        }
        _ => return Ok(not_found()),
    }
    Ok(jr(&result))
}

/// Python iterating a JSON value: a list's items, a string's characters, a
/// dict's keys (TypeError for the rest).
fn iter_values(v: &Value) -> R<Vec<Value>> {
    match v {
        Value::Array(a) => Ok(a.clone()),
        Value::String(s) => Ok(s.chars().map(|c| json!(c.to_string())).collect()),
        Value::Object(o) => Ok(o.keys().map(|k| json!(k)).collect()),
        other => Err(Error::Value(format!("'{}' object is not iterable", py_type(other)))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_range(Some("bytes=0-"), 10), Some((0, 9)));
        assert_eq!(parse_range(Some("bytes=-3"), 10), Some((7, 9)));
        assert_eq!(parse_range(Some("bytes=2-100"), 10), Some((2, 9)));
        assert_eq!(parse_range(Some("bytes=10-"), 10), None);
        assert_eq!(parse_range(Some("bytes=5-2"), 10), None);
        assert_eq!(parse_range(Some("bytes=-"), 10), None);
        assert_eq!(parse_range(None, 10), None);
        assert_eq!(parse_range(Some("bytes=0-1,3-4"), 10), None);
    }

    #[test]
    fn addresses() {
        assert_eq!(ipv4_problem("192.168.1.10"), None);
        assert_eq!(ipv4_problem("abc").unwrap(), "Expected 4 octets in 'abc'");
        assert_eq!(ipv4_problem("1.2.3.256").unwrap(), "Octet 256 (> 255) not permitted in '1.2.3.256'");
        assert_eq!(ipv4_problem("1..2.3").unwrap(), "Empty octet not permitted in '1..2.3'");
        assert_eq!(ipv4_problem("1.2.3.01").unwrap(), "Leading zeros are not permitted in '01' in '1.2.3.01'");
    }

    #[test]
    fn ints_and_floats() {
        assert_eq!(py_int(&json!("3")).unwrap(), 3);
        assert_eq!(py_int(&json!(2.7)).unwrap(), 2);
        assert_eq!(py_int(&json!("x")).unwrap_err().message(), "invalid literal for int() with base 10: 'x'");
        assert_eq!(py_float_of("2.5").unwrap(), 2.5);
        assert_eq!(py_float_of("x").unwrap_err().message(), "could not convert string to float: 'x'");
    }
}
