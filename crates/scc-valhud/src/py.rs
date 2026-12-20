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
