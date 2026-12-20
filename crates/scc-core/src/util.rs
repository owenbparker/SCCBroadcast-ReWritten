//! Small Python-isms the ports need again and again.

use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

/// `time.time()`.
pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// `time.monotonic()` (seconds since the app started).
pub fn monotonic() -> f64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// `time.strftime(fmt)` in local time (chrono's format codes are Python's
/// for everything the app uses: %Y %m %d %H %M %S %a %b %A %B %p %I %j).
pub fn strftime(fmt: &str) -> String {
    chrono::Local::now().format(fmt).to_string()
}

/// `urllib.parse.unquote`.
pub fn unquote(s: &str) -> String {
    percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned()
}

/// `urllib.parse.quote(s, safe="/")`.
pub fn quote(s: &str) -> String {
    quote_safe(s, "/")
}

/// `urllib.parse.quote(s, safe=safe)`.
pub fn quote_safe(s: &str, safe: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || "_.-~".contains(c) || safe.contains(c) {
            out.push(c);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// A JSON value as a string the way Python code does `str(x or "")`.
pub fn s(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Bool(false) => String::new(),
        other => crate::pyjson::py_str(other),
    }
}

/// `int(x)` of a JSON value (numbers, numeric strings), else `default`.
pub fn int(v: &Value, default: i64) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.trunc() as i64)).unwrap_or(default),
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(default),
        Value::Bool(b) => *b as i64,
        _ => default,
    }
}

/// `float(x)` of a JSON value, else `default`.
pub fn float(v: &Value, default: f64) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(default),
        Value::String(s) => s.trim().parse::<f64>().unwrap_or(default),
        Value::Bool(b) => *b as i64 as f64,
        _ => default,
    }
}

/// A JSON object getter that never panics: `obj.get(key)` or Null.
pub fn get<'a>(v: &'a Value, key: &str) -> &'a Value {
    static NULL: Value = Value::Null;
    v.get(key).unwrap_or(&NULL)
}

/// Is this a request from this PC (`127.x`, `::1`, `::ffff:127.x`)?
pub fn is_local(addr: &str) -> bool {
    addr == "::1" || addr.starts_with("127.") || addr.starts_with("::ffff:127.") || addr == "localhost"
}

/// This PC's LAN address as other PCs see it (the address used to reach the
/// internet; no packet is sent), or 127.0.0.1.
pub fn lan_ip() -> String {
    use std::net::UdpSocket;
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("10.255.255.255:1")?;
            s.local_addr()
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quoting() {
        assert_eq!(quote("a b/c&é"), "a%20b/c%26%C3%A9");
        assert_eq!(unquote("a%20b%2F"), "a b/");
        assert_eq!(int(&serde_json::json!("12"), 0), 12);
        assert_eq!(int(&serde_json::json!(3.9), 0), 3);
    }
}
