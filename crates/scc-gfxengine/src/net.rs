//! HTTP calls the engine makes (urllib in the Python): data sources on the
//! internet, Adobe Fonts kits, other engines on the network. Errors are said
//! as urllib's `getattr(e, "reason", e)` would.

use scc_shared::enginelink::{py_oserror, NetErr};
use std::sync::OnceLock;
use std::time::Duration;

/// The agent for the internet (the system's proxy from the environment,
/// like urllib), statuses as replies.
#[allow(deprecated)] // ring has no post-quantum key exchange; fine here
pub fn agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| {
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .user_agent("Python-urllib/3.13")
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

/// The agent for other PCs on the network (never a proxy).
pub fn lan_agent() -> &'static ureq::Agent {
    scc_shared::enginelink::agent()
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

/// A GET: (body, Content-Type). A status that isn't 2xx is `HTTPError`.
pub fn get(agent: &ureq::Agent, url: &str, headers: &[(&str, &str)], timeout: f64) -> Result<(Vec<u8>, String), NetErr> {
    let mut req = agent.get(url).config().timeout_global(Some(Duration::from_secs_f64(timeout))).build();
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = req.call().map_err(from_ureq)?;
    let code = resp.status().as_u16();
    let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let body = resp.into_body().with_config().limit(512 * 1024 * 1024).read_to_vec().map_err(from_ureq)?;
    if !(200..300).contains(&code) {
        return Err(NetErr::Http { code, reason: reason_of(code), body });
    }
    Ok((body, ctype))
}

/// A POST of bytes: (status, body). Statuses are replies (the caller decides).
pub fn post(agent: &ureq::Agent, url: &str, headers: &[(&str, String)], body: &[u8], timeout: f64) -> Result<(u16, Vec<u8>), NetErr> {
    let mut req = agent.post(url).config().timeout_global(Some(Duration::from_secs_f64(timeout))).build();
    for (k, v) in headers {
        req = req.header(*k, v.as_str());
    }
    let resp = req.send(body).map_err(from_ureq)?;
    let code = resp.status().as_u16();
    let data = resp.into_body().with_config().limit(512 * 1024 * 1024).read_to_vec().map_err(from_ureq)?;
    Ok((code, data))
}
