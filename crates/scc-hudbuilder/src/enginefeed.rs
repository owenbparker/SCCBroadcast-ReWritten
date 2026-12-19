//! Port of apps/hudbuilder/hudbuilder/enginefeed.py: game data from the SCC
//! GFX Engine (its tables: Global, and what each connected game HUD sends),
//! followed live from its /api/stream. Pictures in the tables are given the
//! engine's address (or the game HUD's), so the HUD's page can load them.

use crate::log;
use parking_lot::Mutex;
use regex::Regex;
use scc_shared::enginelink::{self, NetErr};
use serde_json::{json, Map, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub const DEFAULT_URL: &str = "http://127.0.0.1:8782";

fn media() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)\.(png|jpe?g|webp|gif|svg|webm|mp4|mov)(\?.*)?$").unwrap())
}

/// `normalise(url)`: "" -> the engine on this PC; "http://" and ":8782" added.
pub fn normalise(url: &str) -> Result<String, String> {
    let mut url = url.trim().trim_end_matches('/').to_string();
    if url.is_empty() {
        return Ok(DEFAULT_URL.into());
    }
    static SCHEME: OnceLock<Regex> = OnceLock::new();
    if !SCHEME.get_or_init(|| Regex::new(r"(?i)^https?://").unwrap()).is_match(&url) {
        url = format!("http://{}", url);
    }
    let (scheme, host, port) = split_url(&url)?;
    if port.is_none() {
        url = format!("{}://{}:8782", scheme, host.unwrap_or_else(|| "None".into()));
    }
    Ok(url)
}

/// `urlsplit(url)`: (scheme, hostname (lower case), port); a bad port is ValueError.
fn split_url(url: &str) -> Result<(String, Option<String>, Option<u16>), String> {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let netloc = rest.split(['/', '?', '#']).next().unwrap_or("");
    if netloc.contains('[') != netloc.contains(']') {
        return Err("Invalid IPv6 URL".into());
    }
    let hostport = netloc.rsplit_once('@').map(|(_, h)| h).unwrap_or(netloc);
    let (host, port) = if let Some(r) = hostport.strip_prefix('[') {
        let (h, after) = r.split_once(']').unwrap_or((r, ""));
        // (_check_bracketed_host: an IPv6 address, or a "v1.x" IPvFuture)
        if !h.starts_with('v') && h.split('%').next().unwrap_or("").parse::<std::net::Ipv6Addr>().is_err() {
            return Err(if h.parse::<std::net::Ipv4Addr>().is_ok() {
                "An IPv4 address cannot be in brackets".to_string()
            } else {
                format!("'{}' does not appear to be an IPv4 or IPv6 address", h)
            });
        }
        (h.to_string(), after.strip_prefix(':').map(str::to_string))
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p.to_string())),
            None => (hostport.to_string(), None),
        }
    };
    let port = match port.as_deref() {
        None | Some("") => None,
        Some(p) => {
            let n: i64 = p.parse().map_err(|_| format!("Port could not be cast to integer value as '{}'", p))?;
            if !(0..=65535).contains(&n) {
                return Err("Port out of range 0-65535".into());
            }
            Some(n as u16)
        }
    };
    let host = if host.is_empty() { None } else { Some(host.to_lowercase()) };
    Ok((scheme.to_lowercase(), host, port.filter(|p| *p != 0)))
}

/// `_absolute(value, base)`: a picture path in the engine (or a HUD) made a full address.
pub fn absolute(value: &Value, base: Option<&str>) -> Value {
    let (Some(base), Some(s)) = (base.filter(|b| !b.is_empty()), value.as_str()) else { return value.clone() };
    if s.is_empty() || !media().is_match(s) {
        return value.clone();
    }
    static ABS: OnceLock<Regex> = OnceLock::new();
    if ABS.get_or_init(|| Regex::new(r"(?i)^(https?:|data:|blob:|\{\{)").unwrap()).is_match(s) {
        return value.clone();
    }
    json!(format!("{}/{}", base, s.trim_start_matches('/')))
}

#[derive(Default)]
struct State {
    tables: Map<String, Value>,
    feeds: Map<String, Value>,
    engine: Map<String, Value>,
    error: String,
    connected: bool,
    url: String,
}

/// A small `threading.Event`.
#[derive(Default)]
struct Event {
    set: Mutex<bool>,
    cv: parking_lot::Condvar,
}

impl Event {
    fn set(&self) {
        *self.set.lock() = true;
        self.cv.notify_all();
    }
    fn clear(&self) {
        *self.set.lock() = false;
    }
    fn is_set(&self) -> bool {
        *self.set.lock()
    }
    fn wait(&self, secs: f64) -> bool {
        let mut s = self.set.lock();
        if !*s {
            self.cv.wait_for(&mut s, Duration::from_secs_f64(secs));
        }
        *s
    }
}

type UrlFn = Box<dyn Fn() -> String + Send + Sync>;
type ChangeFn = Box<dyn Fn() + Send + Sync>;

/// `EngineFeed(get_url, on_change)`.
pub struct EngineFeed {
    get_url: UrlFn,
    on_change: ChangeFn,
    st: Mutex<State>,
    stop: AtomicBool,
    kick: Event,
    stopped: Event,
    /// The open /api/stream (closed to reconnect at once).
    sock: Mutex<Option<TcpStream>>,
}

enum Lost {
    Http(u16),
    Net,
    Value(String),
}

impl EngineFeed {
    pub fn new(get_url: impl Fn() -> String + Send + Sync + 'static, on_change: impl Fn() + Send + Sync + 'static) -> Arc<EngineFeed> {
        Arc::new(EngineFeed {
            get_url: Box::new(get_url),
            on_change: Box::new(on_change),
            st: Mutex::new(State::default()),
            stop: AtomicBool::new(false),
            kick: Event::default(),
            stopped: Event::default(),
            sock: Mutex::new(None),
        })
    }

    pub fn start(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::Builder::new().name("engine-feed".into()).spawn(move || me.run()).expect("thread");
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.stopped.set();
        self.reconnect();
    }

    /// After the address changes.
    pub fn reconnect(&self) {
        self.kick.set();
        if let Some(s) = self.sock.lock().as_ref() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    pub fn tables(&self) -> Map<String, Value> {
        self.st.lock().tables.clone()
    }

    pub fn status(&self) -> Value {
        let st = self.st.lock();
        let url = if st.url.is_empty() { normalise(&(self.get_url)()).unwrap_or_default() } else { st.url.clone() };
        let feeds: Map<String, Value> = st
            .feeds
            .iter()
            .map(|(k, v)| (k.clone(), json!({"game": v.get("game").cloned().unwrap_or(json!("")), "age": v.get("age").cloned().unwrap_or(json!(0))})))
            .collect();
        json!({"url": url, "connected": st.connected, "error": st.error,
               "name": st.engine.get("name").cloned().unwrap_or(json!("")), "version": st.engine.get("version").cloned().unwrap_or(json!("")),
               "feeds": feeds})
    }

    fn run(self: Arc<Self>) {
        let mut wait = 1.0f64;
        while !self.stop.load(Ordering::SeqCst) {
            self.kick.clear();
            let url = match normalise(&(self.get_url)()) {
                Ok(u) => u,
                Err(e) => {
                    // (Python: the thread stops on a ValueError here; keep trying instead)
                    self.lost("", &e);
                    self.kick.wait(wait);
                    wait = (wait * 2.0).min(10.0);
                    continue;
                }
            };
            self.st.lock().url = url.clone();
            match self.hello(&url).and_then(|()| self.follow(&url)) {
                Ok(()) => wait = 1.0,
                Err(Lost::Http(403)) => self.lost(&url, "The GFX Engine doesn't let other PCs in (in the engine: Outputs > Network)"),
                Err(Lost::Http(code)) => self.lost(&url, &format!("The GFX Engine said {}", code)),
                Err(Lost::Net) => self.lost(&url, &format!("No GFX Engine at {}", url)),
                Err(Lost::Value(e)) => self.lost(&url, &e),
            }
            if self.stop.load(Ordering::SeqCst) {
                return;
            }
            self.kick.wait(wait);
            wait = (wait * 2.0).min(10.0);
        }
    }

    fn hello(&self, url: &str) -> Result<(), Lost> {
        let body = enginelink::http_get(&format!("{}/api/hello", url), 3.0).map_err(|e| match e {
            NetErr::Http { code, .. } => Lost::Http(code),
            NetErr::Io(_) => Lost::Net,
            NetErr::Json(m) => Lost::Value(m),
        })?;
        let hello = if body.is_empty() { json!({}) } else { enginelink::loads(&body).map_err(|e| Lost::Value(e.to_string()))? };
        let Some(h) = hello.as_object() else { return Err(Lost::Value("That address isn't an SCC GFX Engine".into())) };
        let app = h.get("app").map(scc_core::pyjson::py_str).unwrap_or_default().to_lowercase();
        if !app.starts_with("scc gfx") && !h.contains_key("id") {
            return Err(Lost::Value("That address isn't an SCC GFX Engine".into()));
        }
        self.st.lock().engine = h.clone();
        Ok(())
    }

    fn lost(&self, url: &str, why: &str) {
        let was;
        {
            let mut st = self.st.lock();
            if st.connected || st.error != why {
                log().log(format!("GFX Engine: {}", why), if st.connected { "warn" } else { "info" });
            }
            was = st.connected || !st.tables.is_empty();
            st.connected = false;
            st.error = why.to_string();
            st.tables = Map::new();
            st.feeds = Map::new();
        }
        let _ = url;
        if was {
            (self.on_change)();
        }
    }

    /// Reads the engine's /api/stream until it closes, the address changes or the app stops.
    fn follow(&self, url: &str) -> Result<(), Lost> {
        let reader: Box<dyn BufRead> = if let Some(rest) = url.strip_prefix("http://").or_else(|| url.strip_prefix("HTTP://")) {
            let hostport = rest.split('/').next().unwrap_or(rest).to_string();
            let addr = hostport.to_socket_addrs().map_err(|_| Lost::Net)?.next().ok_or(Lost::Net)?;
            let s = TcpStream::connect_timeout(&addr, Duration::from_secs(20)).map_err(|_| Lost::Net)?;
            s.set_read_timeout(Some(Duration::from_secs(20))).ok();
            let mut w = s.try_clone().map_err(|_| Lost::Net)?;
            write!(w, "GET /api/stream HTTP/1.1\r\nHost: {}\r\nAccept-Encoding: identity\r\nUser-Agent: Python-urllib/3.13\r\nConnection: close\r\n\r\n", hostport).map_err(|_| Lost::Net)?;
            *self.sock.lock() = Some(w);
            if self.kick.is_set() {
                self.close();
                return Ok(());
            }
            let mut r = BufReader::new(s);
            let mut status = String::new();
            r.read_line(&mut status).map_err(|_| Lost::Net)?;
            let code: u16 = status.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
            let mut chunked = false;
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).map_err(|_| Lost::Net)? == 0 {
                    break;
                }
                let h = h.trim_end();
                if h.is_empty() {
                    break;
                }
                if let Some((k, v)) = h.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked") {
                        chunked = true;
                    }
                }
            }
            if !(200..300).contains(&code) {
                self.close();
                return Err(Lost::Http(code));
            }
            if chunked {
                Box::new(BufReader::new(Chunked { inner: r, left: 0, done: false }))
            } else {
                Box::new(r)
            }
        } else {
            let resp = enginelink::agent().get(&format!("{}/api/stream", url)).call().map_err(|_| Lost::Net)?;
            let code = resp.status().as_u16();
            if !(200..300).contains(&code) {
                return Err(Lost::Http(code));
            }
            Box::new(BufReader::new(resp.into_body().into_reader()))
        };
        let out = self.read_events(url, reader);
        self.close();
        out
    }

    fn close(&self) {
        if let Some(s) = self.sock.lock().take() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    fn read_events(&self, url: &str, mut r: Box<dyn BufRead>) -> Result<(), Lost> {
        {
            let mut st = self.st.lock();
            if !st.connected {
                let name = st.engine.get("name").filter(|n| scc_core::pyjson::truthy(n)).map(scc_core::pyjson::py_str).unwrap_or_else(|| url.to_string());
                log().info(format!("GFX Engine: connected to {}", name));
            }
            st.connected = true;
            st.error = String::new();
        }
        let mut buf: Vec<String> = vec![];
        let mut raw = vec![];
        while !self.stop.load(Ordering::SeqCst) && !self.kick.is_set() {
            raw.clear();
            let n = match r.read_until(b'\n', &mut raw) {
                Ok(n) => n,
                Err(e) if self.kick.is_set() || self.stop.load(Ordering::SeqCst) => {
                    let _ = e;
                    return Ok(());
                }
                Err(_) => return Err(Lost::Net),
            };
            if n == 0 {
                if self.kick.is_set() || self.stop.load(Ordering::SeqCst) {
                    return Ok(());
                }
                return Err(Lost::Net);
            }
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_end_matches(['\r', '\n']);
            if let Some(d) = line.strip_prefix("data:") {
                buf.push(d.trim_start().to_string());
            } else if line.is_empty() && !buf.is_empty() {
                let text = buf.join("\n");
                buf.clear();
                let Ok(msg) = scc_core::pyjson::loads(&text) else { continue };
                if let Some(data) = msg.get("data").filter(|d| d.is_object()) {
                    self.take(url, data);
                }
            }
        }
        Ok(())
    }

    /// `_take(url, data)`: the engine's tables, pictures made full addresses.
    pub fn take(&self, url: &str, data: &Value) {
        let empty = Map::new();
        let raw = data.get("tables").and_then(Value::as_object).unwrap_or(&empty);
        let feeds = data.get("feeds").and_then(Value::as_object).cloned().unwrap_or_default();
        let mut hud_base: Map<String, Value> = Map::new();
        if let Some(rows) = raw.get("HUDs").and_then(Value::as_array) {
            for row in rows.iter().skip(1) {
                let Some(r) = row.as_array() else { continue };
                if r.len() >= 2 {
                    if let (Some(first), Some(addr)) = (r[0].as_str(), r[1].as_str()) {
                        let (scheme, netloc) = netloc_of(addr);
                        for name in feeds.keys() {
                            if first.starts_with(&format!("{} ", name)) && !netloc.is_empty() {
                                hud_base.entry(name.clone()).or_insert(json!(format!("{}://{}", scheme, netloc)));
                            }
                        }
                    }
                }
            }
        }
        let mut tables = Map::new();
        for (name, rows) in raw {
            let Some(rows) = rows.as_array() else { continue };
            let base: Option<String> = if feeds.contains_key(name) { hud_base.get(name).and_then(Value::as_str).map(str::to_string) } else { Some(url.to_string()) };
            let out: Vec<Value> = rows
                .iter()
                .map(|row| match row.as_array() {
                    Some(cells) => Value::Array(cells.iter().map(|c| absolute(c, base.as_deref())).collect()),
                    None => row.clone(),
                })
                .collect();
            tables.insert(name.clone(), Value::Array(out));
        }
        let changed = {
            let mut st = self.st.lock();
            let same_feeds = st.feeds.len() == feeds.len() && feeds.keys().all(|k| st.feeds.contains_key(k));
            if tables != st.tables || !same_feeds {
                st.tables = tables;
                st.feeds = feeds;
                true
            } else {
                st.feeds = feeds;
                false
            }
        };
        if changed {
            (self.on_change)();
        }
    }
}

/// (scheme, netloc) of a URL (`urlsplit`).
fn netloc_of(url: &str) -> (String, String) {
    match url.split_once("://") {
        Some((s, rest)) if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) => {
            (s.to_lowercase(), rest.split(['/', '?', '#']).next().unwrap_or("").to_string())
        }
        _ => match url.strip_prefix("//") {
            Some(rest) => (String::new(), rest.split(['/', '?', '#']).next().unwrap_or("").to_string()),
            None => (String::new(), String::new()),
        },
    }
}

/// A chunked HTTP body.
struct Chunked<R: BufRead> {
    inner: R,
    left: usize,
    done: bool,
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.done {
            return Ok(0);
        }
        if self.left == 0 {
            let mut line = String::new();
            if self.inner.read_line(&mut line)? == 0 {
                return Ok(0);
            }
            if line.trim().is_empty() {
                line.clear();
                if self.inner.read_line(&mut line)? == 0 {
                    return Ok(0);
                }
            }
            let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or("0"), 16).unwrap_or(0);
            if size == 0 {
                self.done = true;
                return Ok(0);
            }
            self.left = size;
        }
        let n = out.len().min(self.left);
        let got = self.inner.read(&mut out[..n])?;
        if got == 0 {
            return Ok(0);
        }
        self.left -= got;
        Ok(got)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(normalise("").unwrap(), "http://127.0.0.1:8782");
        assert_eq!(normalise("192.168.1.20").unwrap(), "http://192.168.1.20:8782");
        assert_eq!(normalise("http://PC:9000/").unwrap(), "http://PC:9000");
        assert_eq!(normalise("https://Engine.local").unwrap(), "https://engine.local:8782");
        assert!(normalise("pc:abc").is_err());
    }

    #[test]
    fn pictures_get_the_engines_address() {
        // test_hud_builder.test_game_data (its EngineFeed half)
        let changes = Arc::new(Mutex::new(0));
        let c = changes.clone();
        let feed = EngineFeed::new(String::new, move || *c.lock() += 1);
        feed.take("http://10.0.0.5:8782", &json!({"feeds": {"League HUD": {"game": "lol"}}, "tables": {
            "Global": [["Field", "Value"], ["Left logo", "global/left.png"], ["Left name", "Blue"]],
            "League HUD": [["Field", "Value"], ["LOGO LEFT", "assets/logos/a.png"], ["KILLS LEFT", "4"]],
            "HUDs": [["Field", "Value"], ["League HUD In-game HUD", "http://10.0.0.9:8777/overlay"]]}}));
        let t = feed.tables();
        assert_eq!(t["Global"][1][1], "http://10.0.0.5:8782/global/left.png");
        assert_eq!(t["League HUD"][1][1], "http://10.0.0.9:8777/assets/logos/a.png");
        assert_eq!(t["League HUD"][2][1], "4");
        assert_eq!(*changes.lock(), 1);
    }
}
