//! HTTP calls the HUD makes, as Python's urllib did them: to the game's own
//! APIs on this PC (Live Client Data, Replay, the League client: https with
//! their own self-signed certificates, accepted), to other PCs on the
//! network (never through a proxy) and to the web (Data Dragon).
//!
//! Errors are worded as urllib's (`[Errno 111] Connection refused`, `timed
//! out`), since the control panel shows them.

use scc_core::pyjson::dumps;
use serde_json::{Map, Value};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// What a call failed with, as urllib says it.
#[derive(Debug, Clone)]
pub enum NetErr {
    /// `HTTPError`: a status that isn't 2xx.
    Http { code: u16, reason: String, body: Vec<u8> },
    /// `URLError` (its reason).
    Io(String),
    /// The reply wasn't JSON (`json.loads`' message).
    Json(String),
}

impl NetErr {
    /// `getattr(e, "reason", e)`.
    pub fn reason(&self) -> String {
        match self {
            NetErr::Http { reason, .. } => reason.clone(),
            NetErr::Io(s) | NetErr::Json(s) => s.clone(),
        }
    }
    pub fn code(&self) -> Option<u16> {
        match self {
            NetErr::Http { code, .. } => Some(*code),
            _ => None,
        }
    }
}

impl std::fmt::Display for NetErr {
    /// `str(e)`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NetErr::Http { code, reason, .. } => write!(f, "HTTP Error {}: {}", code, reason),
            NetErr::Io(s) => write!(f, "<urlopen error {}>", s),
            NetErr::Json(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for NetErr {}

fn from_ureq(e: ureq::Error) -> NetErr {
    match e {
        ureq::Error::Io(io) => NetErr::Io(scc_shared::enginelink::py_oserror(&io)),
        ureq::Error::Timeout(_) => NetErr::Io("timed out".into()),
        ureq::Error::HostNotFound => NetErr::Io(if cfg!(windows) {
            "[Errno 11001] getaddrinfo failed".into()
        } else {
            "[Errno -2] Name or service not known".into()
        }),
        ureq::Error::ConnectionFailed => NetErr::Io(refused().into()),
        other => NetErr::Io(other.to_string()),
    }
}

/// What urllib says when nothing listens there.
pub fn refused() -> &'static str {
    if cfg!(windows) {
        "[WinError 10061] No connection could be made because the target machine actively refused it"
    } else {
        "[Errno 111] Connection refused"
    }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    static P: OnceLock<Arc<rustls::crypto::CryptoProvider>> = OnceLock::new();
    #[allow(deprecated)]
    P.get_or_init(|| Arc::new(rustls::crypto::ring::default_provider())).clone()
}

fn tls(verify: bool) -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(provider())
        .root_certs(ureq::tls::RootCerts::WebPki)
        .disable_verification(!verify)
        .build()
}

fn build(proxy: Option<ureq::Proxy>, verify: bool) -> ureq::Agent {
    ureq::Agent::config_builder()
        .proxy(proxy)
        .http_status_as_error(false)
        .user_agent("Python-urllib/3.13")
        .tls_config(tls(verify))
        .build()
        .new_agent()
}

/// This PC's game APIs (127.0.0.1, their own certificates) and the LAN: no
/// proxy, certificates not checked.
pub fn local_agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| build(None, false))
}

/// `urllib.request.urlopen` with a context that skips checks: the system's
/// proxy settings (HTTPS_PROXY / NO_PROXY), certificates not checked (the
/// Live Client Data API's own, on localhost).
pub fn env_agent_unverified() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| build(ureq::Proxy::try_from_env(), false))
}

/// The web (Data Dragon): the system's proxy settings, certificates checked.
pub fn web_agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| build(ureq::Proxy::try_from_env(), true))
}

/// GET: the bytes of a 2xx reply.
pub fn get(agent: &ureq::Agent, url: &str, headers: &[(&str, &str)], timeout: f64) -> Result<Vec<u8>, NetErr> {
    let mut req = agent.get(url).config().timeout_global(Some(Duration::from_secs_f64(timeout))).build();
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = req.call().map_err(from_ureq)?;
    let code = resp.status().as_u16();
    let body = resp.into_body().with_config().limit(256 * 1024 * 1024).read_to_vec().map_err(from_ureq)?;
    if !(200..300).contains(&code) {
        return Err(NetErr::Http { code, reason: reason_of(code), body });
    }
    Ok(body)
}

/// POST JSON: the bytes of a 2xx reply.
pub fn post(agent: &ureq::Agent, url: &str, body: &Value, timeout: f64) -> Result<Vec<u8>, NetErr> {
    let resp = agent
        .post(url)
        .config()
        .timeout_global(Some(Duration::from_secs_f64(timeout)))
        .build()
        .header("Content-Type", "application/json")
        .send(dumps(body).as_bytes())
        .map_err(from_ureq)?;
    let code = resp.status().as_u16();
    let data = resp.into_body().with_config().limit(64 * 1024 * 1024).read_to_vec().map_err(from_ureq)?;
    if !(200..300).contains(&code) {
        return Err(NetErr::Http { code, reason: reason_of(code), body: data });
    }
    Ok(data)
}

pub fn reason_of(code: u16) -> String {
    ureq::http::StatusCode::from_u16(code).ok().and_then(|s| s.canonical_reason()).unwrap_or("").to_string()
}

/// `json.loads(body)` with Python's error message.
pub fn loads(body: &[u8]) -> Result<Value, NetErr> {
    let text = String::from_utf8_lossy(body);
    let text = text.trim_start_matches('\u{feff}');
    scc_core::pyjson::loads(text)
        .map_err(|e| NetErr::Json(scc_core::pyjson::loads_error(text).unwrap_or_else(|| e.to_string())))
}

/// `json.loads(r.read() or b"{}")`.
pub fn loads_or_empty(body: &[u8]) -> Result<Value, NetErr> {
    if body.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    loads(body)
}

/// cams.py `post_json(url, body)`: POST to another PC on the network.
pub fn post_json(url: &str, body: &Value, timeout: f64) -> Result<Value, NetErr> {
    loads_or_empty(&post(local_agent(), url, body, timeout)?)
}

/// cams.py `get_json(url)`.
pub fn get_json(url: &str, timeout: f64) -> Result<Value, NetErr> {
    loads(&get(local_agent(), url, &[], timeout)?)
}
