//! Python's arithmetic and text on JSON values, the way the HUD's Python
//! code did it (`int(x or 0)`, `round()`, sums that stay ints, `repr()`).

use scc_core::pyjson::{py_float, py_str, truthy};
use serde_json::{Number, Value};

/// A Python number: an int stays an int until a float joins it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PyNum {
    I(i64),
    F(f64),
}

impl PyNum {
    pub fn of(v: &Value) -> PyNum {
        match v {
            Value::Number(n) => match n.as_i64() {
                Some(i) => PyNum::I(i),
                None => PyNum::F(n.as_f64().unwrap_or(0.0)),
            },
            Value::Bool(b) => PyNum::I(*b as i64),
            _ => PyNum::I(0),
        }
    }
    /// `x or 0`.
    pub fn or0(v: Option<&Value>) -> PyNum {
        v.map(PyNum::of).unwrap_or(PyNum::I(0))
    }
    pub fn add(self, o: PyNum) -> PyNum {
        match (self, o) {
            (PyNum::I(a), PyNum::I(b)) => PyNum::I(a + b),
            (a, b) => PyNum::F(a.f() + b.f()),
        }
    }
    pub fn f(self) -> f64 {
        match self {
            PyNum::I(i) => i as f64,
            PyNum::F(f) => f,
        }
    }
    pub fn to_value(self) -> Value {
        match self {
            PyNum::I(i) => Value::from(i),
            PyNum::F(f) => fnum(f),
        }
    }
}

/// A float as JSON (always written as a float, `1.0`).
pub fn fnum(f: f64) -> Value {
    Number::from_f64(f).map(Value::Number).unwrap_or(Value::Null)
}

/// `float(x or 0)` of a JSON value (strings parsed; anything else 0).
pub fn float(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::Bool(b)) => *b as i64 as f64,
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// `float(x)` with Python's errors (for request bodies).
pub fn float_strict(v: &Value) -> Result<f64, String> {
    match v {
        Value::Number(n) => Ok(n.as_f64().unwrap_or(0.0)),
        Value::Bool(b) => Ok(*b as i64 as f64),
        Value::String(s) => {
            let t = s.trim().to_ascii_lowercase().replace('_', "");
            match t.as_str() {
                "inf" | "+inf" | "infinity" | "+infinity" => Ok(f64::INFINITY),
                "-inf" | "-infinity" => Ok(f64::NEG_INFINITY),
                "nan" | "+nan" | "-nan" => Ok(f64::NAN),
                _ => t.parse::<f64>().map_err(|_| format!("could not convert string to float: {}", repr_str(s))),
            }
        }
        Value::Null => Err("float() argument must be a string or a real number, not 'NoneType'".into()),
        Value::Array(_) => Err("float() argument must be a string or a real number, not 'list'".into()),
        Value::Object(_) => Err("float() argument must be a string or a real number, not 'dict'".into()),
    }
}

/// `int(x or 0)` of a JSON value (floats truncated, digit strings parsed).
pub fn int(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0).trunc() as i64),
        Some(Value::Bool(b)) => *b as i64,
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// `int(x)` with Python's errors (for request bodies).
pub fn int_strict(v: &Value) -> Result<i64, String> {
    match v {
        Value::Number(n) => match n.as_i64() {
            Some(i) => Ok(i),
            None => {
                let f = n.as_f64().unwrap_or(0.0);
                if f.is_finite() {
                    Ok(f.trunc() as i64)
                } else {
                    Err("cannot convert float infinity to integer".into())
                }
            }
        },
        Value::Bool(b) => Ok(*b as i64),
        Value::String(s) => s
            .trim()
            .replace('_', "")
            .parse::<i64>()
            .map_err(|_| format!("invalid literal for int() with base 10: {}", repr_str(s))),
        Value::Null => Err("int() argument must be a string, a bytes-like object or a real number, not 'NoneType'".into()),
        Value::Array(_) => Err("int() argument must be a string, a bytes-like object or a real number, not 'list'".into()),
        Value::Object(_) => Err("int() argument must be a string, a bytes-like object or a real number, not 'dict'".into()),
    }
}

/// `round(x)`: half to even, an int.
pub fn round0(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// `round(x, n)` for a float.
pub fn round_n(x: f64, n: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{:.*}", n, x).parse().unwrap_or(x)
}

/// `round(v, n)` of a JSON number: an int stays an int.
pub fn round_v(v: &Value, n: usize) -> Value {
    match PyNum::of(v) {
        PyNum::I(i) => Value::from(i),
        PyNum::F(f) => fnum(round_n(f, n)),
    }
}

/// `x or default` for an optional JSON value.
pub fn or<'a>(v: Option<&'a Value>, default: &'a Value) -> &'a Value {
    match v {
        Some(x) if truthy(x) => x,
        _ => default,
    }
}

/// `str(x or "")`.
pub fn s(v: Option<&Value>) -> String {
    match v {
        Some(x) if truthy(x) => py_str(x),
        _ => String::new(),
    }
}

/// The text of a JSON string (None for anything else).
pub fn as_str(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str)
}

/// Python's `repr()` of a str.
pub fn repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Python's `repr()` of a JSON value.
pub fn repr(v: &Value) -> String {
    match v {
        Value::String(s) => repr_str(s),
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) => {
            if n.is_f64() {
                py_float(n.as_f64().unwrap_or(0.0))
            } else {
                n.to_string()
            }
        }
        Value::Array(a) => format!("[{}]", a.iter().map(repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => {
            format!("{{{}}}", o.iter().map(|(k, v)| format!("{}: {}", repr_str(k), repr(v))).collect::<Vec<_>>().join(", "))
        }
    }
}

/// `f"{x:g}"`.
pub fn fmt_g(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    // 6 significant digits, trailing zeros dropped; scientific outside 1e-4..1e6
    let e = format!("{:.5e}", x);
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if !(-4..6).contains(&exp) {
        let m = mant.trim_end_matches('0').trim_end_matches('.');
        let sign = if exp < 0 { "-" } else { "+" };
        return format!("{}e{}{:02}", m, sign, exp.abs());
    }
    let decimals = (5 - exp).max(0) as usize;
    let s = format!("{:.*}", decimals, x);
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

/// `f"{x:.{d}f}"`.
pub fn fixed(x: f64, d: usize) -> String {
    format!("{:.*}", d, x)
}

/// `os.path.normpath` of a '/' path (POSIX rules; on Windows also '\\').
pub fn normpath(p: &str) -> String {
    let sep = std::path::MAIN_SEPARATOR;
    let p = if cfg!(windows) { p.replace('/', "\\") } else { p.to_string() };
    let (prefix, rest) = if cfg!(windows) {
        // "C:\..." keeps its drive
        if p.len() >= 2 && p.as_bytes()[1] == b':' {
            (p[..2].to_string(), p[2..].to_string())
        } else {
            (String::new(), p.clone())
        }
    } else {
        (String::new(), p.clone())
    };
    let absolute = rest.starts_with(sep);
    let mut parts: Vec<&str> = Vec::new();
    for c in rest.split(sep) {
        match c {
            "" | "." => {}
            ".." => {
                if parts.last().map(|l| *l != "..").unwrap_or(false) {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            c => parts.push(c),
        }
    }
    let body = parts.join(&sep.to_string());
    let out = format!("{}{}{}", prefix, if absolute { sep.to_string() } else { String::new() }, body);
    if out.is_empty() {
        ".".into()
    } else {
        out
    }
}

/// Python's `str.isdigit()` for the ASCII digits the HUD meets.
pub fn isdigit(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers() {
        assert_eq!(PyNum::of(&json!(2)).add(PyNum::of(&json!(3))).to_value(), json!(5));
        assert_eq!(PyNum::of(&json!(2)).add(PyNum::of(&json!(0.5))).to_value(), json!(2.5));
        assert_eq!(round0(2.5), 2);
        assert_eq!(round0(3.5), 4);
        assert_eq!(fmt_g(8.0), "8");
        assert_eq!(fmt_g(0.5), "0.5");
        assert_eq!(fmt_g(150.0), "150");
        assert_eq!(fmt_g(1234567.0), "1.23457e+06");
        assert_eq!(repr_str("a'b"), "\"a'b\"");
        assert_eq!(repr(&json!(null)), "None");
        #[cfg(not(windows))]
        assert_eq!(normpath("/a/b/../c/./d"), "/a/c/d");
        #[cfg(windows)]
        assert_eq!(normpath("/a/b/../c/./d"), "\\a\\c\\d");
        assert_eq!(int(Some(&json!(12.9))), 12);
        assert_eq!(float_strict(&json!("x")).unwrap_err(), "could not convert string to float: 'x'");
    }
}
