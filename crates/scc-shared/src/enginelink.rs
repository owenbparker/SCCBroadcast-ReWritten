//! Port of scc_shared/enginelink.py: Connect to GFX Engine.
//!
//! A game HUD sends its game and series score to an SCC GFX Engine on the
//! network, and follows the engine's Global configuration (the teams' names,
//! short names, logos and colours): Global is where the teams are set, and
//! the HUD never sends its own teams back.
//!
//! A HUD makes one [`EngineLink`] with [`Options`]:
//!
//! * `source`: its name on the engine, e.g. "League HUD" (the engine's data
//!   table of its fields has this name);
//! * `game`: "lol", "valorant", "cod", "rl", "smash", "eafc", ...;
//! * `snapshot()` -> `{"fields": {name: value}, "series": {"left": {"name",
//!   "short", "score", "color"}, "right": {...}, "best_of": n}}`, optionally
//!   `"hud": {"port", "network", "graphics": [{"id", "name", "path", "kind"}]}`,
//!   `"map_bans"` (VALORANT) and `"gameflow"` (CoD);
//! * `apply_global(g, fetch)` -> a short summary of what changed: takes the
//!   engine's Global configuration in (`fetch(url)` -> the bytes of a logo,
//!   see [`save_sponsors`], [`save_logo_bytes`], [`take_tournament_logos`]);
//! * `load()` / `save(value)`: where the chosen engine is remembered (the
//!   HUD's `config["gfx_engine"]`);
//! * `follow` (default true): take the engine's Global teams in by itself;
//! * `swap()`: optional, swaps the HUD's sides here only (called when the
//!   engine's Global teams were swapped, before they're taken in).
//!
//! and serves its routes with [`EngineLink::handle`]. While connected it
//! sends the snapshot about once a second (at once when [`EngineLink::send_now`]
//! is called, at least every 4 seconds).
//!
//! A HUD is paired with the one engine it connected to (its ID is sent with
//! everything); when that engine moves to another address the HUD finds it
//! again by its ID. The HUD has its own ID too (`hud_id`, kept while the
//! settings stay on the same PC), and each run a `run` ID.

use crate::netpeers;
use parking_lot::{Condvar, Mutex};
use regex::Regex;
use scc_core::pyjson::{dumps, py_str, truthy};
use scc_core::util::now;
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub const APP: &str = "scc-gfx-engine";
/// The language HUDs and the engine speak (see the Python module).
pub const PROTOCOL: i64 = 1;
/// The engine's web port.
pub const PORT: u16 = 8782;
/// Where engines announce themselves.
pub const DISCOVERY_PORT: u16 = 8783;
/// Seconds between taking the Global teams in again while the HUD's have drifted from them.
pub const RECHECK: f64 = 15.0;

// --- HTTP to the engine (the LAN, never a proxy) -----------------------------------

/// What a call to the engine failed with, as Python's urllib says it.
#[derive(Debug, Clone)]
pub enum NetErr {
    /// `HTTPError`: a status that isn't 2xx (and no `{"error"}` in it, for posts).
    Http { code: u16, reason: String, body: Vec<u8> },
    /// `URLError`: the reason (`[Errno 111] Connection refused`, `timed out`).
    Io(String),
    /// The reply wasn't JSON (`json.loads`' message).
    Json(String),
}

impl NetErr {
    /// `getattr(e, "reason", e)`.
    pub fn reason(&self) -> String {
        match self {
            NetErr::Http { reason, .. } => reason.clone(),
            NetErr::Io(s) => s.clone(),
            NetErr::Json(s) => s.clone(),
        }
    }
}

impl std::fmt::Display for NetErr {
    /// `str(e)`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NetErr::Http { code, reason, .. } => write!(f, "HTTP Error {}: {}", code, reason),
            NetErr::Io(s) => write!(f, "<urlopen error {}>", s),
            NetErr::Json(s) => write!(f, "{}", s),
        }
    }
}

/// An OS error as Python prints it (`[Errno 111] Connection refused`,
/// `[WinError 10061] No connection could be made ...`).
pub fn py_oserror(e: &std::io::Error) -> String {
    let full = e.to_string();
    let msg = match full.find(" (os error") {
        Some(i) => full[..i].to_string(),
        None => full.clone(),
    };
    match e.raw_os_error() {
        #[cfg(windows)]
        Some(n) => format!("[WinError {}] {}", n, msg.trim_end_matches('.')),
        #[cfg(not(windows))]
        Some(n) => format!("[Errno {}] {}", n, msg),
        None => {
            if e.kind() == std::io::ErrorKind::TimedOut || e.kind() == std::io::ErrorKind::WouldBlock {
                "timed out".into()
            } else {
                msg
            }
        }
    }
}

fn from_ureq(e: ureq::Error) -> NetErr {
    match e {
        // (a name that doesn't resolve comes as an Io error from the resolver)
        ureq::Error::Io(io) if !io.to_string().starts_with("failed to lookup address information") => NetErr::Io(py_oserror(&io)),
        ureq::Error::Timeout(_) => NetErr::Io("timed out".into()),
        ureq::Error::HostNotFound | ureq::Error::Io(_) => NetErr::Io(if cfg!(windows) {
            "[Errno 11001] getaddrinfo failed".into()
        } else {
            "[Errno -2] Name or service not known".into()
        }),
        ureq::Error::ConnectionFailed => NetErr::Io(if cfg!(windows) {
            "[WinError 10061] No connection could be made because the target machine actively refused it".into()
        } else {
            "[Errno 111] Connection refused".into()
        }),
        other => NetErr::Io(other.to_string()),
    }
}

/// The agent every HUD -> engine call uses: no proxy, statuses as replies.
pub fn agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| {
        ureq::Agent::config_builder()
            .proxy(None)
            .http_status_as_error(false)
            .user_agent("Python-urllib/3.13")
            .build()
            .new_agent()
    })
}

fn reason_of(code: u16) -> String {
    ureq::http::StatusCode::from_u16(code)
        .ok()
        .and_then(|s| s.canonical_reason())
        .unwrap_or("")
        .to_string()
}

/// `_get(url, timeout)`: the reply's bytes (a status that isn't 2xx is an error).
pub fn http_get(url: &str, timeout: f64) -> Result<Vec<u8>, NetErr> {
    let resp = agent()
        .get(url)
        .config()
        .timeout_global(Some(Duration::from_secs_f64(timeout)))
        .build()
        .call()
        .map_err(from_ureq)?;
    let code = resp.status().as_u16();
    let body = resp.into_body().with_config().limit(64 * 1024 * 1024).read_to_vec().map_err(from_ureq)?;
    if !(200..300).contains(&code) {
        return Err(NetErr::Http { code, reason: reason_of(code), body });
    }
    Ok(body)
}

/// `json.loads(body or b"{}")`.
fn parse_json(body: &[u8]) -> Result<Value, NetErr> {
    if body.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    loads(body)
}

/// `json.loads(body)` with Python's error message.
pub fn loads(body: &[u8]) -> Result<Value, NetErr> {
    let text = String::from_utf8_lossy(body);
    scc_core::pyjson::loads(&text).map_err(|e| {
        NetErr::Json(scc_core::pyjson::loads_error(&text).unwrap_or_else(|| e.to_string()))
    })
}

/// `_post(url, body, timeout, key)`: the engine's JSON reply; an error
/// status with `{"error", "code"}` is a reply too.
pub fn http_post(url: &str, body: &Value, timeout: f64, key: &str) -> Result<Value, NetErr> {
    let mut req = agent()
        .post(url)
        .config()
        .timeout_global(Some(Duration::from_secs_f64(timeout)))
        .build()
        .header("Content-Type", "application/json");
    if !key.is_empty() {
        req = req.header("X-SCC-Key", key);
    }
    let resp = req.send(dumps(body).as_bytes()).map_err(from_ureq)?;
    let code = resp.status().as_u16();
    let data = resp.into_body().with_config().limit(64 * 1024 * 1024).read_to_vec().map_err(from_ureq)?;
    if (200..300).contains(&code) {
        return parse_json(&data);
    }
    let reply = parse_json(&data).unwrap_or(Value::Object(Map::new()));
    if !truthy(reply.get("error").unwrap_or(&Value::Null)) {
        return Err(NetErr::Http { code, reason: reason_of(code), body: data });
    }
    Ok(reply)
}

// --- errors --------------------------------------------------------------------------

/// What a link action failed with (Python's ValueError, `Paired`, urllib's errors).
#[derive(Debug, Clone)]
pub enum LinkError {
    /// `ValueError(msg)`.
    Value(String),
    /// `Paired(msg, code)`: "wrong_engine", "taken", "key_needed", ...
    Paired { msg: String, code: String },
    Net(NetErr),
}

impl LinkError {
    /// `getattr(e, "reason", e)` as text.
    pub fn reason(&self) -> String {
        match self {
            LinkError::Net(n) => n.reason(),
            other => other.to_string(),
        }
    }
    /// `getattr(e, "code", "")` for a Paired error.
    pub fn code(&self) -> &str {
        match self {
            LinkError::Paired { code, .. } => code,
            _ => "",
        }
    }
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LinkError::Value(s) => write!(f, "{}", s),
            LinkError::Paired { msg, .. } => write!(f, "{}", msg),
            LinkError::Net(n) => write!(f, "{}", n),
        }
    }
}

impl std::error::Error for LinkError {}

impl From<String> for LinkError {
    fn from(s: String) -> Self {
        LinkError::Value(s)
    }
}

// --- finding engines -----------------------------------------------------------------

/// This PC's private IPv4 addresses.
pub fn own_addresses() -> Vec<String> {
    netpeers::own_addresses()
}

/// "192.168.1.20", "pc:8782" or "http://pc:8782/control" -> "http://192.168.1.20:8782".
pub fn normalise(url: &str) -> Result<String, String> {
    let url = url.trim().trim_end_matches('/');
    if url.is_empty() {
        return Err("Enter the engine's address".into());
    }
    let url = if url.contains("://") { url.to_string() } else { format!("http://{}", url) };
    let (scheme, rest) = url.split_once("://").unwrap();
    let mut host = rest.split('/').next().unwrap_or("").to_string();
    let after_bracket = host.rsplit(']').next().unwrap_or("");
    if !after_bracket.contains(':') {
        host.push_str(&format!(":{}", PORT));
    }
    Ok(format!("{}://{}", scheme, host))
}

/// The engine's `{"app", "name", "version", "id"}` at url, or None.
pub fn hello(url: &str, timeout: f64) -> Option<Value> {
    let body = http_get(&format!("{}/api/hello", url), timeout).ok()?;
    let info = loads(&body).ok()?;
    if info.get("app").and_then(Value::as_str) == Some(APP) {
        Some(info)
    } else {
        None
    }
}

/// Engines announcing themselves (UDP broadcast) in the next few seconds:
/// [(url, {"name", "version", "id"})] in the order first heard.
fn listen(seconds: f64) -> Vec<(String, Value)> {
    use socket2::{Domain, Protocol, Socket, Type};
    let mut found: Vec<(String, Value)> = Vec::new();
    let sock = match (|| -> std::io::Result<Socket> {
        let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        s.set_reuse_address(true)?;
        let addr: std::net::SocketAddr = format!("0.0.0.0:{}", DISCOVERY_PORT).parse().unwrap();
        s.bind(&addr.into())?;
        s.set_read_timeout(Some(Duration::from_millis(500)))?;
        Ok(s)
    })() {
        Ok(s) => std::net::UdpSocket::from(s),
        Err(_) => return found, // (an engine on this PC has the port; the scan finds it)
    };
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    let mut buf = [0u8; 2048];
    while Instant::now() < end {
        let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
        let Ok(msg) = scc_core::pyjson::loads(&String::from_utf8_lossy(&buf[..n])) else { continue };
        if msg.get("app").and_then(Value::as_str) != Some(APP) {
            continue;
        }
        let ip = from.ip().to_string();
        let port = scc_core::util::int(msg.get("port").unwrap_or(&Value::Null), 0);
        let port = if port == 0 { PORT as i64 } else { port };
        let name: String = or_str(msg.get("name")).chars().take(60).collect();
        let name = if name.is_empty() { ip.clone() } else { name };
        let url = format!("http://{}:{}", ip, port);
        let v = json!({"name": name, "version": or_str(msg.get("version")), "id": or_str(msg.get("id"))});
        match found.iter_mut().find(|(u, _)| *u == url) {
            Some(e) => e.1 = v,
            None => found.push((url, v)),
        }
    }
    found
}

/// `f(x)` for every item, on up to `workers` threads, results in order.
fn par_map<T: Sync, R: Send + Default + Clone>(items: &[T], workers: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let out: Mutex<Vec<R>> = Mutex::new(vec![R::default(); items.len()]);
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..workers.min(items.len()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= items.len() {
                    break;
                }
                let r = f(&items[i]);
                out.lock()[i] = r;
            });
        }
    });
    out.into_inner()
}

/// Every engine this PC can find: on this PC, announcing itself, or
/// answering on `port` anywhere on this PC's networks (each /24) or the other
/// networks and PCs saved in Settings > Network (netpeers.candidates).
pub fn scan(port: u16) -> Vec<Value> {
    let listening = std::thread::spawn(|| listen(3.5));
    let mine = own_addresses();
    let mut candidates: Vec<String> = vec!["127.0.0.1".into()];
    candidates.extend(mine.iter().cloned());
    candidates.extend(netpeers::candidates(Some(&mine), &[]));
    let open = par_map(&candidates, 128, |ip| {
        let Ok(addr) = format!("{}:{}", ip, port).parse::<std::net::SocketAddr>() else { return false };
        std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(350)).is_ok()
    });
    let open_ips: Vec<String> = candidates.iter().zip(open).filter(|(_, ok)| *ok).map(|(ip, _)| ip.clone()).collect();
    let hellos = par_map(&open_ips, 128, |ip| hello(&format!("http://{}:{}", ip, port), 2.0));
    let mut hits: Vec<(String, Value)> = Vec::new();
    for (ip, h) in open_ips.iter().zip(hellos) {
        if let Some(h) = h {
            let url = format!("http://{}:{}", ip, port);
            match hits.iter_mut().find(|(u, _)| *u == url) {
                Some(e) => e.1 = h,
                None => hits.push((url, h)),
            }
        }
    }
    for (u, h) in listening.join().unwrap_or_default() {
        if !hits.iter().any(|(x, _)| *x == u) {
            hits.push((u, h));
        }
    }
    hits.sort_by_key(|(u, _)| !u.starts_with("http://127.0.0.1:"));
    let mut out: Vec<Value> = Vec::new();
    let mut seen_local = false;
    let mut seen_ids: Vec<String> = Vec::new();
    for (url, h) in hits {
        let host_port = url.split_once("://").map(|x| x.1).unwrap_or("");
        let ip = host_port.rsplit_once(':').map(|x| x.0).unwrap_or(host_port).to_string();
        let local = ip == "127.0.0.1" || mine.contains(&ip);
        let id = or_str(h.get("id"));
        if (local && seen_local) || (!id.is_empty() && seen_ids.contains(&id)) {
            continue; // the same engine, found by two addresses
        }
        seen_local = seen_local || local;
        seen_ids.push(if id.is_empty() { url.clone() } else { id.clone() });
        let name = h.get("name").filter(|v| truthy(v)).cloned().unwrap_or_else(|| Value::String(ip.clone()));
        out.push(json!({"url": url, "name": name, "version": h.get("version").cloned().unwrap_or(json!("")),
                        "ip": ip, "this_pc": local, "id": id}));
    }
    out.sort_by_key(|e| (!e["this_pc"].as_bool().unwrap_or(false), scc_core::util::s(&e["name"]).to_lowercase()));
    out
}

/// `str(x or "")` of a JSON value.
pub fn or_str(v: Option<&Value>) -> String {
    match v {
        Some(v) if truthy(v) => py_str(v),
        _ => String::new(),
    }
}

fn digits(key: &Value) -> String {
    let s = match key {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => py_str(other),
    };
    s.chars().filter(|c| c.is_ascii_digit()).take(12).collect()
}

fn new_hex(n: usize) -> String {
    use rand::Rng;
    let mut r = rand::rng();
    (0..n).map(|_| std::char::from_digit(r.random_range(0..16), 16).unwrap()).collect()
}

// --- the link ------------------------------------------------------------------------

/// A threading.Event.
#[derive(Default)]
pub struct Event {
    flag: Mutex<bool>,
    cv: Condvar,
}

impl Event {
    pub fn set(&self) {
        *self.flag.lock() = true;
        self.cv.notify_all();
    }
    pub fn clear(&self) {
        *self.flag.lock() = false;
    }
    pub fn is_set(&self) -> bool {
        *self.flag.lock()
    }
    /// Waits up to `secs` for it to be set; true when it is.
    pub fn wait(&self, secs: f64) -> bool {
        let mut f = self.flag.lock();
        if !*f {
            let deadline = Instant::now() + Duration::from_secs_f64(secs.max(0.0));
            while !*f {
                if self.cv.wait_until(&mut f, deadline).timed_out() {
                    break;
                }
            }
        }
        *f
    }
}

pub type Fetch<'a> = dyn Fn(&str) -> Result<Vec<u8>, String> + 'a;
/// How the logo/sponsor savers report what they did: `(level, message)`.
pub type SaveLog<'a> = &'a dyn Fn(&str, &str);
pub type SnapshotFn = Box<dyn Fn() -> Result<Value, String> + Send + Sync>;
pub type ApplyGlobalFn = Box<dyn Fn(&Value, &Fetch) -> Result<String, String> + Send + Sync>;
pub type LoadFn = Box<dyn Fn() -> Value + Send + Sync>;
pub type SaveFn = Box<dyn Fn(Value) + Send + Sync>;
pub type LogFn = Box<dyn Fn(&str, &str) + Send + Sync>;
pub type SwapFn = Box<dyn Fn() + Send + Sync>;

/// What a HUD gives its link (the Python `EngineLink(...)` arguments).
pub struct Options {
    pub source: String,
    pub game: String,
    pub snapshot: SnapshotFn,
    pub apply_global: ApplyGlobalFn,
    pub load: LoadFn,
    pub save: SaveFn,
    /// `log(message, level)`; None: nothing logged.
    pub log: Option<LogFn>,
    pub follow: bool,
    pub swap: Option<SwapFn>,
}

impl Options {
    /// The usual options: follow on, no swap, no log.
    pub fn new(source: &str, game: &str, snapshot: SnapshotFn, apply_global: ApplyGlobalFn, load: LoadFn, save: SaveFn) -> Options {
        Options { source: source.into(), game: game.into(), snapshot, apply_global, load, save, log: None, follow: true, swap: None }
    }
    /// Logs to a part's log (`scc_core::log::get("eafchud")`).
    pub fn log_to(mut self, log: Arc<scc_core::log::Log>) -> Options {
        self.log = Some(Box::new(move |m: &str, level: &str| {
            log.log(m, level);
        }));
        self
    }
}

/// `_global_key(g)`: what of Global a HUD takes in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlobalKey {
    pub left: Vec<String>,
    pub right: Vec<String>,
    pub rest: Vec<String>,
}

const TEAM_KEYS: [&str; 5] = ["name", "short", "logo", "color", "score"];

fn side<'a>(g: &'a Value, s: &str) -> &'a Value {
    static EMPTY: OnceLock<Value> = OnceLock::new();
    let e = EMPTY.get_or_init(|| Value::Object(Map::new()));
    match g.get(s) {
        Some(v) if truthy(v) => v,
        _ => e,
    }
}

/// `_global_key(g)`.
pub fn global_key(g: &Value) -> GlobalKey {
    let team = |s: &str| TEAM_KEYS.iter().map(|k| or_str(side(g, s).get(*k))).collect::<Vec<_>>();
    let photos = |s: &str| {
        let list: Vec<Value> = side(g, s)
            .get("players")
            .and_then(Value::as_array)
            .map(|ps| {
                ps.iter()
                    .filter(|p| p.is_object())
                    .map(|p| json!([p.get("ign").cloned().unwrap_or(Value::Null), p.get("photo").cloned().unwrap_or(Value::Null)]))
                    .collect()
            })
            .unwrap_or_default();
        dumps(&Value::Array(list))
    };
    let sponsors: Vec<Value> = g
        .get("sponsors")
        .and_then(Value::as_array)
        .map(|ss| {
            ss.iter()
                .filter(|sp| sp.is_object())
                .map(|sp| json!([sp.get("logo").cloned().unwrap_or(Value::Null), sp.get("secs").cloned().unwrap_or(Value::Null)]))
                .collect()
        })
        .unwrap_or_default();
    GlobalKey {
        left: team("left"),
        right: team("right"),
        rest: vec![
            or_str(g.get("tournament_logo")),
            or_str(g.get("tournament_logo_wide")),
            dumps(&Value::Array(sponsors)),
            or_str(g.get("best_of")),
            photos("left"),
            photos("right"),
        ],
    }
}

/// `_swapped(old, new)`: the two teams changed places (the engine's Swap sides).
pub fn swapped(old: &GlobalKey, new: &GlobalKey) -> bool {
    old.left != old.right
        && new.left == old.right
        && new.right == old.left
        && old.left[..2].iter().any(|s| !s.is_empty())
        && old.right[..2].iter().any(|s| !s.is_empty())
}

/// `_scores_only(series)`: each side's score and the best of, never the
/// HUD's team names, short names or colours (Global has those).
pub fn scores_only(series: &Value) -> Value {
    let mut out = Map::new();
    for s in ["left", "right"] {
        if let Some(t) = series.get(s).filter(|t| t.is_object()) {
            match t.get("score") {
                None | Some(Value::Null) => {}
                Some(Value::String(x)) if x.is_empty() => {}
                Some(score) => {
                    out.insert(s.into(), json!({"score": score}));
                }
            }
        }
    }
    if let Some(b) = series.get("best_of").filter(|b| truthy(b)) {
        out.insert("best_of".into(), b.clone());
    }
    Value::Object(out)
}

/// `for_hud(g)`: each team's name is its overlay name (the Teams tab's
/// "Overlay name"), its full name kept as "full_name".
pub fn for_hud(g: &Value) -> Value {
    let Some(obj) = g.as_object() else { return g.clone() };
    let mut out = obj.clone();
    for s in ["left", "right"] {
        if let Some(t) = obj.get(s).and_then(Value::as_object) {
            if t.get("overlay").map(truthy).unwrap_or(false) {
                let mut nt = t.clone();
                let full = t.get("full_name").filter(|v| truthy(v)).or_else(|| t.get("name").filter(|v| truthy(v))).cloned();
                nt.insert("full_name".into(), full.unwrap_or(json!("")));
                nt.insert("name".into(), t["overlay"].clone());
                out.insert(s.into(), Value::Object(nt));
            }
        }
    }
    Value::Object(out)
}

#[derive(Default)]
struct St {
    url: String,
    name: String,
    connected: bool,
    engine_id: String,
    key: String,
    hud_id: String,
    run_id: String,
    looked_at: f64,
    ok: bool,
    error: String,
    sent_at: f64,
    found: Vec<Value>,
    scanning: bool,
    engine_global: Value,
    last_body: Option<Value>,
    followed: Option<GlobalKey>,
    followed_at: f64,
    following: bool,
    /// The HUD's own sides are being swapped right now (see [`SwapHold`]) ...
    swapping: u32,
    /// ... and how many times they have been.
    swaps: u64,
    follow_error: String,
    warning: String,
    key_needed: bool,
}

/// The link from a HUD to its GFX Engine (`EngineLink`).
pub struct EngineLink {
    pub source: String,
    pub game: String,
    follow: bool,
    snapshot: SnapshotFn,
    apply_global: ApplyGlobalFn,
    save: SaveFn,
    log_fn: Option<LogFn>,
    swap: Option<SwapFn>,
    st: Mutex<St>,
    wake: Event,
    stopped: Event,
    every: Mutex<Box<dyn Fn() -> f64 + Send + Sync>>,
}

/// The HUD's sides are being swapped, here and on the engine: until it's
/// dropped, the engine's Global teams aren't followed (an answer from before
/// the swap would undo it, and one from after it would swap twice).
pub struct SwapHold(Arc<EngineLink>);

impl Drop for SwapHold {
    fn drop(&mut self) {
        let mut s = self.0.st.lock();
        s.swapping -= 1;
        s.swaps += 1;
    }
}

impl EngineLink {
    /// Held from before the HUD's own sides change until the engine's have
    /// too (its Swap sides button).
    pub fn hold_for_swap(self: &Arc<Self>) -> SwapHold {
        self.st.lock().swapping += 1;
        SwapHold(self.clone())
    }

    /// Where the swaps are now: Global read after this is only good while
    /// [`EngineLink::unswapped_since`] it.
    pub fn swap_mark(&self) -> u64 {
        self.st.lock().swaps
    }

    pub fn unswapped_since(&self, mark: u64) -> bool {
        let s = self.st.lock();
        s.swapping == 0 && s.swaps == mark
    }

    /// Makes the link (loading where it was connected) and starts its thread.
    pub fn start(o: Options) -> Arc<EngineLink> {
        let link = Arc::new(Self::new(o));
        let l2 = link.clone();
        std::thread::Builder::new().name("engine-link".into()).spawn(move || scc_core::guard::keep("The GFX Engine link", |m| l2.log(&m, "error"), || l2.clone().run())).expect("thread");
        link
    }

    /// The link without its sending thread (tests).
    pub fn new(o: Options) -> EngineLink {
        let saved = (o.load)();
        let saved = if saved.is_object() { saved } else { json!({}) };
        let g = |k: &str| or_str(saved.get(k));
        let url = g("url");
        let same_pc = saved.get("hud_pc").and_then(Value::as_str) == Some(netpeers::hostname().as_str());
        let saved_hud_id = saved.get("hud_id").cloned().unwrap_or(Value::Null);
        let mut hud_id = if same_pc { or_str(saved.get("hud_id")) } else { String::new() };
        if hud_id.is_empty() {
            hud_id = new_hex(16);
        }
        let st = St {
            connected: truthy(saved.get("connected").unwrap_or(&Value::Null)) && !url.is_empty(),
            url,
            name: g("name"),
            engine_id: g("engine_id"),
            key: g("key"),
            hud_id: hud_id.clone(),
            run_id: new_hex(12),
            engine_global: Value::Null,
            ..Default::default()
        };
        let link = EngineLink {
            source: o.source,
            game: o.game,
            follow: o.follow,
            snapshot: o.snapshot,
            apply_global: o.apply_global,
            save: o.save,
            log_fn: o.log,
            swap: o.swap,
            st: Mutex::new(st),
            wake: Event::default(),
            stopped: Event::default(),
            every: Mutex::new(Box::new(|| 1.0)),
        };
        if Value::String(hud_id) != saved_hud_id {
            link.remember();
        }
        link
    }

    fn log(&self, msg: &str, level: &str) {
        if let Some(f) = &self.log_fn {
            f(msg, level);
        }
    }

    /// Seconds between sends (a HUD can send more often while its game is live).
    pub fn set_every(&self, secs: f64) {
        *self.every.lock() = Box::new(move || secs);
    }

    /// `every` as a function (asked before each wait).
    pub fn set_every_fn(&self, f: impl Fn() -> f64 + Send + Sync + 'static) {
        *self.every.lock() = Box::new(f);
    }

    // --- what the control panel shows ------------------------------------------------

    pub fn status(&self) -> Value {
        let s = self.st.lock();
        let age = if s.sent_at != 0.0 { json!(((now() - s.sent_at) * 10.0).round() / 10.0) } else { Value::Null };
        json!({"url": s.url, "name": s.name, "connected": s.connected, "ok": s.ok, "error": s.error,
               "age": age, "found": s.found, "scanning": s.scanning, "source": self.source,
               "engine_id": s.engine_id, "follow": self.follow, "warning": s.warning,
               "key_needed": s.key_needed, "has_key": !s.key.is_empty()})
    }

    /// The engine's address now ("" when none).
    pub fn url(&self) -> String {
        self.st.lock().url.clone()
    }
    pub fn name(&self) -> String {
        self.st.lock().name.clone()
    }
    pub fn connected(&self) -> bool {
        self.st.lock().connected
    }
    pub fn engine_id(&self) -> String {
        self.st.lock().engine_id.clone()
    }
    /// The pairing key the engine gave this HUD (`link.key`), for a HUD's own
    /// posts to engine routes that need it.
    pub fn key(&self) -> String {
        self.st.lock().key.clone()
    }
    pub fn hud_id(&self) -> String {
        self.st.lock().hud_id.clone()
    }
    /// The engine's Global configuration from its last reply (Null before one).
    pub fn engine_global(&self) -> Value {
        self.st.lock().engine_global.clone()
    }
    /// The last send got through.
    pub fn ok(&self) -> bool {
        self.st.lock().ok
    }

    fn remember_value(s: &St) -> Value {
        json!({"url": s.url, "name": s.name, "connected": s.connected, "engine_id": s.engine_id,
               "hud_id": s.hud_id, "hud_pc": netpeers::hostname(), "key": s.key})
    }

    fn remember(&self) {
        let v = Self::remember_value(&self.st.lock());
        (self.save)(v);
    }

    // --- staying with the engine it's paired with ----------------------------------------

    fn adopt(&self, engine_id: &str, name: &str) {
        let changed = {
            let mut s = self.st.lock();
            let mut changed = false;
            if !engine_id.is_empty() && s.engine_id.is_empty() {
                s.engine_id = engine_id.into();
                changed = true;
            }
            if !name.is_empty() && name != s.name {
                s.name = name.into();
                changed = true;
            }
            changed
        };
        if changed {
            self.remember();
        }
    }

    /// Looks for the paired engine at another address; moves there if it's
    /// found. Not more than every 30 seconds (unless `force`).
    fn find_engine(&self, force: bool) -> bool {
        {
            let mut s = self.st.lock();
            if s.engine_id.is_empty() || (!force && now() - s.looked_at < 30.0) {
                return false;
            }
            s.looked_at = now();
        }
        let found = scan(PORT);
        let (eid, url, name) = {
            let s = self.st.lock();
            (s.engine_id.clone(), s.url.clone(), s.name.clone())
        };
        for e in found {
            let u = or_str(e.get("url"));
            if or_str(e.get("id")) == eid && u != url {
                self.log(&format!("The GFX Engine {} is at {} now (was {})", name, u, url), "info");
                {
                    let mut s = self.st.lock();
                    s.url = u;
                    let n = or_str(e.get("name"));
                    if !n.is_empty() {
                        s.name = n;
                    }
                    s.last_body = None;
                }
                self.remember();
                return true;
            }
        }
        false
    }

    fn paired_error(&self, reply: &Value) -> LinkError {
        let code = or_str(reply.get("code"));
        let mut s = self.st.lock();
        let name_or = |d: &str| if s.name.is_empty() { d.to_string() } else { s.name.clone() };
        if code == "key_needed" {
            let msg = format!(
                "{} asks for its pairing code ({}on the engine's PC: Outputs > Network)",
                name_or("The GFX Engine"),
                if s.key.is_empty() { "" } else { "that one is wrong; " }
            );
            s.key_needed = true;
            return LinkError::Paired { msg, code };
        }
        if code == "wrong_engine" {
            let msg = format!(
                "The GFX Engine at {} isn't {} (another engine has that address now). Looking for {} on the network; or connect again to choose.",
                s.url,
                name_or("the one this HUD connected to"),
                name_or("it")
            );
            return LinkError::Paired { msg, code };
        }
        let err = or_str(reply.get("error"));
        LinkError::Paired { msg: if err.is_empty() { "The GFX Engine turned this HUD away".into() } else { err }, code }
    }

    fn reply_error(&self, reply: &Value) -> Option<LinkError> {
        if !truthy(reply.get("error").unwrap_or(&Value::Null)) {
            return None;
        }
        Some(if truthy(reply.get("code").unwrap_or(&Value::Null)) {
            self.paired_error(reply)
        } else {
            LinkError::Value(py_str(&reply["error"]))
        })
    }

    // --- actions ---------------------------------------------------------------------

    pub fn do_scan(&self) -> Vec<Value> {
        self.st.lock().scanning = true;
        let found = scan(PORT);
        let mut s = self.st.lock();
        s.found = found.clone();
        s.scanning = false;
        found
    }

    /// The engine's pairing code, typed in on the HUD's control panel.
    pub fn set_key(&self, key: &Value) -> Value {
        {
            let mut s = self.st.lock();
            s.key = digits(key);
            s.key_needed = false;
            s.error.clear();
            s.last_body = None;
        }
        self.remember();
        self.wake.set();
        self.status()
    }

    pub fn connect(&self, url: &str, key: Option<&Value>) -> Result<Value, LinkError> {
        let url = normalise(url)?;
        if let Some(k) = key.filter(|k| !k.is_null()) {
            self.st.lock().key = digits(k);
        }
        let Some(info) = hello(&url, 4.0) else {
            return Err(LinkError::Value(format!(
                "No GFX Engine answered at {}. Is it running, with 'Let other PCs use this engine' on?",
                url
            )));
        };
        let name = {
            let mut s = self.st.lock();
            let n = or_str(info.get("name"));
            s.name = if n.is_empty() { url.clone() } else { n };
            s.url = url.clone();
            s.connected = true;
            s.engine_id = or_str(info.get("id"));
            s.error.clear();
            s.last_body = None;
            s.looked_at = 0.0;
            s.followed = None;
            s.name.clone()
        };
        self.remember();
        self.log(&format!("Connected to the GFX Engine {} ({})", name, url), "info");
        self.wake.set();
        Ok(self.status())
    }

    fn check_protocol(&self, theirs: &Value) {
        let theirs = match theirs {
            Value::Number(_) | Value::String(_) | Value::Bool(_) => {
                if !truthy(theirs) {
                    0
                } else {
                    match theirs {
                        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
                        _ => scc_core::util::int(theirs, 0),
                    }
                }
            }
            _ => 0,
        };
        let msg = {
            let mut s = self.st.lock();
            let warning = if theirs == PROTOCOL {
                String::new()
            } else {
                format!(
                    "{} runs {} SCC Broadcast Engine than this PC (link version {}, here {}): update both PCs to the same version",
                    s.name,
                    if theirs < PROTOCOL { "an older" } else { "a newer" },
                    theirs,
                    PROTOCOL
                )
            };
            if warning != s.warning {
                s.warning = warning.clone();
                warning
            } else {
                String::new()
            }
        };
        if !msg.is_empty() {
            self.log(&msg, "warn");
        }
    }

    pub fn disconnect(&self) -> Value {
        {
            let mut s = self.st.lock();
            s.connected = false;
            s.ok = false;
        }
        self.remember();
        self.log("Disconnected from the GFX Engine", "info");
        self.status()
    }

    fn fetch(u: &str) -> Result<Vec<u8>, String> {
        http_get(u, 10.0).map_err(|e| e.to_string())
    }

    /// Takes the engine's teams (names, short names, logos) into the HUD.
    pub fn use_global(&self) -> Result<Value, LinkError> {
        self.take_in(None).map(|r| r.unwrap_or(Value::Null))
    }

    /// [`EngineLink::use_global`]; None when the sides were swapped since
    /// `mark` (what was read is from before that).
    fn take_in(&self, mark: Option<u64>) -> Result<Option<Value>, LinkError> {
        if self.st.lock().url.is_empty() {
            return Err(LinkError::Value("Connect to a GFX Engine first".into()));
        }
        let mut reply = self.get_global()?;
        if or_str(reply.get("code")) == "wrong_engine" && self.find_engine(true) {
            reply = self.get_global()?;
        }
        if let Some(e) = self.reply_error(&reply) {
            return Err(e);
        }
        let rid = or_str(reply.get("id"));
        let eid = self.engine_id();
        if !eid.is_empty() && !rid.is_empty() && rid != eid {
            return Err(self.paired_error(&json!({"code": "wrong_engine"})));
        }
        self.adopt(&rid, "");
        let g = for_hud(reply.get("global").filter(|v| truthy(v)).unwrap_or(&json!({})));
        if mark.is_some_and(|m| !self.unswapped_since(m)) {
            return Ok(None);
        }
        let summary = (self.apply_global)(&g, &Self::fetch).map_err(LinkError::Value)?;
        let name = self.name();
        self.log(&format!("Took the global configuration from {}: {}", name, summary), "info");
        self.st.lock().last_body = None;
        self.wake.set();
        Ok(Some(json!({"summary": summary, "global": g})))
    }

    fn get_global(&self) -> Result<Value, LinkError> {
        let (url, eid) = {
            let s = self.st.lock();
            (s.url.clone(), s.engine_id.clone())
        };
        let url = format!("{}/api/global{}", url, if eid.is_empty() { String::new() } else { format!("?engine={}", eid) });
        match http_get(&url, 5.0) {
            Ok(body) => loads(&body).map_err(|e| LinkError::Value(format!("Couldn't reach the GFX Engine: {}", e.reason()))),
            Err(e @ NetErr::Http { .. }) => {
                let NetErr::Http { body, .. } = &e else { unreachable!() };
                let reply = parse_json(body).unwrap_or(json!({}));
                if truthy(reply.get("error").unwrap_or(&Value::Null)) {
                    return Ok(reply);
                }
                Err(LinkError::Value(format!("Couldn't reach the GFX Engine: {}", e)))
            }
            Err(e) => Err(LinkError::Value(format!("Couldn't reach the GFX Engine: {}", e.reason()))),
        }
    }

    /// The HUD's sides were swapped (its Swap sides button): the engine's
    /// Global teams swap too. Quietly does nothing when not connected.
    pub fn swap_global(self: &Arc<Self>) -> bool {
        let _hold = self.hold_for_swap();
        let (connected, url, eid, key, name) = {
            let s = self.st.lock();
            (s.connected, s.url.clone(), s.engine_id.clone(), s.key.clone(), s.name.clone())
        };
        if !(connected && !url.is_empty()) {
            return false;
        }
        let r = (|| -> Result<(), LinkError> {
            let reply = self.get_global()?;
            let g = reply.get("global").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
            if truthy(reply.get("error").unwrap_or(&Value::Null)) || !truthy(&g) {
                let e = or_str(reply.get("error"));
                return Err(LinkError::Value(if e.is_empty() { "no Global configuration".into() } else { e }));
            }
            let pick = |s: &str, keys: &[&str]| {
                let t = side(&g, s);
                let mut m = Map::new();
                for k in keys {
                    if let Some(v) = t.get(*k) {
                        m.insert((*k).into(), v.clone());
                    }
                }
                m
            };
            let left = pick("left", &TEAM_KEYS);
            let right = pick("right", &TEAM_KEYS);
            let mut posted = json!({"left": right, "right": left});
            for (to, from) in [("left", "right"), ("right", "left")] {
                if let Some(v) = side(&g, from).get("game") {
                    posted[to]["game"] = v.clone(); // (the team's game goes with it)
                }
            }
            let done = http_post(&format!("{}/api/global", url), &json!({"global": posted, "engine": eid}), 5.0, &key)
                .map_err(LinkError::Net)?;
            // (turned away, e.g. without its pairing code: nothing was swapped there)
            if let Some(e) = self.reply_error(&done) {
                return Err(e);
            }
            let extra = |s: &str| {
                let mut m = Map::new();
                let t = side(&g, s);
                m.insert("players".into(), t.get("players").filter(|v| truthy(v)).cloned().unwrap_or(json!([])));
                for (k, v) in pick(s, &["overlay", "color2"]) {
                    m.insert(k, v);
                }
                m
            };
            let (rl, rr) = (extra("left"), extra("right"));
            let merged = |base: &Value, a: &Map<String, Value>, b: &Map<String, Value>| {
                let mut m = base.as_object().cloned().unwrap_or_default();
                for (k, v) in a.iter().chain(b.iter()) {
                    m.insert(k.clone(), v.clone());
                }
                Value::Object(m)
            };
            let mut sw = g.as_object().cloned().unwrap_or_default();
            sw.insert("left".into(), merged(side(&g, "left"), &right, &rr));
            sw.insert("right".into(), merged(side(&g, "right"), &left, &rl));
            {
                let mut s = self.st.lock();
                s.followed = Some(global_key(&for_hud(&Value::Object(sw))));
                s.followed_at = now();
            }
            self.log(&format!("Swapped the sides in {}'s Global configuration too", name), "info");
            self.st.lock().last_body = None;
            self.wake.set();
            Ok(())
        })();
        match r {
            Ok(()) => true,
            Err(e) => {
                self.log(&format!("Couldn't swap the sides on the GFX Engine: {}", e.reason()), "warn");
                false
            }
        }
    }

    // --- following the engine's Global teams -------------------------------------------

    fn check_follow(self: &Arc<Self>, g: &Value, mine: &Value, mark: u64) {
        if !self.follow || !g.is_object() || self.st.lock().following || !self.unswapped_since(mark) {
            return;
        }
        let g = for_hud(g);
        let key = global_key(&g);
        let names: Vec<String> = ["left", "right"].iter().map(|s| or_str(side(&g, s).get("name"))).collect();
        let have: Vec<Option<String>> = ["left", "right"]
            .iter()
            .map(|s| mine.get(*s).filter(|t| t.is_object()).map(|t| or_str(t.get("name"))))
            .collect();
        let drifted = names.iter().zip(&have).any(|(n, h)| !n.is_empty() && h.as_ref().map(|h| h != n).unwrap_or(false));
        let sw = {
            let mut s = self.st.lock();
            if s.followed.as_ref() == Some(&key) && !(drifted && now() - s.followed_at > RECHECK) {
                return;
            }
            let sw = match &s.followed {
                Some(old) if self.swap.is_some() && *old != key => {
                    swapped(old, &key) && have[0].as_deref() == Some(old.left[0].as_str())
                }
                _ => false,
            };
            s.following = true;
            sw
        };
        let me = self.clone();
        std::thread::Builder::new()
            .name("follow-global".into())
            .spawn(move || me.take_global(key, sw, mark))
            .expect("thread");
    }

    fn take_global(&self, key: GlobalKey, sw: bool, mark: u64) {
        if sw && self.unswapped_since(mark) {
            if let Some(f) = &self.swap {
                f();
            }
            self.log(&format!("{} swapped the sides: swapped them here too", self.name()), "info");
        }
        match self.take_in(Some(mark)) {
            Ok(_) => self.st.lock().follow_error.clear(),
            Err(e) => {
                let msg = e.to_string();
                let log_it = self.st.lock().follow_error != msg;
                if log_it {
                    self.log(&format!("Couldn't take {}'s Global teams in: {}", self.name(), msg), "warn");
                }
                self.st.lock().follow_error = msg;
            }
        }
        let mut s = self.st.lock();
        s.following = false;
        if s.swapping == 0 && s.swaps == mark {
            s.followed = Some(key);
            s.followed_at = now();
        }
    }

    /// The engine's rosters for the two teams, with which of the HUD's
    /// players are linked ("Save IGN to player"). `link` = {"side", "player",
    /// "ign"} saves one first.
    pub fn roster(&self, link: Option<Value>) -> Result<Value, LinkError> {
        let (url, connected, eid, key, name) = {
            let s = self.st.lock();
            (s.url.clone(), s.connected, s.engine_id.clone(), s.key.clone(), s.name.clone())
        };
        if url.is_empty() || !connected {
            return Err(LinkError::Value("Connect to a GFX Engine first".into()));
        }
        let snap = (self.snapshot)().unwrap_or(json!({}));
        let fields = snap.get("fields").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
        let mut body = json!({"game": self.game, "fields": fields, "engine": eid});
        let reply = match &link {
            Some(l) => {
                if let (Some(b), Some(lo)) = (body.as_object_mut(), l.as_object()) {
                    for (k, v) in lo {
                        b.insert(k.clone(), v.clone());
                    }
                }
                let r = http_post(&format!("{}/api/roster/link", url), &body, 5.0, &key);
                if let Ok(r) = &r {
                    if !truthy(r.get("error").unwrap_or(&Value::Null)) {
                        self.log(&format!("Saved {} as a player's in-game ID on {}", py_str(&l["ign"]), name), "info");
                    }
                }
                r
            }
            None => http_post(&format!("{}/api/roster/links", url), &body, 5.0, &key),
        }
        .map_err(|e| LinkError::Value(format!("Couldn't reach the GFX Engine: {}", e.reason())))?;
        if let Some(e) = self.reply_error(&reply) {
            return Err(e);
        }
        Ok(reply)
    }

    /// Sends at once (the HUD changed).
    pub fn send_now(&self) {
        self.wake.set();
    }

    pub fn stop(&self) {
        self.stopped.set();
        self.wake.set();
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.is_set()
    }

    // --- sending -------------------------------------------------------------------------

    fn run(self: Arc<Self>) {
        while !self.stopped.is_set() {
            let every = (self.every.lock())();
            self.wake.wait(every.max(0.1));
            self.wake.clear();
            if self.stopped.is_set() {
                break;
            }
            self.step();
        }
    }

    /// One turn of the sending loop (`_run`'s body).
    fn step(self: &Arc<Self>) {
        let (connected, url) = {
            let s = self.st.lock();
            (s.connected, s.url.clone())
        };
        if !connected || url.is_empty() {
            return;
        }
        let mark = self.swap_mark(); // (before the HUD's teams are read)
        let snap = match (self.snapshot)() {
            Ok(s) => s,
            Err(e) => {
                self.st.lock().error = format!("Couldn't read the HUD: {}", e);
                return;
            }
        };
        let mine = snap.get("series").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
        let (body, key, last_same) = {
            let s = self.st.lock();
            let mut body = json!({"source": self.source, "game": self.game,
                                  "fields": snap.get("fields").filter(|v| truthy(v)).cloned().unwrap_or(json!({})),
                                  "series": scores_only(&mine), "hud": snap.get("hud").cloned().unwrap_or(Value::Null),
                                  "engine": s.engine_id, "hud_id": s.hud_id, "run": s.run_id, "protocol": PROTOCOL});
            if let Some(gf) = snap.get("gameflow") {
                body["gameflow"] = gf.clone();
            }
            // (the last game that ended: the engine keeps its stats)
            if let Some(end) = snap.get("game_end").filter(|v| truthy(v)) {
                body["game_end"] = end.clone();
            }
            if let Some(mb) = snap.get("map_bans").filter(|v| truthy(v)) {
                body["map_bans"] = mb.clone();
            }
            let same = s.last_body.as_ref() == Some(&body) && now() - s.sent_at < 4.0;
            (body, s.key.clone(), same)
        };
        if last_same {
            return;
        }
        let r = (|| -> Result<(), LinkError> {
            let reply = http_post(&format!("{}/api/ingest", url), &body, 3.0, &key).map_err(LinkError::Net)?;
            if let Some(e) = self.reply_error(&reply) {
                return Err(e);
            }
            let rid = or_str(reply.get("id"));
            let eid = self.engine_id();
            if !eid.is_empty() && !rid.is_empty() && rid != eid {
                return Err(self.paired_error(&json!({"code": "wrong_engine"})));
            }
            self.adopt(&rid, &or_str(reply.get("name")));
            self.st.lock().key_needed = false;
            self.check_protocol(reply.get("protocol").unwrap_or(&json!(0)));
            let g = reply.get("global").cloned().unwrap_or(Value::Null);
            self.st.lock().engine_global = g.clone();
            self.check_follow(&g, &mine, mark);
            let (was_ok, name) = {
                let s = self.st.lock();
                (s.ok, s.name.clone())
            };
            if !was_ok {
                self.log(&format!("Sending to the GFX Engine {}", name), "info");
            }
            let mut s = self.st.lock();
            s.ok = true;
            s.error.clear();
            s.sent_at = now();
            s.last_body = Some(body.clone());
            Ok(())
        })();
        if let Err(e) = r {
            let msg = e.reason();
            let (log_it, name) = {
                let mut s = self.st.lock();
                let log_it = s.ok || msg != s.error;
                s.ok = false;
                s.error = msg.clone();
                (log_it, s.name.clone())
            };
            if log_it {
                self.log(&format!("Couldn't send to the GFX Engine {}: {}", name, msg), "warn");
            }
            if !matches!(e.code(), "taken" | "key_needed") && self.find_engine(false) {
                return; // (found it at its new address: sends there next time round)
            }
            self.stopped.wait(2.0);
        }
    }

    // --- the HUD's web server ------------------------------------------------------------

    /// The HUD's routes for this: a JSON reply (or the error, a 400), or None
    /// when `path` isn't one.
    ///
    /// ```text
    /// GET  /api/engine            status
    /// POST /api/engine/scan       find engines (takes a few seconds)
    /// POST /api/engine/connect    {"url", "key"?}
    /// POST /api/engine/key        {"key"}: the engine's pairing code
    /// POST /api/engine/disconnect
    /// POST /api/engine/use-global
    /// POST /api/engine/roster     the teams' rosters, and who's linked
    /// POST /api/engine/link       {"side", "player", "ign"}: Save IGN to player
    /// ```
    pub fn handle(&self, method: &str, path: &str, body: &Value) -> Option<Result<Value, LinkError>> {
        if !path.starts_with("/api/engine") {
            return None;
        }
        if method == "GET" && path == "/api/engine" {
            return Some(Ok(self.status()));
        }
        if method != "POST" {
            return None;
        }
        let empty = json!({});
        let b = if body.is_object() { body } else { &empty };
        Some(match path {
            "/api/engine/scan" => {
                self.do_scan();
                Ok(self.status())
            }
            "/api/engine/connect" => {
                let url = match b.get("url") {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(s)) => s.clone(),
                    Some(other) => py_str(other),
                };
                self.connect(&url, b.get("key"))
            }
            "/api/engine/key" => Ok(self.set_key(b.get("key").unwrap_or(&Value::Null))),
            "/api/engine/disconnect" => Ok(self.disconnect()),
            "/api/engine/use-global" => self.use_global(),
            "/api/engine/roster" => self.roster(None),
            "/api/engine/link" => {
                let g = |k: &str| b.get(k).cloned().unwrap_or(Value::Null);
                self.roster(Some(json!({"side": g("side"), "player": g("player"), "ign": g("ign")})))
            }
            _ => return None,
        })
    }
}

// --- logos ---------------------------------------------------------------------------

fn sha1_hex(b: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    let d = Sha1::digest(b);
    d.iter().map(|x| format!("{:02x}", x)).collect()
}

/// The engine's 1:1 and wide tournament logos downloaded into `folder` (as
/// engine-tournament-<hash>.<ext> and engine-tournament-wide-<hash>.<ext>).
/// `applied`: what was last taken ({url key: url}), changed here; `have`: the
/// HUD's own {"tournament_logo", "tournament_logo_wide"}. Returns {key:
/// "logos/<file>"} for those that changed.
pub fn take_tournament_logos(
    g: &Value,
    fetch: &Fetch,
    folder: &Path,
    applied: &mut Map<String, Value>,
    have: &Value,
    force: bool,
    log: Option<SaveLog>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, ukey, base) in [
        ("tournament_logo", "tournament_logo_url", "engine-tournament"),
        ("tournament_logo_wide", "tournament_logo_wide_url", "engine-tournament-wide"),
    ] {
        let url = or_str(g.get(ukey));
        if url.is_empty() || !(force || Some(&Value::String(url.clone())) != applied.get(ukey)) {
            continue;
        }
        let r = fetch(&url).and_then(|blob| {
            let name = save_logo_bytes(folder, &format!("{}-{}", base, &sha1_hex(&blob)[..6]), &blob).map_err(|e| py_oserror(&e))?;
            Ok(format!("logos/{}", name))
        });
        match r {
            Ok(rel) => {
                applied.insert(ukey.into(), Value::String(url));
                if Some(rel.as_str()) != have.get(key).and_then(Value::as_str) {
                    out.insert(key.into(), Value::String(rel));
                }
            }
            Err(e) => {
                if let Some(l) = log {
                    l(
                        &format!(
                            "Couldn't fetch the tournament logo{} from the GFX Engine: {}",
                            if key.contains("wide") { " (wide)" } else { "" },
                            e
                        ),
                        "warn",
                    );
                }
            }
        }
    }
    out
}

/// The tournament logo a HUD graphic shows: kind "wide" is the wide logo
/// (the 1:1 one if there's none), anything else the 1:1 one.
pub fn tournament_logo_of(have: &Value, kind: &str) -> String {
    let wide = if kind == "wide" { or_str(have.get("tournament_logo_wide")) } else { String::new() };
    if !wide.is_empty() {
        return wide;
    }
    or_str(have.get("tournament_logo"))
}

/// The engine's tournament logo picture a HUD shows (an older engine has no
/// wide one: its 1:1 one).
pub fn tournament_logo_url(g: &Value, kind: &str) -> String {
    if kind == "wide" {
        let w = or_str(g.get("tournament_logo_wide_url"));
        if !w.is_empty() {
            return w;
        }
    }
    or_str(g.get("tournament_logo_url"))
}

fn splitext_base(url: &str) -> String {
    let path = url.split('?').next().unwrap_or("");
    let path = scc_core::util::unquote(path);
    let base = path.rsplit(['/', '\\']).next().unwrap_or("").to_string();
    // os.path.splitext: the last dot, unless the name is all leading dots before it
    match base.rfind('.') {
        Some(i) if base[..i].chars().any(|c| c != '.') => base[..i].to_string(),
        _ => base,
    }
}

/// The engine's sponsors (`g["sponsors"]`) downloaded into `folder`: their
/// paths (prefix + file name), in order, and the seconds each shows (the
/// first one's). `colour` gets those the engine says keep their own colours.
pub fn save_sponsors(
    g: &Value,
    fetch: &Fetch,
    folder: &Path,
    prefix: &str,
    log: Option<SaveLog>,
    mut colour: Option<&mut Vec<String>>,
) -> (Vec<String>, Value) {
    let mut paths = Vec::new();
    let sponsors: Vec<&Value> = g
        .get("sponsors")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|sp| truthy(sp.get("logo_url").unwrap_or(&Value::Null))).collect())
        .unwrap_or_default();
    for (i, sp) in sponsors.iter().enumerate() {
        let url = py_str(&sp["logo_url"]);
        let base = splitext_base(&url);
        match fetch(&url).and_then(|b| save_logo_bytes(folder, &format!("engine-{}-{}", i + 1, base), &b).map_err(|e| py_oserror(&e))) {
            Ok(name) => {
                paths.push(format!("{}{}", prefix, name));
                if let Some(c) = colour.as_deref_mut() {
                    if sp.get("white") == Some(&Value::Bool(false)) {
                        c.push(paths.last().unwrap().clone());
                    }
                }
            }
            Err(e) => {
                if let Some(l) = log {
                    l(&format!("Couldn't fetch the sponsor {} from the GFX Engine: {}", base, e), "warn");
                }
            }
        }
    }
    let secs = sponsors.first().map(|sp| sp.get("secs").cloned().unwrap_or(Value::Null)).unwrap_or(Value::Null);
    (paths, secs)
}

/// Writes a downloaded logo into `folder` as <name>.<ext> (by its bytes) and
/// returns the file name.
pub fn save_logo_bytes(folder: &Path, name: &str, blob: &[u8]) -> std::io::Result<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let ext = if blob.starts_with(b"\xff\xd8\xff") {
        ".jpg"
    } else if blob.len() >= 12 && &blob[..4] == b"RIFF" && &blob[8..12] == b"WEBP" {
        ".webp"
    } else if blob.starts_with(b"GIF87a") || blob.starts_with(b"GIF89a") {
        ".gif"
    } else if blob[..blob.len().min(512)].windows(4).any(|w| w == b"<svg") {
        ".svg"
    } else {
        ".png"
    };
    let re = RE.get_or_init(|| Regex::new(r"[^A-Za-z0-9._-]+").unwrap());
    let base = re.replace_all(name, "_").trim_matches('_').to_string();
    let base = if base.is_empty() { "logo".to_string() } else { base };
    std::fs::create_dir_all(folder)?;
    let fname = format!("{}{}", base, ext);
    std::fs::write(folder.join(&fname), blob)?;
    Ok(fname)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_addresses() {
        assert_eq!(normalise("192.168.1.20").unwrap(), "http://192.168.1.20:8782");
        assert_eq!(normalise("pc:9000").unwrap(), "http://pc:9000");
        assert_eq!(normalise("http://pc:8782/control/").unwrap(), "http://pc:8782");
        assert_eq!(normalise("[fe80::1]").unwrap(), "http://[fe80::1]:8782");
        assert_eq!(normalise("  ").unwrap_err(), "Enter the engine's address");
    }

    #[test]
    fn scores_only_never_the_teams() {
        let s = json!({"left": {"name": "A", "score": 1}, "right": {"name": "B", "score": ""}, "best_of": 3});
        assert_eq!(scores_only(&s), json!({"left": {"score": 1}, "best_of": 3}));
        assert_eq!(scores_only(&json!({"left": {"score": 0}})), json!({"left": {"score": 0}}));
    }

    #[test]
    fn overlay_names() {
        let g = json!({"left": {"name": "The University of Mississippi", "overlay": "Ole Miss"}, "right": {"name": "B"}});
        let h = for_hud(&g);
        assert_eq!(h["left"]["name"], "Ole Miss");
        assert_eq!(h["left"]["full_name"], "The University of Mississippi");
        assert_eq!(for_hud(&h), h); // (twice changes nothing)
        assert_eq!(h["right"], json!({"name": "B"}));
    }

    #[test]
    fn swaps_are_seen() {
        let a = global_key(&json!({"left": {"name": "A"}, "right": {"name": "B"}}));
        let b = global_key(&json!({"left": {"name": "B"}, "right": {"name": "A"}}));
        assert!(swapped(&a, &b));
        assert!(!swapped(&a, &a));
    }

    #[test]
    fn logos_by_their_bytes() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(save_logo_bytes(d.path(), "engine-left-St. Clair!", b"\xff\xd8\xffxx").unwrap(), "engine-left-St._Clair.jpg");
        assert_eq!(save_logo_bytes(d.path(), "__", b"<svg></svg>").unwrap(), "logo.svg");
        let fetch = |u: &str| -> Result<Vec<u8>, String> {
            if u.contains("bad") {
                Err("HTTP Error 404: Not Found".into())
            } else {
                Ok(b"GIF89a...".to_vec())
            }
        };
        let g = json!({"sponsors": [{"logo_url": "http://e/assets/Big%20Co.png?x=1", "secs": 6, "white": false},
                                    {"logo_url": "http://e/bad.png"}, {"logo_url": ""}]});
        let mut colour = vec![];
        let (paths, secs) = save_sponsors(&g, &fetch, d.path(), "logos/", None, Some(&mut colour));
        assert_eq!(paths, vec!["logos/engine-1-Big_Co.gif"]);
        assert_eq!(colour, paths);
        assert_eq!(secs, json!(6));
        let mut applied = Map::new();
        let g = json!({"tournament_logo_url": "http://e/t.png"});
        let got = take_tournament_logos(&g, &fetch, d.path(), &mut applied, &json!({}), false, None);
        assert!(got["tournament_logo"].as_str().unwrap().starts_with("logos/engine-tournament-"));
        assert!(take_tournament_logos(&g, &fetch, d.path(), &mut applied, &json!({}), false, None).is_empty());
        assert_eq!(tournament_logo_of(&json!({"tournament_logo": "a"}), "wide"), "a");
        assert_eq!(tournament_logo_url(&json!({"tournament_logo_url": "u"}), "wide"), "u");
    }
}
