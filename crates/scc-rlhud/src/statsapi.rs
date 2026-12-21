//! Port of apps/rlhud/rlhud/statsapi.py: Rocket League's Stats API, the
//! game's own feed of the match.
//!
//! With it turned on (PacketSendRate > 0 in TAGame\Config\DefaultStatsAPI.ini,
//! and TAStatsAPI.ini in Documents\My Games where the game keeps one), the
//! game opens a socket on this PC and sends JSON messages:
//! {"Event": "UpdateState", "Data": {...}} many times a second, and an event
//! ({"Event": "GoalScored", ...}) as things happen. It listens as a plain TCP
//! stream on Port (49123) and, since the 2026 builds, as a WebSocket on
//! WebPort (49124); either can be set to 0. This tries both, so whichever the
//! game has on is read. It's read-only, from the game itself, so Easy
//! Anti-Cheat has no part in it.
//!
//! Which settings file the game reads: TAStatsAPI.ini (in the install's
//! TAGame\Config, and the user copy in Documents\My Games) wins over
//! DefaultStatsAPI.ini, so PacketSendRate=0 left in a TAStatsAPI.ini keeps the
//! API off however DefaultStatsAPI.ini is set; game patches have also reset
//! them to 0. [`enable`] sets every one, [`ini_status`] shows what each says.

use base64::Engine;
use parking_lot::Mutex;
use regex::Regex;
use scc_core::log::Log;
use scc_core::pyjson::{py_str, truthy};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub const DEFAULT_PORT: i64 = 49123;
pub const DEFAULT_WEB_PORT: i64 = 49124;
pub const SECTION: &str = "[TAGame.MatchStatsExporter_TA]";

/// `messages(buffer)`: the complete JSON messages at the start of buffer
/// (however they're run together: back to back, or one per line), and
/// what's left over.
pub fn messages(buffer: &str) -> (Vec<Value>, String) {
    let b = buffer.as_bytes();
    let n = b.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        while i < n && matches!(b[i], b' ' | b'\t' | b'\r' | b'\n' | 0 | b',') {
            i += 1;
        }
        if i >= n {
            break;
        }
        if b[i] != b'{' {
            // Not JSON here (a stray byte): skip to the next message.
            // (looked for as bytes: the stray one may be part of a longer character)
            match b[i + 1..].iter().position(|c| *c == b'{') {
                Some(k) => {
                    i = i + 1 + k;
                    continue;
                }
                None => return (out, String::new()),
            }
        }
        let mut it = serde_json::Deserializer::from_str(&buffer[i..]).into_iter::<Value>();
        match it.next() {
            Some(Ok(v)) => {
                i += it.byte_offset();
                out.push(v);
            }
            _ => break, // not all here yet
        }
    }
    (out, buffer[i..].to_string())
}

/// Adds what a read gave to the text. A read can end in the middle of a
/// character (a player's name with an accent, say): its bytes wait in `held`
/// for the rest. Bytes that aren't text at all become U+FFFD.
fn push_text(text: &mut String, held: &mut Vec<u8>, bytes: &[u8]) {
    held.extend_from_slice(bytes);
    let mut whole = held.len();
    for back in 1..=held.len().min(3) {
        let b = held[held.len() - back];
        if b & 0xC0 == 0x80 {
            continue; // (the middle of a character: look further back)
        }
        let need = match b {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => 1,
        };
        if need > back {
            whole -= back;
        }
        break;
    }
    text.push_str(&String::from_utf8_lossy(&held[..whole]));
    held.drain(..whole);
}

/// `unwrap(msg)`: (event, data) of a message. Data may come as a JSON string.
pub fn unwrap(msg: &Value) -> (String, Value) {
    let pick = |a: Option<&Value>, b: Option<&Value>| -> Option<Value> {
        match a {
            Some(x) if truthy(x) => Some(x.clone()),
            _ => b.filter(|x| truthy(x)).cloned(),
        }
    };
    let event = pick(msg.get("Event"), msg.get("event")).map(|e| py_str(&e)).unwrap_or_default();
    let mut data = match msg.get("Data") {
        Some(d) => d.clone(),
        None => msg.get("data").cloned().unwrap_or(Value::Null),
    };
    if let Value::String(s) = &data {
        data = scc_core::pyjson::loads(s).unwrap_or_else(|_| json!({}));
    }
    if !data.is_object() {
        data = json!({});
    }
    (event, data)
}

/// Why a connection failed (Python's OSError / ConnectionError).
#[derive(Debug)]
pub enum ConnErr {
    Io(std::io::Error),
    Msg(String),
}

impl ConnErr {
    /// `_refused(e)`.
    pub fn refused(&self) -> bool {
        match self {
            ConnErr::Io(e) => e.kind() == std::io::ErrorKind::ConnectionRefused || matches!(e.raw_os_error(), Some(61 | 111 | 10061)),
            ConnErr::Msg(_) => false,
        }
    }
}

impl std::fmt::Display for ConnErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnErr::Io(e) => write!(f, "{}", scc_shared::enginelink::py_oserror(e)),
            ConnErr::Msg(m) => write!(f, "{}", m),
        }
    }
}

impl From<std::io::Error> for ConnErr {
    fn from(e: std::io::Error) -> Self {
        ConnErr::Io(e)
    }
}

/// `describe(errors, port, web_port)`: one plain line for why nothing connected.
pub fn describe(errors: &[(String, i64, ConnErr)], port: i64, web_port: i64) -> String {
    if !errors.is_empty() && errors.iter().all(|(_, _, e)| e.refused()) {
        let ports: Vec<String> = [port, web_port].iter().filter(|p| **p != 0).map(|p| p.to_string()).collect();
        return format!(
            "nothing is listening on port {}: Rocket League isn't running, or its Stats API is off (PacketSendRate is 0 in the settings file the game reads; see the files listed below)",
            ports.join(" or ")
        );
    }
    let (host, p, e) = errors.last().expect("an error");
    format!("{}:{}: {}", host, p, e)
}

fn is_timeout(e: &std::io::Error) -> bool {
    matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock)
}

/// `_ws_frame(data)`: ((fin, opcode, payload), rest) for the first whole frame, or None.
pub fn ws_frame(data: &[u8]) -> Option<((bool, u8, Vec<u8>), usize)> {
    if data.len() < 2 {
        return None;
    }
    let (b0, b1) = (data[0], data[1]);
    let mut n = (b1 & 0x7F) as usize;
    let mut i = 2;
    if n == 126 {
        if data.len() < 4 {
            return None;
        }
        n = u16::from_be_bytes([data[2], data[3]]) as usize;
        i = 4;
    } else if n == 127 {
        if data.len() < 10 {
            return None;
        }
        let mut b = [0u8; 8];
        b.copy_from_slice(&data[2..10]);
        n = u64::from_be_bytes(b) as usize;
        i = 10;
    }
    let mut mask = None;
    if b1 & 0x80 != 0 {
        if data.len() < i + 4 {
            return None;
        }
        mask = Some([data[i], data[i + 1], data[i + 2], data[i + 3]]);
        i += 4;
    }
    if data.len() < i.saturating_add(n) {
        return None;
    }
    let mut payload = data[i..i + n].to_vec();
    if let Some(m) = mask {
        for (k, b) in payload.iter_mut().enumerate() {
            *b ^= m[k % 4];
        }
    }
    Some(((b0 & 0x80 != 0, b0 & 0x0F, payload), i + n))
}

/// `_ws_encode(opcode, payload)`: a masked frame (as a client must send).
pub fn ws_encode(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mask: [u8; 4] = rand::random();
    let n = payload.len();
    let mut out = vec![0x80 | opcode];
    if n < 126 {
        out.push(0x80 | n as u8);
    } else if n < 65536 {
        out.push(0x80 | 126);
        out.extend((n as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend((n as u64).to_be_bytes());
    }
    out.extend(mask);
    out.extend(payload.iter().enumerate().map(|(k, b)| b ^ mask[k % 4]));
    out
}

pub type OnMessage = Arc<dyn Fn(&str, &Value) -> Result<(), String> + Send + Sync>;

struct Addr {
    host: String,
    port: i64,
    web_port: i64,
}

#[derive(Default)]
struct Status {
    at: Option<(String, i64)>,
    connected: bool,
    mode: Option<&'static str>,
    last_message: f64,
    error: Option<String>,
}

/// `StatsClient`: keeps a connection to the Stats API, calling
/// on_message(event, data) for each message. Reconnects by itself.
pub struct StatsClient {
    on_message: OnMessage,
    addr: Mutex<Addr>,
    st: Mutex<Status>,
    messages: AtomicU64,
    stop: AtomicBool,
    wake: scc_core::signal::Signal,
    sock: Mutex<Option<TcpStream>>,
    log: Arc<Log>,
}

impl StatsClient {
    pub fn new(on_message: OnMessage, host: &str, port: i64, web_port: i64, log: Arc<Log>) -> Arc<StatsClient> {
        Arc::new(StatsClient {
            on_message,
            addr: Mutex::new(Addr { host: host.to_string(), port, web_port }),
            st: Mutex::new(Status::default()),
            messages: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            wake: scc_core::signal::Signal::new(),
            sock: Mutex::new(None),
            log,
        })
    }

    pub fn start(self: &Arc<Self>) {
        let me = self.clone();
        scc_core::guard::spawn("rl-statsapi", self.log.clone(), move || me.clone().run());
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.wake.bump();
        self.close();
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    pub fn connected(&self) -> bool {
        self.st.lock().connected
    }

    /// `set_address(host, port, web_port)`: reconnects to a new address.
    pub fn set_address(&self, host: &str, port: i64, web_port: Option<i64>) {
        let mut a = self.addr.lock();
        let web_port = web_port.unwrap_or(a.web_port);
        if (host, port, web_port) != (a.host.as_str(), a.port, a.web_port) {
            *a = Addr { host: host.to_string(), port, web_port };
            drop(a);
            self.close(); // reconnects to the new address
        }
    }

    pub fn info(&self) -> Value {
        let a = self.addr.lock();
        let st = self.st.lock();
        let age = if st.last_message != 0.0 { json!(crate::py::round_n(scc_core::util::now() - st.last_message, 1)) } else { Value::Null };
        json!({"connected": st.connected, "mode": st.mode, "host": a.host, "port": a.port, "web_port": a.web_port,
               "at": st.at.as_ref().map(|(h, p)| format!("{}:{}", h, p)), "messages": self.messages.load(Ordering::SeqCst),
               "age": age, "error": st.error})
    }

    /// `targets()`: where to look, in turn: the WebSocket WebPort (it answers
    /// at once, even between matches), then the TCP Port, on the host (and
    /// on IPv6 localhost too when it's this PC).
    pub fn targets(&self) -> Vec<(String, i64, bool)> {
        let a = self.addr.lock();
        let hosts: Vec<String> =
            if a.host == "127.0.0.1" || a.host == "localhost" { vec!["127.0.0.1".into(), "::1".into()] } else { vec![a.host.clone()] };
        let mut out: Vec<(String, i64, bool)> = Vec::new();
        for (port, ws) in [(a.web_port, true), (a.port, false)] {
            if port != 0 {
                for h in &hosts {
                    let t = (h.clone(), port, ws);
                    if !out.contains(&t) {
                        out.push(t);
                    }
                }
            }
        }
        out
    }

    fn close(&self) {
        if let Some(s) = self.sock.lock().take() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    fn run(self: Arc<Self>) {
        let mut logged: Option<String> = None;
        while !self.stopped() {
            let mut errors: Vec<(String, i64, ConnErr)> = Vec::new();
            for (host, port, ws) in self.targets() {
                if self.stopped() {
                    break;
                }
                if let Err(e) = self.connect_and_read(&host, port, ws) {
                    errors.push((host.clone(), port, e));
                }
                let was = self.st.lock().connected;
                if was {
                    self.log.warn("Lost the connection to Rocket League's Stats API");
                    errors.clear();
                }
                {
                    let mut st = self.st.lock();
                    st.connected = false;
                    st.mode = None;
                    st.at = None;
                }
                self.close();
            }
            let error = {
                let mut st = self.st.lock();
                if !errors.is_empty() {
                    let a = self.addr.lock();
                    st.error = Some(describe(&errors, a.port, a.web_port));
                }
                st.error.clone()
            };
            if error != logged {
                logged = error.clone();
                if let Some(e) = error {
                    self.log.info(format!("Waiting for Rocket League's Stats API: {}", e));
                }
            }
            let deadline = scc_core::util::monotonic() + 2.0;
            while !self.stopped() {
                let left = deadline - scc_core::util::monotonic();
                if left <= 0.0 {
                    break;
                }
                self.wake.wait(Duration::from_secs_f64(left));
            }
        }
    }

    fn connect(&self, host: &str, port: i64) -> Result<TcpStream, ConnErr> {
        // (socket.create_connection: each address in turn, 3 s each)
        let addrs: Vec<std::net::SocketAddr> = (host, port as u16).to_socket_addrs()?.collect();
        let mut last = None;
        for a in addrs {
            match TcpStream::connect_timeout(&a, Duration::from_secs(3)) {
                Ok(s) => return Ok(s),
                Err(e) => last = Some(e),
            }
        }
        Err(ConnErr::Io(last.unwrap_or_else(|| std::io::Error::other("getaddrinfo returns an empty list"))))
    }

    fn connect_and_read(&self, host: &str, port: i64, websocket: bool) -> Result<(), ConnErr> {
        let mut sock = self.connect(host, port)?;
        let _ = sock.set_nodelay(true);
        *self.sock.lock() = sock.try_clone().ok();
        self.st.lock().at = Some((host.to_string(), port));
        if self.stopped() {
            return Ok(());
        }
        if websocket {
            return self.websocket(&mut sock, host, port);
        }
        // A plain TCP feed starts talking by itself; a WebSocket waits to be asked.
        sock.set_read_timeout(Some(Duration::from_millis(1500)))?;
        let mut buf = vec![0u8; 65536];
        let first = match sock.read(&mut buf) {
            Ok(n) => Some(n),
            Err(e) if is_timeout(&e) => None,
            Err(e) => return Err(e.into()),
        };
        let Some(first) = first else { return self.websocket(&mut sock, host, port) };
        if first == 0 {
            return Err(ConnErr::Msg("closed".into()));
        }
        self.mark("tcp");
        sock.set_read_timeout(Some(Duration::from_secs(5)))?;
        let (mut buffer, mut held) = (String::new(), Vec::new());
        push_text(&mut buffer, &mut held, &buf[..first]);
        while !self.stopped() {
            let (msgs, rest) = messages(&buffer);
            buffer = rest;
            for m in &msgs {
                self.deliver(m);
            }
            if buffer.len() > 4_000_000 {
                buffer.clear();
            }
            match sock.read(&mut buf) {
                Ok(0) => return Err(ConnErr::Msg("Rocket League closed the connection".into())),
                Ok(n) => push_text(&mut buffer, &mut held, &buf[..n]),
                Err(e) if is_timeout(&e) => continue, // quiet between matches
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn websocket(&self, sock: &mut TcpStream, host: &str, port: i64) -> Result<(), ConnErr> {
        let key = base64::engine::general_purpose::STANDARD.encode(rand::random::<[u8; 16]>());
        let hostname = if host.contains(':') { format!("[{}]", host) } else { host.to_string() };
        sock.write_all(
            format!(
                "GET / HTTP/1.1\r\nHost: {}:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n\r\n",
                hostname, port, key
            )
            .as_bytes(),
        )?;
        sock.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut head: Vec<u8> = Vec::new();
        let mut buf = vec![0u8; 65536];
        let end = loop {
            if let Some(i) = head.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            let n = sock.read(&mut buf[..4096])?;
            if n == 0 {
                return Err(ConnErr::Msg("closed during the WebSocket handshake".into()));
            }
            head.extend_from_slice(&buf[..n]);
        };
        let mut data = head.split_off(end + 4);
        static RE: OnceLock<regex::bytes::Regex> = OnceLock::new();
        if !RE.get_or_init(|| regex::bytes::Regex::new(r"^HTTP/1\.[01] 101").unwrap()).is_match(&head) {
            return Err(ConnErr::Msg("not the Stats API (no WebSocket upgrade)".into()));
        }
        self.mark("websocket");
        let mut parts: Vec<u8> = Vec::new();
        while !self.stopped() {
            let Some(((fin, opcode, payload), used)) = ws_frame(&data) else {
                match sock.read(&mut buf) {
                    Ok(0) => return Err(ConnErr::Msg("Rocket League closed the connection".into())),
                    Ok(n) => data.extend_from_slice(&buf[..n]),
                    Err(e) if is_timeout(&e) => {}
                    Err(e) => return Err(e.into()),
                }
                continue;
            };
            data.drain(..used);
            if opcode == 8 {
                return Err(ConnErr::Msg("Rocket League closed the connection".into()));
            }
            if opcode == 9 {
                // ping -> pong (masked, as a client must)
                sock.write_all(&ws_encode(10, &payload))?;
                continue;
            }
            if opcode <= 2 {
                parts.extend_from_slice(&payload);
                if fin {
                    let text = String::from_utf8_lossy(&parts).into_owned();
                    parts.clear();
                    let (msgs, _) = messages(&text);
                    for m in &msgs {
                        self.deliver(m);
                    }
                }
            }
        }
        Ok(())
    }

    fn mark(&self, mode: &'static str) {
        let where_ = {
            let mut st = self.st.lock();
            st.connected = true;
            st.mode = Some(mode);
            st.error = None;
            match &st.at {
                Some((h, p)) => format!("{}:{}", h, p),
                None => {
                    let a = self.addr.lock();
                    format!("{}:{}", a.host, a.port)
                }
            }
        };
        self.log.info(format!("Connected to Rocket League's Stats API ({}, {})", mode, where_));
    }

    fn deliver(&self, msg: &Value) {
        self.messages.fetch_add(1, Ordering::SeqCst);
        self.st.lock().last_message = scc_core::util::now();
        let (event, data) = unwrap(msg);
        if let Err(e) = (self.on_message)(&event, &data) {
            // a bad message mustn't drop the connection
            self.log.warn(format!("Couldn't use a Stats API message: {}", e));
        }
    }
}

// --- turning it on ---------------------------------------------------------------

/// `os.path.expanduser("~")`.
fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("~"))
}

/// `os.path.normcase(os.path.normpath(p))`.
fn norm_key(p: &Path) -> String {
    let n = crate::config::normpath(p).to_string_lossy().into_owned();
    if cfg!(windows) {
        n.replace('/', "\\").to_lowercase()
    } else {
        n
    }
}

/// `config_files(fresh)`: the Stats API settings files on this PC (that
/// exist, or whose folder does). The game reads TAStatsAPI.ini over
/// DefaultStatsAPI.ini, so all of them count.
pub fn config_files(fresh: bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let docs = home().join("Documents").join("My Games").join("Rocket League").join("TAGame").join("Config");
    found.push(docs.join("TAStatsAPI.ini"));
    if let Some(od) = std::env::var_os("OneDrive").filter(|v| !v.is_empty()) {
        // (Documents moved into OneDrive)
        found.push(PathBuf::from(od).join("Documents").join("My Games").join("Rocket League").join("TAGame").join("Config").join("TAStatsAPI.ini"));
    }
    for root in install_dirs(fresh) {
        let cfg = root.join("TAGame").join("Config");
        found.push(cfg.join("TAStatsAPI.ini"));
        found.push(cfg.join("DefaultStatsAPI.ini"));
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for p in found {
        let key = norm_key(&p);
        if seen.contains(&key) || !p.parent().map(|d| d.is_dir()).unwrap_or(false) {
            continue;
        }
        seen.insert(key.clone());
        // (an install's TAStatsAPI.ini only counts when it's there; the Documents one is made)
        let base = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        if base == "tastatsapi.ini" && !key.contains("my games") && !p.is_file() {
            continue;
        }
        out.push(p);
    }
    out
}

/// The encodings Unreal writes settings files in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enc {
    Utf16,
    Utf16Le,
    Utf8,
}

fn utf16(raw: &[u8], be: bool) -> String {
    let units: Vec<u16> = raw.chunks(2).map(|c| if c.len() == 2 { if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) } } else { 0xFFFD }).collect();
    String::from_utf16_lossy(&units)
}

/// `read_ini(path)`: (text, encoding) of a settings file: UTF-16 or UTF-8.
pub fn read_ini(path: &Path) -> std::io::Result<(String, Enc)> {
    let raw = std::fs::read(path)?;
    if raw.starts_with(b"\xff\xfe") {
        return Ok((utf16(&raw[2..], false), Enc::Utf16));
    }
    if raw.starts_with(b"\xfe\xff") {
        return Ok((utf16(&raw[2..], true), Enc::Utf16));
    }
    if raw.len() > 3 && raw[1] == 0 && raw[3] == 0 {
        // UTF-16 LE without a BOM
        return Ok((utf16(&raw, false), Enc::Utf16Le));
    }
    let body = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
    Ok((String::from_utf8_lossy(body).into_owned(), Enc::Utf8))
}

/// Python's `str.splitlines()`.
pub fn splitlines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut it = text.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let brk = matches!(c, '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}');
        if brk {
            out.push(&text[start..i]);
            let mut next = i + c.len_utf8();
            if c == '\r' {
                if let Some((_, '\n')) = it.peek() {
                    it.next();
                    next += 1;
                }
            }
            start = next;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// Python `float(text)` (None where it raises ValueError).
fn py_float(text: &str) -> Option<f64> {
    crate::py::float(&json!(text))
}

/// `ini_values(text)`: PacketSendRate, Port and WebPort in the Stats API
/// section (None where not set).
pub fn ini_values(text: &str) -> Value {
    let mut out = json!({"PacketSendRate": null, "Port": null, "WebPort": null});
    let mut inside = false;
    for line in splitlines(text) {
        let t = line.trim();
        if t.starts_with('[') {
            inside = t.to_lowercase() == SECTION.to_lowercase();
            continue;
        }
        if inside && t.contains('=') && !t.starts_with(';') {
            let (k, v) = t.split_once('=').unwrap();
            let (k, v) = (k.trim(), v.trim());
            for key in ["PacketSendRate", "Port", "WebPort"] {
                if k.to_lowercase() == key.to_lowercase() {
                    let num = v.split(';').next().unwrap_or("");
                    out[key] = match py_float(num) {
                        Some(f) if key == "PacketSendRate" => crate::py::fnum(f),
                        Some(f) if f.is_finite() => json!(f.trunc() as i64),
                        _ => json!(v),
                    };
                }
            }
        }
    }
    out
}

/// `ini_status()`: what each settings file says, and which one the game goes by.
pub fn ini_status() -> Value {
    let mut files: Vec<Value> = Vec::new();
    for p in config_files(false) {
        let exists = p.is_file();
        let mut entry = json!({"path": p.to_string_lossy(), "exists": exists});
        if exists {
            match read_ini(&p) {
                Ok((text, _)) => {
                    if let (Some(e), Value::Object(v)) = (entry.as_object_mut(), ini_values(&text)) {
                        e.extend(v);
                    }
                }
                Err(e) => entry["error"] = json!(scc_shared::enginelink::py_oserror(&e)),
            }
        }
        files.push(entry);
    }
    // The game: TAStatsAPI.ini over DefaultStatsAPI.ini (the user copy in Documents counts as TAStatsAPI.ini).
    let is_ta = |f: &Value| f["exists"] == true && py_str(&f["path"]).to_lowercase().ends_with("tastatsapi.ini");
    let mut used: Vec<&Value> = files.iter().filter(|f| is_ta(f)).collect();
    if used.is_empty() {
        used = files.iter().filter(|f| f["exists"] == true).collect();
    }
    let rate_on = |f: &Value| truthy(f.get("PacketSendRate").unwrap_or(&Value::Null));
    let off: Vec<Value> = used.iter().filter(|f| !rate_on(f)).map(|f| f["path"].clone()).collect();
    let ok = !used.is_empty() && off.is_empty();
    for f in files.iter_mut() {
        let o = f["exists"] == true && !rate_on(f);
        f["off"] = json!(o);
    }
    json!({"files": files, "off": off, "ok": ok})
}

struct Installs {
    at: f64,
    dirs: Vec<PathBuf>,
}

static INSTALLS: Mutex<Installs> = Mutex::new(Installs { at: 0.0, dirs: Vec::new() });

/// `install_dirs(fresh)`: Rocket League install folders on this PC (Epic,
/// Steam, the running game, any launcher's usual folders), looked for at
/// most every 30 s.
pub fn install_dirs(fresh: bool) -> Vec<PathBuf> {
    {
        let c = INSTALLS.lock();
        if !fresh && scc_core::util::now() - c.at < 30.0 {
            return c.dirs.clone();
        }
    }
    let dirs = find_installs();
    let mut c = INSTALLS.lock();
    c.at = scc_core::util::now();
    c.dirs = dirs.clone();
    dirs
}

fn find_installs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let program_data = std::env::var_os("PROGRAMDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    let manifests = program_data.join("Epic").join("EpicGamesLauncher").join("Data").join("Manifests");
    if let Ok(rd) = std::fs::read_dir(&manifests) {
        let mut names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort(); // (os.listdir's order isn't fixed; sorted here)
        for name in names {
            if !name.ends_with(".item") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(manifests.join(&name)) else { continue };
            let Ok(item) = scc_core::pyjson::loads(&text) else { continue };
            let display = py_str(item.get("DisplayName").unwrap_or(&Value::Null)).to_lowercase();
            let loc = item.get("InstallLocation").filter(|v| truthy(v));
            if display.contains("rocket league") {
                if let Some(l) = loc {
                    dirs.push(PathBuf::from(py_str(l)));
                }
            }
        }
    }
    static VDF: OnceLock<Regex> = OnceLock::new();
    let vdf = VDF.get_or_init(|| Regex::new(r#""path"\s+"([^"]+)""#).unwrap());
    for steam in [r"C:\Program Files (x86)\Steam", r"C:\Program Files\Steam"] {
        let steam = PathBuf::from(steam);
        let mut libs = vec![steam.clone()];
        if let Ok(t) = std::fs::read_to_string(steam.join("steamapps").join("libraryfolders.vdf")) {
            libs.extend(vdf.captures_iter(&t).map(|m| PathBuf::from(m[1].replace("\\\\", "\\"))));
        }
        for lib in libs {
            let d = lib.join("steamapps").join("common").join("rocketleague");
            if d.is_dir() {
                dirs.push(d);
            }
        }
    }
    // Wherever the running game is (any launcher, any folder): <install>\Binaries\Win64\RocketLeague.exe
    dirs.extend(running_installs());
    // Ones found before (the game needn't be running to turn the API on later).
    dirs.extend(remembered());
    // The usual folders, on every drive.
    for drive in drives() {
        for sub in [
            r"Program Files\Epic Games\rocketleague",
            r"Epic Games\rocketleague",
            r"Program Files (x86)\Epic Games\rocketleague",
            r"Games\rocketleague",
            r"Program Files\Psyonix\rocketleague",
            r"Psyonix\rocketleague",
            r"Program Files\Rocket League",
            r"Rocket League",
            r"Games\Rocket League",
            r"SteamLibrary\steamapps\common\rocketleague",
        ] {
            let d = drive.join(sub);
            if d.join("TAGame").is_dir() {
                dirs.push(d);
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for d in dirs {
        let key = norm_key(&d);
        if !seen.contains(&key) && d.join("TAGame").join("Config").is_dir() {
            seen.insert(key);
            out.push(d);
        }
    }
    remember(&out);
    out
}

/// `running_installs()`: the install folder of a running Rocket League
/// (whatever launcher started it).
#[cfg(windows)]
pub fn running_installs() -> Vec<PathBuf> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_exe(UpdateKind::Always));
    let mut found = Vec::new();
    for p in sys.processes().values() {
        if p.name().to_string_lossy().to_lowercase() == "rocketleague.exe" {
            if let Some(exe) = p.exe() {
                if let Some(d) = exe.parent().and_then(|d| d.parent()).and_then(|d| d.parent()) {
                    found.push(d.to_path_buf());
                }
            }
        }
    }
    found
}

#[cfg(not(windows))]
pub fn running_installs() -> Vec<PathBuf> {
    Vec::new()
}

/// `_MEMO`: where the installs found before are remembered.
fn memo() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(home);
    base.join("SCCBroadcastEngine").join("rl-installs.json")
}

fn remembered() -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(memo()) else { return vec![] };
    match scc_core::pyjson::loads(&text) {
        Ok(Value::Array(a)) => a.iter().filter_map(|d| d.as_str().map(PathBuf::from)).collect(),
        _ => vec![],
    }
}

fn remember(dirs: &[PathBuf]) {
    if !cfg!(windows) || dirs.is_empty() {
        return;
    }
    let old: Vec<String> = remembered().iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let new: Vec<String> = dirs.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let (mut a, mut b) = (old.clone(), new.clone());
    a.sort();
    b.sort();
    if a == b {
        return;
    }
    let all: std::collections::BTreeSet<String> = old.into_iter().chain(new).collect();
    let p = memo();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(&p, scc_core::pyjson::dumps(&json!(all.into_iter().collect::<Vec<_>>())));
}

fn drives() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return vec![];
    }
    (b'A'..=b'Z').map(|c| PathBuf::from(format!("{}:\\", c as char))).filter(|p| p.is_dir()).collect()
}

/// `ini_text(text, rate, port, web_port)`: text with PacketSendRate, Port
/// and WebPort set in the Stats API section (one section; anything else kept).
pub fn ini_text(text: &str, rate: i64, port: i64, web_port: i64) -> String {
    let mut lines: Vec<String> = splitlines(text).into_iter().map(String::from).collect();
    let low = SECTION.to_lowercase();
    let start = match lines.iter().position(|l| l.trim().to_lowercase() == low) {
        Some(s) => s,
        None => {
            if lines.last().map(|l| !l.trim().is_empty()).unwrap_or(false) {
                lines.push(String::new());
            }
            lines.push(SECTION.to_string());
            lines.len() - 1
        }
    };
    let mut end = (start + 1..lines.len()).find(|k| lines[*k].trim().starts_with('[')).unwrap_or(lines.len());
    for (key, value) in [("PacketSendRate", rate), ("Port", port), ("WebPort", web_port)] {
        let re = Regex::new(&format!(r"(?i)^\s*{}\s*=", key)).unwrap();
        let hits: Vec<usize> = (start + 1..end).filter(|k| re.is_match(&lines[*k])).collect();
        if let Some(first) = hits.first() {
            lines[*first] = format!("{}={}", key, value);
            for k in hits[1..].iter().rev() {
                // a second copy of the key could win; drop it
                lines.remove(*k);
                end -= 1;
            }
        } else {
            lines.insert(start + 1, format!("{}={}", key, value));
            end += 1;
        }
    }
    lines.join("\n") + "\n"
}

/// Python's repr of a path in an OSError ("'C:\\x\\y.ini'").
pub fn py_repr(text: &str) -> String {
    let t = text.replace('\\', "\\\\");
    if t.contains('\'') && !t.contains('"') {
        format!("\"{}\"", t)
    } else {
        format!("'{}'", t.replace('\'', "\\'"))
    }
}

/// `str(e)` of an error opening `path`.
pub fn open_error(e: &std::io::Error, path: &Path) -> String {
    match e.raw_os_error() {
        Some(n) => {
            let full = e.to_string();
            let msg = full.split(" (os error").next().unwrap_or("").to_string();
            #[cfg(windows)]
            let n = match n {
                5 => 13,
                2 => 2,
                3 => 2,
                other => other,
            };
            format!("[Errno {}] {}: {}", n, msg, py_repr(&path.to_string_lossy()))
        }
        None => e.to_string(),
    }
}

/// `set_ini(path, ...)`: writes PacketSendRate, Port and WebPort into a Stats
/// API ini (keeping anything else and the file's encoding).
pub fn set_ini(path: &Path, rate: i64, port: i64, web_port: i64) -> Result<(), String> {
    let (text, enc) = if path.is_file() { read_ini(path).map_err(|e| open_error(&e, path))? } else { (String::new(), Enc::Utf8) };
    let out = ini_text(&text, rate, port, web_port).replace('\n', "\r\n");
    let data: Vec<u8> = match enc {
        Enc::Utf8 => out.into_bytes(),
        Enc::Utf16 | Enc::Utf16Le => {
            let mut v = Vec::new();
            if enc == Enc::Utf16 {
                v.extend([0xFF, 0xFE]);
            }
            for u in out.encode_utf16() {
                v.extend(u.to_le_bytes());
            }
            v
        }
    };
    match write(path, &data) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            if !cfg!(windows) {
                return Err(open_error(&e, path));
            }
            write_as_admin(path, &data)
        }
        Err(e) => Err(open_error(&e, path)),
    }
}

fn write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    #[cfg(windows)]
    if path.is_file() {
        // (a read-only file the game can't be told about otherwise)
        if let Ok(m) = std::fs::metadata(path) {
            let mut p = m.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            p.set_readonly(false);
            let _ = std::fs::set_permissions(path, p);
        }
    }
    std::fs::write(path, data)
}

/// `_write_as_admin(path, data)`: Program Files needs an administrator:
/// Windows asks once (UAC) and the file is copied in place.
fn write_as_admin(path: &Path, data: &[u8]) -> Result<(), String> {
    let tmp = std::env::temp_dir().join(format!("tmp{}.ini", rand::random::<u32>()));
    std::fs::write(&tmp, data).map_err(|e| open_error(&e, &tmp))?;
    let q = |p: &Path| p.to_string_lossy().replace('\'', "''");
    let inner = format!("Copy-Item -LiteralPath '{}' -Destination '{}' -Force", q(&tmp), q(path));
    let cmd = format!(
        "Start-Process powershell -Verb RunAs -Wait -WindowStyle Hidden -ArgumentList '-NoProfile','-Command',\"{}\"",
        inner.replace('"', "")
    );
    let mut c = std::process::Command::new("powershell");
    c.args(["-NoProfile", "-Command", &cmd]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    if let Ok(mut child) = c.spawn() {
        let t0 = std::time::Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if t0.elapsed().as_secs() >= 120 => {
                    let _ = child.kill();
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(_) => break,
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    let (text, _) = read_ini(path).map_err(|e| open_error(&e, path))?;
    let rate = ini_values(&text)["PacketSendRate"].clone();
    if rate.is_null() || rate.as_f64() == Some(0.0) {
        return Err(format!("Couldn't write {} (Windows needs an administrator for it)", path.display()));
    }
    Ok(())
}

/// `enable()`: turns the Stats API on in every settings file found.
/// ([paths written], [problems])
pub fn enable(rate: i64, port: i64, web_port: i64) -> (Vec<String>, Vec<String>) {
    let (mut done, mut failed) = (Vec::new(), Vec::new());
    for path in config_files(true) {
        match set_ini(&path, rate, port, web_port) {
            Ok(()) => done.push(path.to_string_lossy().into_owned()),
            Err(e) => failed.push(format!("{}: {}", path.display(), e)),
        }
    }
    (done, failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn update() -> Value {
        json!({"Event": "UpdateState", "Data": crate::game::tests::update()})
    }

    // (tests/test_rl.py FramingTests)
    #[test]
    fn messages_back_to_back_lines_and_split() {
        let a = scc_core::pyjson::dumps(&update());
        let b = scc_core::pyjson::dumps(&json!({"Event": "RoundStarted", "Data": {}}));
        let (msgs, rest) = messages(&format!("{}{}\n{}", a, b, &a[..20]));
        assert_eq!(msgs.iter().map(|m| m["Event"].as_str().unwrap()).collect::<Vec<_>>(), vec!["UpdateState", "RoundStarted"]);
        assert_eq!(rest, &a[..20]);
        let (msgs, rest) = messages(&format!("{}{}", rest, &a[20..]));
        assert_eq!(msgs.len(), 1);
        assert_eq!(rest, "");
        // a stray byte, then a message
        let (msgs, rest) = messages("x{\"Event\": \"A\"} junk");
        assert_eq!((msgs.len(), rest.as_str()), (1, ""));
    }

    #[test]
    fn names_split_between_reads() {
        let text = "{\"Name\": \"Zoë 日本 🚀\"}";
        for size in 1..6 {
            let (mut buffer, mut held) = (String::new(), Vec::new());
            for part in text.as_bytes().chunks(size) {
                push_text(&mut buffer, &mut held, part);
            }
            assert_eq!(buffer, text, "read {} bytes at a time", size);
            assert!(held.is_empty());
        }
        // bytes that are no text don't wait forever
        let (mut buffer, mut held) = (String::new(), Vec::new());
        push_text(&mut buffer, &mut held, b"a\xff\x80b");
        assert_eq!(buffer, "a\u{fffd}\u{fffd}b");
        // and one before a message is skipped
        let (msgs, _) = messages("\u{fffd}{\"Event\": \"A\"}");
        assert_eq!(msgs.len(), 1);
    }

    #[test]
    fn data_as_a_string() {
        let (event, data) = unwrap(&json!({"Event": "GoalScored", "Data": "{\"GoalSpeed\": 100}"}));
        assert_eq!((event.as_str(), data["GoalSpeed"].as_i64()), ("GoalScored", Some(100)));
        let (event, data) = unwrap(&json!({"event": "X", "data": [1]}));
        assert_eq!((event.as_str(), data), ("X", json!({})));
    }

    #[test]
    fn ini() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("DefaultStatsAPI.ini");
        std::fs::write(&path, "[TAGame.MatchStatsExporter_TA]\nPacketSendRate=0\nOther=1\n").unwrap();
        set_ini(&path, 30, DEFAULT_PORT, DEFAULT_WEB_PORT).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("PacketSendRate=30") && text.contains("Port=49123") && text.contains("Other=1"));
        let fresh = d.path().join("TAStatsAPI.ini");
        set_ini(&fresh, 30, DEFAULT_PORT, DEFAULT_WEB_PORT).unwrap();
        assert_eq!(splitlines(&std::fs::read_to_string(&fresh).unwrap())[0], "[TAGame.MatchStatsExporter_TA]");
    }

    // (IniTests)
    #[test]
    fn utf16_file_keeps_encoding_and_one_section() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("TAStatsAPI.ini");
        let text = "[Core.System]\r\nX=1\r\n[TAGame.MatchStatsExporter_TA]\r\nPort=49123\r\nPacketSendRate=0\r\nPacketSendRate=0\r\n";
        let mut raw = vec![0xFF, 0xFE];
        for u in text.encode_utf16() {
            raw.extend(u.to_le_bytes());
        }
        std::fs::write(&path, raw).unwrap();
        set_ini(&path, 30, DEFAULT_PORT, DEFAULT_WEB_PORT).unwrap();
        let raw = std::fs::read(&path).unwrap();
        assert!(raw.starts_with(b"\xff\xfe"));
        let out = utf16(&raw[2..], false);
        assert_eq!(out.matches("[TAGame.MatchStatsExporter_TA]").count(), 1);
        assert_eq!(out.to_lowercase().matches("packetsendrate").count(), 1);
        assert!(out.contains("X=1"));
        assert_eq!(ini_values(&out), json!({"PacketSendRate": 30.0, "Port": 49123, "WebPort": 49124}));
    }

    #[test]
    fn values_only_from_the_stats_section() {
        let v = ini_values("[Other]\nPort=1\n[TAGame.MatchStatsExporter_TA]\nPacketSendRate=0 ; off\n");
        assert_eq!(v["PacketSendRate"], json!(0.0));
        assert!(v["Port"].is_null());
        assert_eq!(ini_values("[TAGame.MatchStatsExporter_TA]\nPort=abc\n")["Port"], "abc");
    }

    #[test]
    fn refused_message() {
        let refused = || ConnErr::Io(std::io::Error::from(std::io::ErrorKind::ConnectionRefused));
        let msg = describe(&[("127.0.0.1".into(), 49124, refused()), ("127.0.0.1".into(), 49123, refused())], 49123, 49124);
        assert!(msg.contains("PacketSendRate") && msg.contains("port 49123 or 49124"));
        assert_eq!(describe(&[("h".into(), 1, ConnErr::Msg("closed".into()))], 1, 0), "h:1: closed");
    }

    fn serve_once(handler: impl FnOnce(TcpStream) + Send + 'static) -> i64 {
        let srv = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = srv.local_addr().unwrap().port() as i64;
        std::thread::spawn(move || {
            if let Ok((c, _)) = srv.accept() {
                handler(c.try_clone().unwrap());
                std::thread::sleep(Duration::from_millis(500));
                drop(c);
            }
        });
        port
    }

    fn collect(port: i64, n: usize, web_port: i64) -> (Vec<(String, Value)>, Option<String>) {
        let got: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(vec![]));
        let g = got.clone();
        let on: OnMessage = Arc::new(move |e, d| {
            g.lock().push((e.to_string(), d.clone()));
            Ok(())
        });
        let client = StatsClient::new(on, "127.0.0.1", port, web_port, Arc::new(Log::new("rltest")));
        client.start();
        let t0 = std::time::Instant::now();
        while got.lock().len() < n && t0.elapsed().as_secs() < 6 {
            std::thread::sleep(Duration::from_millis(50));
        }
        let mode = client.info()["mode"].as_str().map(String::from);
        client.stop();
        let v = got.lock().clone();
        (v, mode)
    }

    // (ClientTests)
    #[test]
    fn tcp_stream() {
        let payload = format!(
            "{}{}",
            scc_core::pyjson::dumps(&update()),
            scc_core::pyjson::dumps(&json!({"Event": "GoalScored", "Data": {"GoalSpeed": 90}}))
        )
        .into_bytes();
        let port = serve_once(move |mut c| {
            c.write_all(&payload[..50]).unwrap();
            std::thread::sleep(Duration::from_millis(100));
            c.write_all(&payload[50..]).unwrap();
        });
        let (got, mode) = collect(port, 2, 0);
        assert_eq!(mode.as_deref(), Some("tcp"));
        assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), vec!["UpdateState", "GoalScored"]);
    }

    fn ws(mut conn: TcpStream) {
        use sha1_smol::Sha1;
        let mut req = Vec::new();
        let mut b = [0u8; 1024];
        while !req.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = conn.read(&mut b).unwrap();
            req.extend_from_slice(&b[..n]);
        }
        let text = String::from_utf8_lossy(&req).into_owned();
        let key = text.lines().find(|l| l.to_lowercase().starts_with("sec-websocket-key")).unwrap().split(": ").nth(1).unwrap().trim().to_string();
        let mut h = Sha1::new();
        h.update(format!("{}258EAFA5-E914-47DA-95CA-C5AB0DC85B11", key).as_bytes());
        let accept = base64::engine::general_purpose::STANDARD.encode(h.digest().bytes());
        conn.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", accept).as_bytes()).unwrap();
        let body = scc_core::pyjson::dumps(&update()).into_bytes();
        let mut f = vec![0x81, 126];
        f.extend((body.len() as u16).to_be_bytes());
        f.extend(body);
        conn.write_all(&f).unwrap();
    }

    #[test]
    fn websocket() {
        let port = serve_once(ws);
        let (got, mode) = collect(port, 1, 0);
        assert_eq!(mode.as_deref(), Some("websocket"));
        assert_eq!(got[0].0, "UpdateState");
        // TCP Port off (refused), WebSocket on WebPort: still read.
        let dead = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port() as i64;
        let web = serve_once(ws);
        let (got, mode) = collect(dead, 1, web);
        assert_eq!(mode.as_deref(), Some("websocket"));
        assert_eq!(got[0].0, "UpdateState");
    }

    #[test]
    fn frames() {
        let f = ws_encode(1, b"hello");
        let ((fin, op, payload), used) = ws_frame(&f).unwrap();
        assert!(fin);
        assert_eq!((op, payload.as_slice(), used), (1, &b"hello"[..], f.len()));
        assert!(ws_frame(&f[..3]).is_none());
        assert_eq!(splitlines("a\r\nb\rc\n"), vec!["a", "b", "c"]);
        assert_eq!(ini_text("", 30, 1, 2), "[TAGame.MatchStatsExporter_TA]\nWebPort=2\nPort=1\nPacketSendRate=30\n");
        assert_eq!(ini_text("[X]\nA=1", 30, 1, 2), "[X]\nA=1\n\n[TAGame.MatchStatsExporter_TA]\nWebPort=2\nPort=1\nPacketSendRate=30\n");
        assert_eq!(py_repr(r"C:\a\b.ini"), r"'C:\\a\\b.ini'");
    }
}
