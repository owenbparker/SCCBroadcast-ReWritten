//! HTTP calls the shell makes (the Python `urllib.request.urlopen` and
//! `_direct.open`): to this PC's parts, the GFX Engine, other PCs, GitHub.
//! Blocking, always with a timeout; an HTTP error status is an
//! [`Error::Http`] with its body (the Python `HTTPError`), anything else an
//! [`Error::Net`] worded like Python's `e.reason`.

use scc_core::pyjson;
use serde_json::{Map, Value};
use std::sync::OnceLock;
use std::time::Duration;

#[derive(Debug)]
pub enum Error {
    /// The server answered with this status (and body).
    Http { code: u16, body: Vec<u8> },
    /// No answer: refused, timed out, no such host ("[Errno 111] Connection refused").
    Net(String),
}

impl Error {
    /// `json.loads(e.read()).get("error")` of an HTTP error, if there is one.
    pub fn error_text(&self) -> Option<String> {
        match self {
            Error::Http { body, .. } => {
                let v = pyjson::loads(&String::from_utf8_lossy(body)).ok()?;
                match v.get("error") {
                    Some(Value::Null) | None => None,
                    Some(Value::String(s)) if s.is_empty() => None,
                    Some(e) => Some(pyjson::py_str(e)),
                }
            }
            Error::Net(_) => None,
        }
    }

    pub fn code(&self) -> Option<u16> {
        match self {
            Error::Http { code, .. } => Some(*code),
            Error::Net(_) => None,
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Http { code, .. } => write!(f, "HTTP Error {}", code),
            Error::Net(s) => f.write_str(s),
        }
    }
}

/// Python's wording of an OSError (`[Errno 111] Connection refused`).
pub fn py_oserror(e: &std::io::Error) -> String {
    let msg = e.to_string();
    let msg = match msg.find(" (os error") {
        Some(i) => msg[..i].to_string(),
        None => msg,
    };
    match e.raw_os_error() {
        #[cfg(windows)]
        Some(n) => format!("[WinError {}] {}", n, msg.trim_end_matches('.')),
        #[cfg(not(windows))]
        Some(n) => format!("[Errno {}] {}", n, msg),
        None => {
            if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) {
                "timed out".into()
            } else {
                msg
            }
        }
    }
}

fn from_ureq(e: ureq::Error) -> Error {
    Error::Net(match e {
        ureq::Error::Io(io) => py_oserror(&io),
        ureq::Error::Timeout(_) => "timed out".into(),
        ureq::Error::HostNotFound => {
            if cfg!(windows) {
                "[Errno 11001] getaddrinfo failed".into()
            } else {
                "[Errno -2] Name or service not known".into()
            }
        }
        ureq::Error::ConnectionFailed => {
            if cfg!(windows) {
                "[WinError 10061] No connection could be made because the target machine actively refused it".into()
            } else {
                "[Errno 111] Connection refused".into()
            }
        }
        other => other.to_string(),
    })
}

/// This PC and the LAN: never through a proxy.
pub fn direct() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| {
        ureq::Agent::config_builder()
            .proxy(None)
            .http_status_as_error(false)
            .user_agent("Python-urllib/3.12")
            .build()
            .new_agent()
    })
}

/// The internet (GitHub): the system's proxy settings, like urlopen.
#[allow(deprecated)] // ring has no post-quantum key exchange; fine here
pub fn web() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| {
        ureq::Agent::config_builder()
            .proxy(ureq::Proxy::try_from_env())
            .http_status_as_error(false)
            // ring, like the rest of the workspace (aws-lc needs a C
            // toolchain with windows.h to build for Windows).
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .provider(ureq::tls::TlsProvider::Rustls)
                    .unversioned_rustls_crypto_provider(std::sync::Arc::new(rustls::crypto::ring::default_provider()))
                    .build(),
            )
            .build()
            .new_agent()
    })
}

/// A reply: status, headers (lower-case names), the body as a reader.
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: ureq::Body,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    pub fn bytes(mut self, limit: u64) -> Result<Vec<u8>, Error> {
        self.body.with_config().limit(limit).read_to_vec().map_err(from_ureq)
    }
}

/// What to send.
pub enum Send<'a> {
    None,
    Bytes(&'a [u8]),
}

/// `urlopen(Request(url, data, headers, method))`: an error status is an `Err`.
pub fn open(
    agent: &ureq::Agent,
    method: &str,
    url: &str,
    body: Send,
    headers: &[(&str, &str)],
    timeout: f64,
) -> Result<Reply, Error> {
    let t = Some(Duration::from_secs_f64(timeout.max(0.05)));
    let resp = match body {
        Send::None if method == "GET" => {
            let mut r = agent.get(url).config().timeout_global(t).build();
            for (k, v) in headers {
                r = r.header(*k, *v);
            }
            r.call()
        }
        Send::None => {
            let mut r = agent.post(url).config().timeout_global(t).build();
            for (k, v) in headers {
                r = r.header(*k, *v);
            }
            r.send_empty()
        }
        Send::Bytes(b) => {
            let mut r = agent.post(url).config().timeout_global(t).build();
            for (k, v) in headers {
                r = r.header(*k, *v);
            }
            r.send(b)
        }
    }
    .map_err(from_ureq)?;
    let status = resp.status().as_u16();
    let hdrs = resp
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_ascii_lowercase(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
        .collect();
    let body = resp.into_body();
    let reply = Reply { status, headers: hdrs, body };
    if !(200..300).contains(&status) {
        let body = reply.bytes(1 << 20).unwrap_or_default();
        return Err(Error::Http { code: status, body });
    }
    Ok(reply)
}

/// `json.loads(r.read().decode() or "{}")`.
pub fn json_of(body: &[u8]) -> Result<Value, Error> {
    let text = String::from_utf8_lossy(body);
    if text.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    pyjson::loads(&text).map_err(|e| Error::Net(pyjson::loads_error(&text).unwrap_or_else(|| e.to_string())))
}

/// GET url as JSON (this PC / the LAN).
pub fn get_json(url: &str, timeout: f64) -> Result<Value, Error> {
    let r = open(direct(), "GET", url, Send::None, &[], timeout)?;
    json_of(&r.bytes(64 << 20)?)
}

/// POST JSON, the reply as JSON (this PC / the LAN).
pub fn post_json(url: &str, body: &Value, timeout: f64) -> Result<Value, Error> {
    let data = pyjson::dumps(body);
    let r = open(direct(), "POST", url, Send::Bytes(data.as_bytes()), &[("Content-Type", "application/json")], timeout)?;
    json_of(&r.bytes(64 << 20)?)
}

/// Can this PC connect to host:port within `timeout` seconds?
pub fn reachable(host: &str, port: u16, timeout: f64) -> bool {
    use std::net::ToSocketAddrs;
    let Ok(addrs) = (host, port).to_socket_addrs() else { return false };
    for a in addrs {
        if std::net::TcpStream::connect_timeout(&a, Duration::from_secs_f64(timeout)).is_ok() {
            return true;
        }
    }
    false
}

/// GET url, the whole body (this PC / the LAN).
pub fn get_bytes(url: &str, timeout: f64) -> Result<Vec<u8>, Error> {
    open(direct(), "GET", url, Send::None, &[], timeout)?.bytes(256 << 20)
}
