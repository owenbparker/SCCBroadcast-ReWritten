//! HTTP calls the HUD makes (urllib in the Python): valorant-api.com and
//! Riot's servers, the Riot Client's own API on 127.0.0.1 (its certificate
//! is its own: not checked, as the Python's `_create_unverified_context`),
//! and other PCs' HUDs on the network (never a proxy).

pub use scc_shared::enginelink::NetErr;
use scc_shared::enginelink::py_oserror;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[allow(deprecated)] // (ring: no post-quantum key exchange; fine here)
fn tls(verify: bool) -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .disable_verification(!verify)
        .build()
}

/// The internet with the system's proxy (urllib's default opener).
pub fn web() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| {
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .user_agent("Python-urllib/3.13")
            .tls_config(tls(true))
            .build()
            .new_agent()
    })
}

/// Straight there, never a proxy (`ProxyHandler({})`); `insecure`: the
/// certificate isn't checked (the Riot Client's local API, another PC's HUD).
pub fn direct(insecure: bool) -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    static B: OnceLock<ureq::Agent> = OnceLock::new();
    let make = move || {
        ureq::Agent::config_builder()
            .proxy(None)
            .http_status_as_error(false)
            .user_agent("Python-urllib/3.13")
            .tls_config(tls(!insecure))
            .build()
            .new_agent()
    };
    if insecure {
        B.get_or_init(make)
    } else {
        A.get_or_init(make)
    }
}

pub fn from_ureq(e: ureq::Error) -> NetErr {
    match e {
        ureq::Error::Io(io) => NetErr::Io(py_oserror(&io)),
        ureq::Error::Timeout(_) => NetErr::Io("timed out".into()),
        ureq::Error::HostNotFound => NetErr::Io(if cfg!(windows) {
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

pub fn reason_of(code: u16) -> String {
    ureq::http::StatusCode::from_u16(code).ok().and_then(|s| s.canonical_reason()).unwrap_or("").to_string()
}

/// One request: the body of a 2xx reply, else `HTTPError` (with its code).
pub fn request(
    agent: &ureq::Agent,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout: f64,
) -> Result<Vec<u8>, NetErr> {
    let t = Some(Duration::from_secs_f64(timeout));
    let resp = match (method, body) {
        ("GET", _) => {
            let mut r = agent.get(url).config().timeout_global(t).build();
            for (k, v) in headers {
                r = r.header(k.as_str(), v.as_str());
            }
            r.call()
        }
        (m, b) => {
            let mut r = match m {
                "PUT" => agent.put(url),
                _ => agent.post(url),
            }
            .config()
            .timeout_global(t)
            .build();
            for (k, v) in headers {
                r = r.header(k.as_str(), v.as_str());
            }
            r.send(b.unwrap_or(&[]))
        }
    }
    .map_err(from_ureq)?;
    let code = resp.status().as_u16();
    let data = resp.into_body().with_config().limit(64 * 1024 * 1024).read_to_vec().map_err(from_ureq)?;
    if !(200..300).contains(&code) {
        return Err(NetErr::Http { code, reason: reason_of(code), body: data });
    }
    Ok(data)
}

/// A GET's bytes (`insecure`: straight there, certificate not checked;
/// else the internet through the system's proxy), the error as text.
pub fn get_bytes(url: &str, timeout: f64, insecure: bool) -> Result<Vec<u8>, String> {
    let agent = if insecure { direct(true) } else { web() };
    request(agent, "GET", url, &[], None, timeout).map_err(|e| e.to_string())
}
