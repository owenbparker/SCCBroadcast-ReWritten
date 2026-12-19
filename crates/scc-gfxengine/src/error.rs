//! The Python exceptions the engine's request handler turns into replies:
//! `KeyError` ("Missing or unknown: 'x'", 400), `ValueError` / `TypeError` /
//! `OSError` (their message, 400), `Paired` (409 with a code and the engine's
//! id) and `share.KeyNeeded` (400, code "key_needed").

use serde_json::Value;

#[derive(Debug, Clone)]
pub enum Error {
    /// `KeyError(msg)`.
    Key(String),
    /// `ValueError(msg)` (also TypeError, OSError, RuntimeError: said as they are).
    Value(String),
    /// `Paired(msg, code)`: "wrong_engine" or "taken".
    Paired(String, String),
    /// `share.KeyNeeded(msg)`.
    KeyNeeded(String),
}

pub type R<T> = Result<T, Error>;

impl Error {
    /// `str(e)` (a KeyError's is its argument's repr: `'No such graphic'`).
    pub fn message(&self) -> String {
        match self {
            Error::Key(k) => py_repr(k),
            Error::Value(m) | Error::Paired(m, _) | Error::KeyNeeded(m) => m.clone(),
        }
    }

    /// `e.args[0]` (a KeyError's message without the quotes).
    pub fn arg(&self) -> String {
        match self {
            Error::Key(k) | Error::Value(k) | Error::Paired(k, _) | Error::KeyNeeded(k) => k.clone(),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Value(io_message(&e))
    }
}

impl From<zip::result::ZipError> for Error {
    fn from(e: zip::result::ZipError) -> Error {
        match e {
            zip::result::ZipError::Io(io) => Error::Value(io_message(&io)),
            zip::result::ZipError::FileNotFound => Error::Key("There is no item named in the archive".into()),
            other => Error::Value(format!("File is not a zip file ({})", other)),
        }
    }
}

/// An OSError's text the way Python says it (`[Errno 2] No such file or directory`).
pub fn io_message(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(n) => {
            let s = e.to_string();
            let desc = s.split(" (os error").next().unwrap_or(&s).to_string();
            format!("[Errno {}] {}", n, desc)
        }
        None => e.to_string(),
    }
}

pub fn key(msg: impl Into<String>) -> Error {
    Error::Key(msg.into())
}

pub fn val(msg: impl Into<String>) -> Error {
    Error::Value(msg.into())
}

/// Python's `repr(str)`.
pub fn py_repr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

/// `body[k]`: the value, or KeyError(k).
pub fn need<'a>(body: &'a Value, k: &str) -> R<&'a Value> {
    body.get(k).ok_or_else(|| Error::Key(k.to_string()))
}

/// `body[k]` as text (`str` keys the Python indexes compare as they are).
pub fn need_str(body: &Value, k: &str) -> R<String> {
    let v = need(body, k)?;
    Ok(match v {
        Value::String(s) => s.clone(),
        other => scc_core::pyjson::py_str(other),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reprs() {
        assert_eq!(py_repr("No such graphic"), "'No such graphic'");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(Error::Key("id".into()).message(), "'id'");
    }
}
