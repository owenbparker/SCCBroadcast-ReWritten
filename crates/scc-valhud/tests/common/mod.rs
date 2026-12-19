//! Shared helpers for the VALORANT HUD's tests: a HudApp on a temporary
//! data folder (stopped when dropped) and a tiny HTTP client.
#![allow(dead_code)]

use scc_valhud::app::HudApp;
use scc_valhud::config::{self, Dirs};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

pub struct T {
    pub app: Arc<HudApp>,
    pub dir: tempfile::TempDir,
}

impl Drop for T {
    fn drop(&mut self) {
        self.app.stop();
    }
}

/// A HudApp with its own data folder (`HudApp(Config(tmp/config.json))`).
pub fn app_with(cfg: Value) -> T {
    let t = app_engine(cfg);
    t.app.engine.stop();
    t
}

/// The same, with its GFX Engine link running.
pub fn app_engine(cfg: Value) -> T {
    let dir = tempfile::tempdir().unwrap();
    let store = config::open(&dir.path().join("config.json"));
    let mut cfg = cfg;
    if cfg.get("output_dir").is_none() {
        cfg["output_dir"] = json!(dir.path().join("out").to_string_lossy());
    }
    store.update(&cfg).unwrap();
    let app = HudApp::new(store, Dirs::new(dir.path().to_path_buf(), config::web_dir()), None);
    T { app, dir }
}

pub fn app() -> T {
    app_with(json!({}))
}

/// A free TCP port on this PC.
pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| panic!("not JSON ({e}): {}", self.text()))
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

pub fn request(port: u16, method: &str, path: &str, body: Option<&[u8]>) -> Reply {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(15))).unwrap();
    let body = body.unwrap_or(b"");
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(body).unwrap();
    let mut raw = Vec::new();
    let _ = s.read_to_end(&mut raw);
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("no reply");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
        .collect();
    let mut body = raw[split + 4..].to_vec();
    if headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.contains("chunked")) {
        body = unchunk(&body);
    }
    Reply { status, headers, body }
}

fn unchunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(nl) = b.windows(2).position(|w| w == b"\r\n") else { break };
        let n = usize::from_str_radix(String::from_utf8_lossy(&b[..nl]).trim(), 16).unwrap_or(0);
        if n == 0 {
            break;
        }
        out.extend_from_slice(&b[nl + 2..nl + 2 + n]);
        b = &b[nl + 2 + n + 2..];
    }
    out
}

pub fn get(port: u16, path: &str) -> Reply {
    request(port, "GET", path, None)
}

/// GET, following redirects on this server: (the final path, the reply).
pub fn get_follow(port: u16, path: &str) -> (String, Reply) {
    let mut path = path.to_string();
    for _ in 0..5 {
        let r = get(port, &path);
        if (300..400).contains(&r.status) {
            let loc = r.header("location").unwrap().to_string();
            path = match loc.find("://") {
                Some(i) => loc[i + 3..].find('/').map(|j| loc[i + 3 + j..].to_string()).unwrap_or("/".into()),
                None => loc,
            };
            continue;
        }
        return (path, r);
    }
    panic!("too many redirects")
}

pub fn post(port: u16, path: &str, body: &Value) -> Value {
    let r = request(port, "POST", path, Some(body.to_string().as_bytes()));
    assert_eq!(r.status, 200, "{path}: {}", r.text());
    r.json()
}

/// A server-sent event stream (GET path), read a line at a time.
pub struct Stream {
    pub reader: std::io::BufReader<TcpStream>,
    pub headers: Vec<(String, String)>,
}

impl Stream {
    pub fn open(port: u16, path: &str) -> Stream {
        use std::io::BufRead;
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").as_bytes()).unwrap();
        let mut reader = std::io::BufReader::new(s);
        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                headers.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
        Stream { reader, headers }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// The next raw line; None when the stream ended (or failed).
    pub fn line(&mut self) -> Option<String> {
        use std::io::BufRead;
        let mut buf = Vec::new();
        match self.reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(String::from_utf8_lossy(&buf).into_owned()),
        }
    }

    /// The next `data:` line as JSON (chunked framing lines skipped).
    pub fn event(&mut self) -> Value {
        loop {
            let line = self.line().expect("stream ended");
            if let Some(i) = line.find("data: ") {
                return serde_json::from_str(line[i + 6..].trim_end()).unwrap();
            }
        }
    }
}

/// How many threads this process has (Linux: /proc/self/task).
pub fn thread_count() -> usize {
    std::fs::read_dir("/proc/self/task").map(|d| d.count()).unwrap_or(0)
}
