//! Python-isms the GFX Engine port needs on JSON values: `str(x or "")`,
//! `x[:n]`, `int(x)`, `float(x)`, `round()` (banker's), `min`/`max` that keep
//! an int bound an int (Python's `max(lo, min(hi, float(v)))` gives back the
//! bound itself, so `1` stays `1` and a value in range is `1.0`).

use scc_core::pyjson;
use serde_json::{Map, Value};

pub static NULL: Value = Value::Null;

/// `d.get(k)` that never fails (Null when missing or not an object).
pub fn g<'a>(v: &'a Value, k: &str) -> &'a Value {
    v.get(k).unwrap_or(&NULL)
}

/// `str(x or "")`.
pub fn or_str(v: &Value) -> String {
    if pyjson::truthy(v) {
        pyjson::py_str(v)
    } else {
        String::new()
    }
}

/// `str(x)`.
pub fn pystr(v: &Value) -> String {
    pyjson::py_str(v)
}

/// `str(x if x is not None else "")`.
pub fn str_or_blank(v: &Value) -> String {
    if v.is_null() {
        String::new()
    } else {
        pyjson::py_str(v)
    }
}

/// `s[:n]` (by characters, as Python slices text).
pub fn cut(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

/// `str(x or "").strip()[:n]`.
pub fn clean_str(v: &Value, n: usize) -> String {
    cut(or_str(v).trim(), n)
}

pub fn truthy(v: &Value) -> bool {
    pyjson::truthy(v)
}

/// `d.get(k, True) is not False`.
pub fn not_false(v: &Value, k: &str) -> bool {
    !matches!(v.get(k), Some(Value::Bool(false)))
}

/// `int(x)`: whole numbers, floats (truncated), numeric text ("12", " 3 "),
/// bools. None where Python raises.
pub fn pyint(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else {
                let f = n.as_f64()?;
                if f.is_finite() {
                    Some(f.trunc() as i64)
                } else {
                    None
                }
            }
        }
        Value::String(s) => {
            let t = s.trim().replace('_', "");
            t.parse::<i64>().ok()
        }
        Value::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

/// `float(x)`.
pub fn pyfloat(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => parse_float(s),
        Value::Bool(b) => Some(*b as i64 as f64),
        _ => None,
    }
}

/// `float(text)`.
pub fn parse_float(s: &str) -> Option<f64> {
    let t = s.trim().to_ascii_lowercase().replace('_', "");
    match t.as_str() {
        "inf" | "+inf" | "infinity" | "+infinity" => Some(f64::INFINITY),
        "-inf" | "-infinity" => Some(f64::NEG_INFINITY),
        "nan" | "+nan" | "-nan" => Some(f64::NAN),
        "" => None,
        _ => {
            if t.chars().all(|c| c.is_ascii_digit() || "+-.e".contains(c)) {
                t.parse::<f64>().ok()
            } else {
                None
            }
        }
    }
}

/// `round(x)` (half to even), as an int.
pub fn round0(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// `round(x, n)`.
pub fn round_n(x: f64, n: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{:.*}", n, x).parse().unwrap_or(x)
}

/// A JSON number the way Python keeps it: an int stays an int.
pub fn num_f(f: f64) -> Value {
    serde_json::Number::from_f64(f).map(Value::Number).unwrap_or(Value::Null)
}

/// Python's `max(lo, min(hi, f))` with int or float bounds: the bound itself
/// when f is out of range (or equal), else f as a float.
pub fn clamp_py(f: f64, lo: &Value, hi: &Value) -> Value {
    let hif = hi.as_f64().unwrap_or(f64::INFINITY);
    let lof = lo.as_f64().unwrap_or(f64::NEG_INFINITY);
    // min(hi, f): hi unless f < hi
    let (m, mv) = if f < hif { (f, num_f(f)) } else { (hif, hi.clone()) };
    // max(lo, m): lo unless m > lo
    if m > lof {
        mv
    } else {
        lo.clone()
    }
}

/// The number of a JSON value as f64 (0 for anything else).
pub fn f64_of(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

/// An empty JSON object.
pub fn obj() -> Value {
    Value::Object(Map::new())
}

/// `x if isinstance(x, dict) else {}`.
pub fn as_obj(v: &Value) -> Value {
    if v.is_object() {
        v.clone()
    } else {
        obj()
    }
}

/// The items of a list (empty for anything else).
pub fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// `title()` of a plain word ("left" -> "Left").
pub fn title(s: &str) -> String {
    let mut out = String::new();
    let mut up = true;
    for c in s.chars() {
        if c.is_alphabetic() {
            if up {
                out.extend(c.to_uppercase());
            } else {
                out.extend(c.to_lowercase());
            }
            up = false;
        } else {
            out.push(c);
            up = true;
        }
    }
    out
}

/// `re.sub(r"\s+", " ", s).strip()`.
pub fn squash_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Rows `[["a", "b"], ...]` as JSON.
pub fn rows(r: Vec<Vec<String>>) -> Value {
    Value::Array(r.into_iter().map(|row| Value::Array(row.into_iter().map(Value::String).collect())).collect())
}

/// `{"a": 1}` key order kept: a JSON object from pairs.
pub fn object(pairs: Vec<(&str, Value)>) -> Value {
    let mut m = Map::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    Value::Object(m)
}

/// Python's `"%,d"` / `f"{v:,}"` for an int.
pub fn thousands(v: i64) -> String {
    let s = v.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if v < 0 {
        format!("-{}", out)
    } else {
        out
    }
}

/// `int(x)` that's 0 on failure (`stats._int`: `int(float(str(v).strip() or 0))`).
pub fn int_loose(v: &Value) -> i64 {
    let s = match v {
        Value::Null => "None".to_string(),
        other => pystr(other),
    };
    let t = s.trim();
    if t.is_empty() {
        return 0;
    }
    match parse_float(t) {
        Some(f) if f.is_finite() => f.trunc() as i64,
        _ => 0,
    }
}

/// `os.path.splitext(name)[1].lower()`.
pub fn ext_lower(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let trimmed = base.trim_start_matches('.');
    match trimmed.rfind('.') {
        Some(i) => trimmed[i..].to_lowercase(),
        None => String::new(),
    }
}

/// `os.path.splitext(os.path.basename(name))[0]`.
pub fn stem(name: &str) -> String {
    let base = basename(name);
    let lead = base.len() - base.trim_start_matches('.').len();
    let rest = &base[lead..];
    match rest.rfind('.') {
        Some(i) => base[..lead + i].to_string(),
        None => base.to_string(),
    }
}

/// `os.path.basename(name)` (either slash).
pub fn basename(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

/// `os.path.splitext(name)` (of the last path part): ("a.tar", ".gz"); a
/// leading dot isn't an extension.
pub fn splitext(name: &str) -> (String, String) {
    let cut_at = name.rfind(['/', '\\']).map(|i| i + 1).unwrap_or(0);
    let base = &name[cut_at..];
    let lead = base.len() - base.trim_start_matches('.').len();
    match base[lead..].rfind('.') {
        Some(i) => (name[..cut_at + lead + i].to_string(), base[lead + i..].to_string()),
        None => (name.to_string(), String::new()),
    }
}

/// `int(x or default)`: None where Python raises.
pub fn int_or(v: &Value, default: i64) -> Option<i64> {
    if truthy(v) {
        pyint(v)
    } else {
        Some(default)
    }
}

/// Python's `==` on JSON values: 1 == 1.0, dicts equal whatever their order.
pub fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_i64(), y.as_i64()) {
            (Some(i), Some(j)) => i == j,
            _ => x.as_f64() == y.as_f64(),
        },
        (Value::Bool(x), Value::Number(y)) | (Value::Number(y), Value::Bool(x)) => y.as_f64() == Some(*x as i64 as f64),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w)))
        }
        _ => a == b,
    }
}

/// The JSON number of an int.
pub fn int(v: i64) -> Value {
    Value::from(v)
}

/// Python's `str(x)` of a value inside a list/dict (`repr`): `{'a': [True, None]}`.
pub fn repr_value(v: &Value) -> String {
    match v {
        Value::String(s) => crate::error::py_repr(s),
        Value::Array(a) => format!("[{}]", a.iter().map(repr_value).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter().map(|(k, x)| format!("{}: {}", crate::error::py_repr(k), repr_value(x))).collect::<Vec<_>>().join(", ")
        ),
        other => pyjson::py_str(other),
    }
}

/// Python's `str(x)` of any value (top level: text as it is, containers by repr).
pub fn str_any(v: &Value) -> String {
    match v {
        Value::Array(_) | Value::Object(_) => repr_value(v),
        other => pyjson::py_str(other),
    }
}

/// `"" if x is None else str(x)` (containers by repr).
pub fn str_or_blank_any(v: &Value) -> String {
    if v.is_null() {
        String::new()
    } else {
        str_any(v)
    }
}

/// `find(name) -> team or None` (the team list, by name).
pub type FindTeam<'a> = &'a dyn Fn(&str) -> Option<serde_json::Value>;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn pythonisms() {
        assert_eq!(clamp_py(0.0, &json!(1), &json!(600)), json!(1));
        assert_eq!(clamp_py(10.0, &json!(1), &json!(600)), json!(10.0));
        assert_eq!(clamp_py(5.0, &json!(0.1), &json!(4)), json!(4));
        assert_eq!(round0(2.5), 2);
        assert_eq!(round0(3.5), 4);
        assert_eq!(round_n(1.23456, 3), 1.235);
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(ext_lower("a/B.PNG"), ".png");
        assert_eq!(ext_lower(".hidden"), "");
        assert_eq!(stem("x/logo.final.png"), "logo.final");
        assert_eq!(cut("héllo", 2), "hé");
        assert_eq!(or_str(&json!(0)), "");
        assert_eq!(or_str(&json!(1.0)), "1.0");
        assert_eq!(pyint(&json!(" 3 ")), Some(3));
        assert_eq!(pyint(&json!("3.5")), None);
        assert_eq!(int_loose(&json!("3.9")), 3);
        assert_eq!(title("left"), "Left");
    }
}
