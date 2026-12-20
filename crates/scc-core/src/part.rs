//! What the app (the `sccbe` binary) needs from each part: the Python
//! `sccbe/parts.py` interface.
//!
//! A part crate exposes `pub fn start() -> anyhow::Result<Arc<dyn PartApp>>`:
//! it loads its settings from `data/<folder>`, starts its HTTP server on its
//! usual port (the port in its settings, like the Python `config.py`) and its
//! background threads, and returns. An `io::ErrorKind::AddrInUse` error means
//! the port is taken (the app tells the user to close the old app).

use std::sync::Arc;

pub trait PartApp: Send + Sync {
    /// The port its pages are on now.
    fn port(&self) -> u16;
    /// Its version (the app's).
    fn version(&self) -> String {
        crate::VERSION.to_string()
    }
    /// Why updating now would interrupt something ("A match is being
    /// read"), or None.
    fn busy(&self) -> Option<String> {
        None
    }
    /// Stops its server and threads (and closes its windows).
    fn stop(&self);
    /// Settings > Performance is open: say how it's doing (`perf.py`), as a
    /// JSON object, or Null.
    fn perf(&self) -> serde_json::Value {
        serde_json::Value::Null
    }
}

pub type StartFn = fn() -> anyhow::Result<Arc<dyn PartApp>>;

/// Is this error "the port is already in use"?
pub fn port_taken(e: &anyhow::Error) -> bool {
    if let Some(io) = e.downcast_ref::<std::io::Error>() {
        return io.kind() == std::io::ErrorKind::AddrInUse
            || io.kind() == std::io::ErrorKind::PermissionDenied
            || matches!(io.raw_os_error(), Some(98) | Some(48) | Some(10048) | Some(10013));
    }
    let s = e.to_string();
    ["Errno 98", "Errno 48", "10048", "10013", "Address already in use", "address in use"]
        .iter()
        .any(|t| s.contains(t))
}
