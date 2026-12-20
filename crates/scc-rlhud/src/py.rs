//! Small Python-isms the Rocket League HUD's port needs (on top of
//! `scc_core::pyjson` / `scc_core::util`): `round()`, `int()`, `x or y`,
//! `==` between JSON numbers, `.get()` on things that may not be dicts.

use scc_core::pyjson::truthy;
use serde_json::{Map, Value};

static NULL: Value = Value::Null;

/// `round(x)`: half to even, as an int.
pub fn round0(x: f64) -> i64 {
    if !x.is_finite() {
        return 0;
    }
    format!("{:.0}", x).parse::<f64>().unwrap_or(0.0) as i64
}

/// `round(x, n)` (Python's correctly rounded result, the same digits as
/// Rust's fixed-precision formatting).
pub fn round_n(x: f64, n: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{:.*}", n, x).parse::<f64>().unwrap_or(x)
}

/// A float as JSON (`json.dumps(float)`).
pub fn fnum(x: f64) -> Value {
    serde_json::Number::from_f64(x).map(Value::Number).unwrap_or(Value::Null)
}

/// `x or y`.
pub fn or<'a>(x: &'a Value, y: &'a Value) -> &'a Value {
    if truthy(x) {
        x
    } else {
        y
    }
}

/// `d.get(k)` of a value that may not be a dict (then None).
pub fn get<'a>(v: &'a Value, k: &str) -> &'a Value {
    v.get(k).unwrap_or(&NULL)
}

/// `d.get(k, default)` (a key that's there with null stays null).
pub fn get_or(v: &Value, k: &str, default: Value) -> Value {
    match v.get(k) {
        Some(x) => x.clone(),
        None => default,
    }
}

/// `(d.get(k) or {})` when it's a dict.
pub fn obj<'a>(v: &'a Value, k: &str) -> &'a Value {
    static EMPTY: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    let e = EMPTY.get_or_init(|| Value::Object(Map::new()));
    match v.get(k) {
        Some(x) if x.is_object() => x,
        _ => e,
    }
}

/// `str(x or "")`.
pub fn s(v: &Value) -> String {
    scc_core::util::s(v)
}

/// Python `==` between a JSON value and an int (0 == 0.0 == False).
pub fn eq_int(v: &Value, i: i64) -> bool {
    match v {
        Value::Number(n) => n.as_f64() == Some(i as f64),
        Value::Bool(b) => (*b as i64) == i,
        _ => false,
    }
}

/// `v in (0, 1)`: the team index, when it is one.
pub fn team_of(v: &Value) -> Option<usize> {
    if eq_int(v, 0) {
        Some(0)
    } else if eq_int(v, 1) {
        Some(1)
    } else {
        None
    }
}

/// Python `a == b` for JSON values (numbers by value).
pub fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Number(x), Value::Bool(y)) | (Value::Bool(y), Value::Number(x)) => x.as_f64() == Some(*y as i64 as f64),
        _ => a == b,
    }
}

/// `int(x)` (None when Python would raise).
pub fn int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Value::Bool(b) => Some(*b as i64),
        Value::String(s) => s.trim().replace('_', "").parse::<i64>().ok(),
        _ => None,
    }
}

/// `float(x)` (None when Python would raise).
pub fn float(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(*b as i64 as f64),
        Value::String(s) => {
            let t = s.trim().to_ascii_lowercase();
            match t.as_str() {
                "inf" | "+inf" | "infinity" | "+infinity" => Some(f64::INFINITY),
                "-inf" | "-infinity" => Some(f64::NEG_INFINITY),
                "nan" | "+nan" | "-nan" => Some(f64::NAN),
                _ => t.replace('_', "").parse::<f64>().ok(),
            }
        }
        _ => None,
    }
}

/// `int(x or 0)`.
pub fn int0(v: &Value) -> i64 {
    if truthy(v) {
        int(v).unwrap_or(0)
    } else {
        0
    }
}

/// Python's type name of a JSON value (for "'list' object has no attribute 'get'").
pub fn type_name(v: &Value) -> &'static str {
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

/// A number as Python sorts it (None/other: 0; only numbers come here).
pub fn num(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::Bool(b) => *b as i64 as f64,
        _ => 0.0,
    }
}

/// `base64.b64decode(data)` (Python's: non-alphabet characters dropped, padding checked).
pub fn b64decode(text: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    if !text.is_ascii() {
        return Err("string argument should contain only ASCII characters".into());
    }
    let clean: String = text.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '/' || *c == '=').collect();
    let body: String = clean.trim_end_matches('=').chars().filter(|c| *c != '=').collect();
    let n = body.len();
    if n % 4 == 1 {
        return Err(format!(
            "Invalid base64-encoded string: number of data characters ({}) cannot be 1 more than a multiple of 4",
            n
        ));
    }
    let pad = (4 - n % 4) % 4;
    let have_pad = clean.len() - clean.trim_end_matches('=').len();
    if have_pad < pad {
        return Err("Incorrect padding".into());
    }
    base64::engine::general_purpose::STANDARD_NO_PAD.decode(body.as_bytes()).map_err(|e| e.to_string())
}

/// Python's `repr()` of a JSON value (`'x'`, `None`, `3`).
pub fn repr(v: &Value) -> String {
    match v {
        Value::String(s) => {
            if s.contains('\'') && !s.contains('"') {
                format!("\"{}\"", s.replace('\\', "\\\\"))
            } else {
                format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
            }
        }
        Value::Null => "None".into(),
        other => scc_core::pyjson::py_str(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rounding_is_pythons() {
        assert_eq!(round0(2.5), 2);
        assert_eq!(round0(3.5), 4);
        assert_eq!(round0(-0.5), 0);
        assert_eq!(round_n(0.25, 1), 0.2);
        assert_eq!(round_n(2.675, 2), 2.67);
        assert_eq!(round_n(101.45, 1), 101.5);
    }

    #[test]
    fn equality() {
        assert!(eq_int(&json!(0.0), 0));
        assert!(eq_int(&json!(false), 0));
        assert!(!eq_int(&json!("0"), 0));
        assert_eq!(team_of(&json!(1)), Some(1));
        assert_eq!(team_of(&json!(2)), None);
        assert_eq!(int(&json!("74")), Some(74));
        assert_eq!(int(&json!(74.9)), Some(74));
    }
}
