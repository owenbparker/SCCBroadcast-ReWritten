//! Python's ways of saying things that the HUD's replies and log repeat
//! (`f"{x:g}"`, `repr(str)`, `hashlib...hexdigest()`, `base64.b64decode`).

use base64::Engine;
use serde_json::Value;

/// `f"{x:g}"`.
pub fn fmt_g(x: f64) -> String {
    if x == 0.0 {
        return "0".into();
    }
    if !x.is_finite() {
        return if x.is_nan() { "nan".into() } else if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let exp = x.abs().log10().floor() as i32;
    if (-4..6).contains(&exp) {
        let decimals = (5 - exp).max(0) as usize;
        let s = format!("{:.*}", decimals, x);
        let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
        s
    } else {
        let s = format!("{:.5e}", x);
        let (m, e) = s.split_once('e').unwrap();
        let m = if m.contains('.') { m.trim_end_matches('0').trim_end_matches('.') } else { m };
        let e: i32 = e.parse().unwrap_or(0);
        format!("{}e{}{:02}", m, if e < 0 { '-' } else { '+' }, e.abs())
    }
}

/// `repr(text)` (Python's quotes and escapes).
pub fn repr_str(text: &str) -> String {
    let q = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(q);
    for c in text.chars() {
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

/// Lower-case hex of bytes (`hexdigest()`).
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

/// `base64.b64decode(data)`: characters outside the alphabet dropped, as
/// Python does by default; bad padding is an error ("Incorrect padding").
pub fn b64decode(data: &Value) -> Result<Vec<u8>, String> {
    let text = match data {
        Value::String(s) => s.clone(),
        other => {
            return Err(format!(
                "argument should be a bytes-like object or ASCII string, not '{}'",
                match other {
                    Value::Null => "NoneType",
                    Value::Bool(_) => "bool",
                    Value::Number(n) if n.is_f64() => "float",
                    Value::Number(_) => "int",
                    Value::Array(_) => "list",
                    _ => "dict",
                }
            ))
        }
    };
    if !text.is_ascii() {
        return Err("string argument should contain only ASCII characters".into());
    }
    let mut clean: String = text.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '/' || *c == '=').collect();
    // (padding: what's after the first "=" run is dropped as Python's binascii does when the quad is complete)
    let body: String = clean.chars().filter(|c| *c != '=').collect();
    let pads = clean.len() - body.len();
    if body.len() % 4 == 1 || (body.len() % 4 != 0 && pads < (4 - body.len() % 4)) {
        if body.len() % 4 == 1 {
            return Err(format!(
                "Invalid base64-encoded string: number of data characters ({}) cannot be 1 more than a multiple of 4",
                body.len()
            ));
        }
        return Err("Incorrect padding".into());
    }
    clean = body;
    base64::engine::general_purpose::STANDARD_NO_PAD.decode(clean.as_bytes()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formats() {
        assert_eq!(fmt_g(4.0), "4");
        assert_eq!(fmt_g(2.5), "2.5");
        assert_eq!(fmt_g(0.1), "0.1");
        assert_eq!(fmt_g(1234567.0), "1.23457e+06");
        assert_eq!(repr_str("demo2"), "'demo2'");
        assert_eq!(b64decode(&Value::String("aGk=".into())).unwrap(), b"hi");
        assert_eq!(b64decode(&Value::String("aGk".into())).unwrap_err(), "Incorrect padding");
    }
}

/// A Python exception as the readers' loops show it (`f"Read error: {e!r}"`)
/// and the handlers answer it (`str(e)`).
#[derive(Clone, Debug, PartialEq)]
pub struct PyErr {
    pub kind: &'static str,
    pub msg: String,
}

impl PyErr {
    pub fn new(kind: &'static str, msg: impl Into<String>) -> PyErr {
        PyErr { kind, msg: msg.into() }
    }
    pub fn value(msg: impl Into<String>) -> PyErr {
        PyErr::new("ValueError", msg)
    }
    pub fn type_(msg: impl Into<String>) -> PyErr {
        PyErr::new("TypeError", msg)
    }
    /// `KeyError(key)`.
    pub fn key(key: &str) -> PyErr {
        PyErr::new("KeyError", key)
    }
    /// `KeyError(None)` (a key that isn't a string: shown as it is).
    pub fn key_none() -> PyErr {
        PyErr::new("KeyError*", "None")
    }
    /// `repr(e)`: `ValueError("not a colour: 'x'")`, `KeyError('x')`.
    pub fn repr(&self) -> String {
        if self.kind == "KeyError*" {
            return format!("KeyError({})", self.msg);
        }
        format!("{}({})", self.kind, repr_str(&self.msg))
    }
}

impl std::fmt::Display for PyErr {
    /// `str(e)` (a KeyError shows its key's repr).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.kind == "KeyError" {
            write!(f, "{}", repr_str(&self.msg))
        } else {
            write!(f, "{}", self.msg)
        }
    }
}

impl From<PyErr> for String {
    fn from(e: PyErr) -> String {
        e.to_string()
    }
}

/// Python's type name of a JSON value.
pub fn type_name(v: &Value) -> &'static str {
    type_name_of(v)
}

/// `d[key]` (KeyError when missing).
pub fn item<'a>(d: &'a Value, key: &str) -> Result<&'a Value, PyErr> {
    match d {
        Value::Object(o) => o.get(key).ok_or_else(|| PyErr::key(key)),
        Value::Array(_) => Err(PyErr::type_("list indices must be integers or slices, not str")),
        Value::String(_) => Err(PyErr::type_("string indices must be integers, not 'str'")),
        other => Err(PyErr::type_(format!("'{}' object is not subscriptable", type_name(other)))),
    }
}

/// `float(v)` with Python's errors.
pub fn to_float(v: &Value) -> Result<f64, PyErr> {
    match v {
        Value::Number(n) => Ok(n.as_f64().unwrap_or(0.0)),
        Value::Bool(b) => Ok(*b as i64 as f64),
        Value::String(s) => {
            let t = s.trim().replace('_', "");
            match t.to_ascii_lowercase().as_str() {
                "inf" | "+inf" | "infinity" | "+infinity" => return Ok(f64::INFINITY),
                "-inf" | "-infinity" => return Ok(f64::NEG_INFINITY),
                "nan" | "+nan" | "-nan" => return Ok(f64::NAN),
                _ => {}
            }
            t.parse::<f64>().map_err(|_| PyErr::value(format!("could not convert string to float: {}", repr_str(s))))
        }
        other => Err(PyErr::type_(format!("float() argument must be a string or a real number, not '{}'", type_name(other)))),
    }
}

/// `int(v)` with Python's errors (floats truncated).
pub fn to_int(v: &Value) -> Result<i64, PyErr> {
    match v {
        Value::Number(n) => Ok(n.as_i64().unwrap_or_else(|| n.as_f64().map(|f| f.trunc() as i64).unwrap_or(0))),
        Value::Bool(b) => Ok(*b as i64),
        Value::String(s) => {
            let t = s.trim().replace('_', "");
            t.parse::<i64>().map_err(|_| PyErr::value(format!("invalid literal for int() with base 10: {}", repr_str(s))))
        }
        other => Err(PyErr::type_(format!(
            "int() argument must be a string, a bytes-like object or a real number, not '{}'",
            type_name(other)
        ))),
    }
}

/// A number for a comparison (`0 <= x < w`): ints, floats and bools.
pub fn to_num(v: &Value, other: &str) -> Result<f64, PyErr> {
    match v {
        Value::Number(n) => Ok(n.as_f64().unwrap_or(0.0)),
        Value::Bool(b) => Ok(*b as i64 as f64),
        o => Err(PyErr::type_(format!("'<=' not supported between instances of '{}' and '{}'", other, type_name(o)))),
    }
}

/// An OSError about a file, as Python's `str(e)` shows it
/// (`[Errno 13] Permission denied: '/path'`).
pub fn oserror(e: &std::io::Error, path: &std::path::Path) -> PyErr {
    let base = scc_shared::enginelink::py_oserror(e);
    let msg = if e.raw_os_error().is_some() { format!("{}: {}", base, repr_str(&path.to_string_lossy())) } else { base };
    PyErr::new("OSError", msg)
}

fn type_name_of(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `os.path.splitext(name)[0]` of a file name.
pub fn splitext0(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if name[..i].chars().any(|c| c != '.') => &name[..i],
        _ => name,
    }
}
