//! Port of scc_shared/remoteaccess.py: browser control. A browser on another
//! device (a laptop, a tablet, a phone) controls this PC's game HUDs with
//! this PC's browser code.
//!
//! SCC Broadcast Engine keeps the switch and the code (Settings > Network >
//! Browser control) in `data/shell/browser-control.json`; every game HUD on
//! the PC reads that same file. Off until it's switched on.
//!
//! The code is 8 letters and digits, and a browser gets 8 wrong tries in 15
//! minutes. Typing it right gives the browser a cookie (HttpOnly,
//! SameSite=Strict) made from the code: a new code, or switching browser
//! control off, signs every browser out. A request with the cookie is
//! treated as one from the HUD's own PC; a request whose Origin is another
//! site is turned away.
//!
//! A HUD's handler calls [`handle`] first, for every request:
//!
//! ```ignore
//! let mut req = req;
//! if let Some(resp) = remoteaccess::handle(&mut req, allow_network) {
//!     return resp;
//! }
//! // (req.client is "127.0.0.1" now for a browser with the code)
//! ```

use hmac::{Hmac, Mac};
use parking_lot::{Mutex, RwLock};
use scc_core::http::{Req, Resp};
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

pub const FILE: &str = "browser-control.json";
pub const COOKIE: &str = "scc_bc";
pub const COOKIE_DAYS: u64 = 30;
/// (no 0/O, 1/I: it's read off one screen and typed on another)
pub const ALPHABET: &str = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
pub const CODE_LEN: usize = 8;
pub const HUB_PORT: u16 = 8771;
/// Wrong codes from one address...
pub const TRIES: usize = 8;
/// ...in this long, then it waits.
pub const TRIES_WINDOW: f64 = 15.0 * 60.0;
/// Wrong codes from every address together in that window.
pub const ALL_TRIES: usize = 60;
pub const LOGIN: &str = "/remote/login";
/// A HUD's pages a browser opens (the rest are its parts).
pub const PAGES: [&str; 4] = ["/", "/start", "/control", "/observer"];

/// The switch and the code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub on: bool,
    pub code: String,
}

impl Settings {
    pub fn off() -> Settings {
        Settings { on: false, code: String::new() }
    }
    pub fn to_json(&self) -> Value {
        json!({"on": self.on, "code": self.code})
    }
}

struct Cache {
    path: Option<PathBuf>,
    mtime: Option<SystemTime>,
    data: Settings,
}

fn cache() -> &'static Mutex<Cache> {
    static C: OnceLock<Mutex<Cache>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(Cache { path: None, mtime: None, data: Settings::off() }))
}

fn fails() -> &'static Mutex<HashMap<String, Vec<f64>>> {
    static F: OnceLock<Mutex<HashMap<String, Vec<f64>>>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(HashMap::new()))
}

/// (tests) Forget the wrong codes.
pub fn clear_fails() {
    fails().lock().clear();
}

fn override_slot() -> &'static RwLock<Option<PathBuf>> {
    static O: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
    O.get_or_init(|| RwLock::new(None))
}

/// (tests) Another file (`OVERRIDE`).
pub fn set_override(p: Option<PathBuf>) {
    *override_slot().write() = p;
}

// --- the switch and the code -------------------------------------------------------

/// `data/shell/browser-control.json`, or None outside SCC Broadcast Engine.
pub fn path() -> Option<PathBuf> {
    if let Some(p) = override_slot().read().clone() {
        return Some(p);
    }
    match std::env::var("SCCBE_DATA") {
        Ok(d) if !d.is_empty() => Some(PathBuf::from(d).join("shell").join(FILE)),
        _ => None,
    }
}

pub fn new_code() -> String {
    use rand::seq::IndexedRandom;
    let chars: Vec<char> = ALPHABET.chars().collect();
    let mut r = rand::rng();
    (0..CODE_LEN).map(|_| *chars.choose(&mut r).unwrap()).collect()
}

/// What was typed, as stored: "abcd-efgh " -> "ABCDEFGH".
pub fn norm(text: &str) -> String {
    text.to_uppercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

pub fn pretty(code: &str) -> String {
    if code.chars().count() == CODE_LEN {
        let a: String = code.chars().take(4).collect();
        let b: String = code.chars().skip(4).collect();
        format!("{}-{}", a, b)
    } else {
        code.to_string()
    }
}

fn value_text(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(v) if !scc_core::pyjson::truthy(v) => String::new(),
        Some(v) => scc_core::pyjson::py_str(v),
    }
}

/// `{"on", "code"}` (read again whenever the file changes).
pub fn load_from(p: Option<&Path>) -> Settings {
    let owned;
    let p = match p {
        Some(p) => p,
        None => match path() {
            Some(x) => {
                owned = x;
                &owned
            }
            None => return Settings::off(),
        },
    };
    let Ok(mtime) = std::fs::metadata(p).and_then(|m| m.modified()) else { return Settings::off() };
    let mut c = cache().lock();
    if c.path.as_deref() == Some(p) && c.mtime == Some(mtime) {
        return c.data.clone();
    }
    let raw = std::fs::read_to_string(p).ok().and_then(|t| scc_core::pyjson::loads(&t).ok()).unwrap_or(Value::Null);
    let raw = if raw.is_object() { raw } else { json!({}) };
    let code = norm(&value_text(raw.get("code")));
    let ok_len = code.chars().count() == CODE_LEN;
    let data = Settings { on: raw.get("on") == Some(&Value::Bool(true)) && ok_len, code: if ok_len { code } else { String::new() } };
    c.path = Some(p.to_path_buf());
    c.mtime = Some(mtime);
    c.data = data.clone();
    data
}

pub fn load() -> Settings {
    load_from(None)
}

/// SCC Broadcast Engine's switch: on/off, and a new code (renew, or the first time).
pub fn save(on: Option<bool>, renew: bool, at: Option<&Path>) -> Result<Settings, String> {
    let p = match at.map(Path::to_path_buf).or_else(path) {
        Some(p) => p,
        None => return Err("Browser control is part of SCC Broadcast Engine".into()),
    };
    let mut s = load_from(Some(&p));
    if let Some(on) = on {
        s.on = on;
    }
    if renew || s.code.is_empty() {
        s.code = new_code();
    }
    scc_core::safefile::write_json_plain(&p, &s.to_json(), Some(2)).map_err(|e| e.to_string())?;
    cache().lock().mtime = None;
    Ok(load_from(Some(&p)))
}

/// The cookie for a code (the code itself never goes in a cookie).
pub fn token(code: &str) -> String {
    let mut m = Hmac::<Sha256>::new_from_slice(code.as_bytes()).expect("hmac");
    m.update(b"scc-browser-control-1");
    m.finalize().into_bytes().iter().map(|b| format!("{:02x}", b)).collect()
}

// --- one request ------------------------------------------------------------------

/// A loopback address (`::ffff:127.x` too); "localhost" isn't an address.
pub fn is_local(ip: &str) -> bool {
    match ip.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(a)) => a.is_loopback(),
        Ok(std::net::IpAddr::V6(a)) => match a.to_ipv4_mapped() {
            Some(v4) => v4.is_loopback(),
            None => a.is_loopback(),
        },
        Err(_) => false,
    }
}

/// "192.168.2.40:8780" / "[fe80::1]:80" / "http://pc:8771" -> "192.168.2.40" / "fe80::1" / "pc".
pub fn host_of(value: &str) -> String {
    let v = value.trim();
    let v = if v.contains("://") { v.to_string() } else { format!("http://{}", v) };
    let rest = v.split_once("://").map(|x| x.1).unwrap_or("");
    let netloc = rest.split(['/', '?', '#']).next().unwrap_or("");
    let hostport = netloc.rsplit_once('@').map(|x| x.1).unwrap_or(netloc);
    let host = if let Some(inner) = hostport.strip_prefix('[') {
        match inner.split_once(']') {
            Some((h, _)) => h,
            None => return String::new(),
        }
    } else {
        hostport.split(':').next().unwrap_or("")
    };
    host.to_lowercase()
}

/// No Origin (a page opened straight), or a page from this same PC (any port).
pub fn same_site(req: &Req) -> bool {
    let Some(origin) = req.header("origin").filter(|o| !o.is_empty()) else { return true };
    let host = host_of(req.header("host").unwrap_or(""));
    !host.is_empty() && host_of(origin) == host
}

fn cookie_of(req: &Req) -> String {
    for (k, v) in &req.headers {
        if k == "cookie" {
            for part in v.split(';') {
                let part = part.trim();
                let (a, b) = part.split_once('=').unwrap_or((part, ""));
                if a == COOKIE {
                    return b.trim().to_string();
                }
            }
            break; // (Python reads the first Cookie header)
        }
    }
    String::new()
}

fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn authorized(req: &Req, s: &Settings) -> bool {
    if !s.on || s.code.is_empty() || !same_site(req) {
        return false;
    }
    let got = cookie_of(req);
    !got.is_empty() && same_bytes(got.as_bytes(), token(&s.code).as_bytes())
}

fn prune(f: &mut HashMap<String, Vec<f64>>, now: f64) {
    f.retain(|_, v| {
        v.retain(|t| now - t < TRIES_WINDOW);
        !v.is_empty()
    });
}

/// "ok", "wrong", "wait" (too many wrong codes) or "off".
pub fn try_code(ip: &str, typed: &str, s: &Settings) -> &'static str {
    if !s.on || s.code.is_empty() {
        return "off";
    }
    let now = scc_core::util::now();
    let mut f = fails().lock();
    prune(&mut f, now);
    if f.get(ip).map(Vec::len).unwrap_or(0) >= TRIES || f.values().map(Vec::len).sum::<usize>() >= ALL_TRIES {
        return "wait";
    }
    if same_bytes(norm(typed).as_bytes(), s.code.as_bytes()) {
        f.remove(ip);
        return "ok";
    }
    f.entry(ip.to_string()).or_default().push(now);
    "wrong"
}

/// Only a path on this same server: never another site.
pub fn safe_next(text: Option<&str>, default: &str) -> String {
    let t = text.unwrap_or("");
    if !t.starts_with('/') || t.starts_with("//") || t.contains('\\') || t.chars().any(|c| (c as u32) < 32) {
        return default.to_string();
    }
    t.to_string()
}

// --- pages ------------------------------------------------------------------------

pub const STYLE: &str = r#"
:root { color-scheme: dark; --bg: #0e1012; --panel: #171a1d; --line: #2a2f34; --text: #e8eaed; --muted: #8b939b; --accent: #f5c33b; }
* { box-sizing: border-box; }
html, body { margin: 0; min-height: 100%; background: var(--bg); color: var(--text); font: 15px/1.45 "Inter", "Segoe UI", system-ui, sans-serif; }
main { min-height: 100vh; display: grid; place-items: center; padding: 24px 16px; }
.card { width: min(440px, 100%); background: var(--panel); border: 1px solid var(--line); border-radius: 14px; padding: 26px 24px; }
h1 { margin: 0 0 4px; font-size: 20px; }
p { margin: 0 0 18px; color: var(--muted); font-size: 14px; }
label { display: block; font-size: 12px; color: var(--muted); margin: 0 0 6px; }
input { width: 100%; padding: 14px; background: var(--bg); color: var(--text); border: 1px solid var(--line); border-radius: 8px;
        font: 700 22px/1 ui-monospace, "Cascadia Mono", Consolas, monospace; letter-spacing: .18em; text-transform: uppercase; text-align: center; }
input:focus { outline: none; border-color: var(--accent); }
button, .hud { display: block; width: 100%; margin-top: 14px; padding: 14px; border: 0; border-radius: 8px; background: var(--accent);
               color: #1b1500; font: 700 16px "Inter", "Segoe UI", system-ui, sans-serif; cursor: pointer; text-align: center; text-decoration: none; }
.err { color: #ff8b8b; font-size: 13px; margin: 10px 0 0; min-height: 18px; }
.hud { display: flex; align-items: center; gap: 12px; background: #20252a; color: var(--text); border: 1px solid var(--line); text-align: left; }
.hud:hover { border-color: var(--accent); }
.hud small { margin-left: auto; color: var(--muted); font-weight: 500; font-size: 13px; }
.dot { width: 9px; height: 9px; border-radius: 50%; background: #31c392; flex: none; }
.foot { margin: 18px 0 0; font-size: 12px; }
"#;

/// `html.escape(s)` (quotes too).
pub fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#x27;"),
            c => o.push(c),
        }
    }
    o
}

pub fn page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang='en'><head><meta charset='utf-8'><meta name='viewport' content='width=device-width, initial-scale=1'><title>{}</title><style>{}</style></head><body><main><div class='card'>{}</div></main></body></html>",
        escape(title),
        STYLE,
        body
    )
}

pub fn login_page(next_path: &str, error: &str, what: &str, action: &str) -> String {
    page(
        "Browser control",
        &format!(
            "<h1>Control {}</h1><p>Type the browser code shown in SCC Broadcast Engine on that PC (Settings &gt; Network &gt; Browser control).</p><form method='post' action='{}'><label for='code'>Browser code</label><input id='code' name='code' autocomplete='off' autocapitalize='characters' spellcheck='false' maxlength='12' placeholder='XXXX-XXXX' autofocus required><input type='hidden' name='next' value='{}'><div class='err'>{}</div><button type='submit'>Connect</button></form>",
            escape(what),
            escape(action),
            escape(&safe_next(Some(next_path), "/")),
            escape(error)
        ),
    )
}

pub fn off_page() -> String {
    page(
        "Browser control",
        "<h1>Browser control is off</h1><p>Switch it on in SCC Broadcast Engine on that PC: Settings &gt; Network &gt; Browser control.</p>",
    )
}

pub fn message(result: &str) -> &'static str {
    match result {
        "wrong" => "That isn't the code. Check it on the PC and try again.",
        "wait" => "Too many wrong codes. Wait 15 minutes, then try again.",
        _ => "",
    }
}

/// `_write(req, status, body, ctype, headers)`.
pub fn write(status: u16, body: impl Into<String>, ctype: &str, headers: &[(String, String)]) -> Resp {
    let mut r = Resp::new(status)
        .header("Content-Type", ctype)
        .header("Cache-Control", "no-store")
        .header("X-Frame-Options", "DENY")
        .body(body.into());
    for (k, v) in headers {
        r = r.header(k, v.clone());
    }
    r
}

fn write_html(status: u16, body: String) -> Resp {
    write(status, body, "text/html; charset=utf-8", &[])
}

/// 303 after a POST, else 302.
pub fn redirect(req: &Req, to: &str, headers: &[(String, String)]) -> Resp {
    let mut r = Resp::new(if req.method == "POST" { 303 } else { 302 })
        .header("Location", to)
        .header("Cache-Control", "no-store");
    for (k, v) in headers {
        r = r.header(k, v.clone());
    }
    r
}

pub fn set_cookie(code: &str) -> (String, String) {
    (
        "Set-Cookie".into(),
        format!("{}={}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict", COOKIE, token(code), COOKIE_DAYS * 86400),
    )
}

/// The posted form (first value of each key), {} when empty or over `limit` bytes.
pub fn read_form(req: &Req, limit: usize) -> HashMap<String, String> {
    let n = req.body.len();
    if n == 0 || n > limit {
        return HashMap::new();
    }
    let raw = String::from_utf8_lossy(&req.body);
    let mut out = HashMap::new();
    for (k, v) in scc_core::http::parse_qs(&raw) {
        if let Some(first) = v.into_iter().next() {
            out.insert(k, first);
        }
    }
    out
}

/// GET: the code page. POST: check the code; right -> the cookie and on to next.
pub fn login(req: &Req, what: &str, action: &str, default_next: &str) -> Resp {
    let s = load();
    if !s.on {
        return write_html(403, off_page());
    }
    if req.method == "POST" {
        let form = read_form(req, 4096);
        let nxt = safe_next(form.get("next").map(String::as_str), default_next);
        let result = try_code(&req.client, form.get("code").map(String::as_str).unwrap_or(""), &s);
        if result == "ok" {
            return redirect(req, &nxt, &[set_cookie(&s.code)]);
        }
        return write_html(if result == "wait" { 429 } else { 401 }, login_page(&nxt, message(result), what, action));
    }
    let q = req.q("next");
    let nxt = safe_next(Some(q.as_deref().unwrap_or(default_next)), default_next);
    write_html(200, login_page(&nxt, "", what, action))
}

/// For a game HUD's web server, before anything else: the reply when it
/// answered the request itself, else None.
///
/// - This PC: untouched.
/// - A browser with the code: from here on the request counts as this PC's
///   (`req.client` becomes "127.0.0.1"; its real address is kept in the
///   `x-scc-remote-ip` header, the Python `req.remote_ip`).
/// - The code page (/remote/login), and a HUD page opened without the code:
///   the code page first (when browser control is on).
/// - Anything else from another PC: as before when "Let other PCs on the
///   network read the HUD" is on, refused when it's off.
pub fn handle(req: &mut Req, allow_network: bool) -> Option<Resp> {
    // (only this code says a request came from another device: never the request itself)
    req.headers.retain(|(k, _)| !k.eq_ignore_ascii_case("x-scc-remote-ip"));
    let ip = req.client.clone();
    if is_local(&ip) {
        return None;
    }
    let s = load();
    if req.path == LOGIN {
        return Some(login(req, "this PC's HUD", LOGIN, "/"));
    }
    if authorized(req, &s) {
        req.headers.push(("x-scc-remote-ip".into(), ip));
        req.client = "127.0.0.1".into();
        return None;
    }
    if s.on && req.method == "GET" && PAGES.contains(&req.path.as_str()) {
        let target = if req.query.is_empty() { req.path.clone() } else { format!("{}?{}", req.path, req.query) };
        return Some(redirect(req, &format!("{}?next={}", LOGIN, scc_core::util::quote_safe(&target, "")), &[]));
    }
    if s.on && !allow_network {
        return Some(write(
            403,
            scc_core::pyjson::dumps(&json!({"error": "Type this PC's browser code first", "code": "browser_code"})),
            "application/json",
            &[],
        ));
    }
    None
}

/// Should a game HUD listen on the network for browser control?
pub fn wants_network() -> bool {
    load().on
}

/// Stops a [`watch`] (the HUD stopped).
#[derive(Clone)]
pub struct WatchStop(Arc<AtomicBool>);

impl WatchStop {
    pub fn set(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Calls `on_change()` whenever browser control is switched on or off (a
/// game HUD then listens on the network, or stops), checking every `every`
/// seconds.
pub fn watch(on_change: impl Fn() + Send + 'static, every: f64) -> WatchStop {
    let stop = Arc::new(AtomicBool::new(false));
    let st = stop.clone();
    std::thread::Builder::new()
        .name("browser-control".into())
        .spawn(move || {
            let mut last = wants_network();
            let step = Duration::from_millis(100);
            let mut waited = 0.0;
            while !st.load(Ordering::SeqCst) {
                std::thread::sleep(step);
                waited += 0.1;
                if waited + 1e-9 < every {
                    continue;
                }
                waited = 0.0;
                let now = wants_network();
                if now != last {
                    last = now;
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&on_change));
                }
            }
        })
        .expect("thread");
    WatchStop(stop)
}

#[cfg(test)]
mod tests {
    use super::*;

    // (tests/test_browser_control.py CodeTests; one test: the wrong-code count is shared)
    #[test]
    fn codes_switch_and_tries() {
        let codes: std::collections::HashSet<String> = (0..200).map(|_| new_code()).collect();
        assert_eq!(codes.len(), 200);
        for c in &codes {
            assert_eq!(c.len(), 8);
            assert!(!c.chars().any(|x| "01OI".contains(x)));
        }
        assert_eq!(norm(" abcd-efgh "), "ABCDEFGH");
        assert_eq!(pretty("ABCDEFGH"), "ABCD-EFGH");

        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("shell").join(FILE);
        assert_eq!(load_from(Some(&file)), Settings::off());
        let s = save(Some(true), false, Some(&file)).unwrap();
        assert!(s.on);
        assert_eq!(s.code.len(), 8);
        let again = save(Some(true), false, Some(&file)).unwrap();
        assert_eq!(again.code, s.code);
        let new = save(None, true, Some(&file)).unwrap();
        assert_ne!(new.code, s.code);
        assert_ne!(token(&new.code), token(&s.code));
        assert!(!token(&new.code).contains(&new.code));

        clear_fails();
        let s = Settings { on: true, code: "ABCDEFGH".into() };
        for _ in 0..TRIES {
            assert_eq!(try_code("10.0.0.9", "WRONGCDE", &s), "wrong");
        }
        assert_eq!(try_code("10.0.0.9", "ABCD-EFGH", &s), "wait");
        assert_eq!(try_code("10.0.0.10", "abcd-efgh", &s), "ok");
        assert_eq!(try_code("10.0.0.10", "ABCDEFGH", &Settings { on: false, code: "ABCDEFGH".into() }), "off");
        clear_fails();
    }

    #[test]
    fn next_stays_on_this_server() {
        assert_eq!(safe_next(Some("/control?x=1"), "/"), "/control?x=1");
        for bad in [Some("//evil.example/"), Some("http://evil.example/"), Some("/\\evil"), Some("javascript:alert(1)"), Some(""), None] {
            assert_eq!(safe_next(bad, "/"), "/");
        }
    }

    #[test]
    fn hosts_and_sites() {
        assert_eq!(host_of("192.168.2.40:8780"), "192.168.2.40");
        assert_eq!(host_of("[fe80::1]:80"), "fe80::1");
        assert_eq!(host_of("http://PC:8771"), "pc");
        let mut r = Req::new("GET", "/", "");
        r.headers.push(("host".into(), "10.0.0.5:8789".into()));
        assert!(same_site(&r));
        r.headers.push(("origin".into(), "http://10.0.0.5:8771".into()));
        assert!(same_site(&r));
        r.headers.retain(|(k, _)| k != "origin");
        r.headers.push(("origin".into(), "http://evil.example".into()));
        assert!(!same_site(&r));
        assert!(is_local("::ffff:127.0.0.1") && is_local("::1") && !is_local("localhost") && !is_local("10.0.0.1"));
    }
}
