//! JSON text exactly like Python's `json.dumps`.
//!
//! * [`dumps`]: `json.dumps(v)`: `", "` and `": "` separators, non-ASCII as
//!   `\uXXXX` (`ensure_ascii=True`).
//! * [`dumps_indent`]: `json.dumps(v, indent=n)`: `","` at line ends,
//!   `": "`, newlines, empty containers as `[]`/`{}`.
//! * [`dumps_compact`]: `separators=(",", ":")`.
//! * `*_utf8` variants: `ensure_ascii=False`.
//!
//! Floats are written the way Python's `repr(float)` writes them (`1.0`,
//! `1e-05`, `1e+16`), so files saved by the Rust app read the same.

use serde::Serialize;
use serde_json::ser::{CharEscape, Formatter};
use serde_json::Value;
use std::io::{self, Write};

#[derive(Clone)]
struct PyFormatter {
    indent: Option<usize>,
    item_sep: &'static [u8],
    key_sep: &'static [u8],
    ascii: bool,
    level: usize,
    has_value: bool,
}

impl PyFormatter {
    fn newline<W: ?Sized + Write>(&self, w: &mut W) -> io::Result<()> {
        if let Some(n) = self.indent {
            w.write_all(b"\n")?;
            for _ in 0..(n * self.level) {
                w.write_all(b" ")?;
            }
        }
        Ok(())
    }
}

/// Python's `float.__repr__` for a finite f64.
pub fn py_float(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    // Shortest round-trip digits (what both Rust's `{:e}` and Python use).
    let e = format!("{:e}", f); // e.g. "1.2345e-5", "-3e16"
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if neg { "-" } else { "" };
    // Python repr uses scientific notation when exp < -4 or exp >= 16.
    if exp < -4 || exp >= 16 {
        let mut m = digits[..1].to_string();
        if digits.len() > 1 {
            m.push('.');
            m.push_str(&digits[1..]);
        }
        let es = if exp < 0 { format!("-{:02}", -exp) } else { format!("+{:02}", exp) };
        return format!("{}{}e{}", sign, m, es);
    }
    let n = digits.len() as i32;
    let s = if exp >= 0 {
        if n <= exp + 1 {
            format!("{}{}.0", digits, "0".repeat((exp + 1 - n) as usize))
        } else {
            let (a, b) = digits.split_at((exp + 1) as usize);
            format!("{}.{}", a, b)
        }
    } else {
        format!("0.{}{}", "0".repeat((-exp - 1) as usize), digits)
    };
    format!("{}{}", sign, s)
}

impl Formatter for PyFormatter {
    fn write_f64<W: ?Sized + Write>(&mut self, w: &mut W, value: f64) -> io::Result<()> {
        w.write_all(py_float(value).as_bytes())
    }
    fn write_f32<W: ?Sized + Write>(&mut self, w: &mut W, value: f32) -> io::Result<()> {
        self.write_f64(w, value as f64)
    }
    fn begin_array<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.level += 1;
        self.has_value = false;
        w.write_all(b"[")
    }
    fn end_array<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.level -= 1;
        if self.has_value {
            self.newline(w)?;
        }
        self.has_value = true;
        w.write_all(b"]")
    }
    fn begin_array_value<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if !first {
            w.write_all(self.item_sep)?;
        }
        self.newline(w)
    }
    fn end_array_value<W: ?Sized + Write>(&mut self, _w: &mut W) -> io::Result<()> {
        self.has_value = true;
        Ok(())
    }
    fn begin_object<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.level += 1;
        self.has_value = false;
        w.write_all(b"{")
    }
    fn end_object<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.level -= 1;
        if self.has_value {
            self.newline(w)?;
        }
        self.has_value = true;
        w.write_all(b"}")
    }
    fn begin_object_key<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if !first {
            w.write_all(self.item_sep)?;
        }
        self.newline(w)
    }
    fn begin_object_value<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        w.write_all(self.key_sep)
    }
    fn end_object_value<W: ?Sized + Write>(&mut self, _w: &mut W) -> io::Result<()> {
        self.has_value = true;
        Ok(())
    }
    fn write_string_fragment<W: ?Sized + Write>(&mut self, w: &mut W, fragment: &str) -> io::Result<()> {
        if !self.ascii || fragment.is_ascii() {
            return w.write_all(fragment.as_bytes());
        }
        let mut buf = [0u16; 2];
        for c in fragment.chars() {
            if c.is_ascii() {
                w.write_all(&[c as u8])?;
            } else {
                for u in c.encode_utf16(&mut buf) {
                    write!(w, "\\u{:04x}", u)?;
                }
            }
        }
        Ok(())
    }
    fn write_char_escape<W: ?Sized + Write>(&mut self, w: &mut W, esc: CharEscape) -> io::Result<()> {
        // Python escapes DEL? No: only < 0x20, '"' and '\\' (and non-ASCII).
        let s: &[u8] = match esc {
            CharEscape::Quote => b"\\\"",
            CharEscape::ReverseSolidus => b"\\\\",
            CharEscape::Solidus => b"/",
            CharEscape::Backspace => b"\\b",
            CharEscape::FormFeed => b"\\f",
            CharEscape::LineFeed => b"\\n",
            CharEscape::CarriageReturn => b"\\r",
            CharEscape::Tab => b"\\t",
            CharEscape::AsciiControl(b) => return write!(w, "\\u{:04x}", b),
        };
        w.write_all(s)
    }
}

fn run<T: Serialize + ?Sized>(v: &T, f: PyFormatter) -> String {
    let mut out = Vec::with_capacity(256);
    let mut ser = serde_json::Serializer::with_formatter(&mut out, f);
    v.serialize(&mut ser).expect("JSON serialisation can't fail for Value");
    // Formatter only ever writes valid UTF-8.
    String::from_utf8(out).unwrap()
}

fn fmt(indent: Option<usize>, compact: bool, ascii: bool) -> PyFormatter {
    let (item_sep, key_sep): (&'static [u8], &'static [u8]) = if compact {
        (b",", b":")
    } else if indent.is_some() {
        (b",", b": ")
    } else {
        (b", ", b": ")
    };
    PyFormatter { indent, item_sep, key_sep, ascii, level: 0, has_value: false }
}

/// `json.dumps(v)`
pub fn dumps<T: Serialize + ?Sized>(v: &T) -> String {
    run(v, fmt(None, false, true))
}
/// `json.dumps(v, ensure_ascii=False)`
pub fn dumps_utf8<T: Serialize + ?Sized>(v: &T) -> String {
    run(v, fmt(None, false, false))
}
/// `json.dumps(v, indent=n)`
pub fn dumps_indent<T: Serialize + ?Sized>(v: &T, n: usize) -> String {
    run(v, fmt(Some(n), false, true))
}
/// `json.dumps(v, indent=n, ensure_ascii=False)`
pub fn dumps_indent_utf8<T: Serialize + ?Sized>(v: &T, n: usize) -> String {
    run(v, fmt(Some(n), false, false))
}
/// `json.dumps(v, separators=(",", ":"))`
pub fn dumps_compact<T: Serialize + ?Sized>(v: &T) -> String {
    run(v, fmt(None, true, true))
}

/// `json.loads(text)`, accepting a UTF-8 BOM and Python's `NaN`/`Infinity`
/// (read as null, which is what the browser would make of them anyway).
pub fn loads(text: &str) -> Result<Value, serde_json::Error> {
    let t = text.strip_prefix('\u{feff}').unwrap_or(text);
    match serde_json::from_str(t) {
        Ok(v) => Ok(v),
        Err(e) => {
            if t.contains("NaN") || t.contains("Infinity") {
                let fixed = replace_non_finite(t);
                serde_json::from_str(&fixed).map_err(|_| e)
            } else {
                Err(e)
            }
        }
    }
}

/// Replaces bare NaN/Infinity/-Infinity tokens outside strings with null.
fn replace_non_finite(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut in_str = false;
    let mut escaped = false;
    let mut i = 0;
    while i < t.len() {
        let rest = &t[i..];
        let ch = rest.chars().next().unwrap();
        if in_str {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if ch == '"' {
            in_str = true;
        } else if let Some(tok) = ["-Infinity", "Infinity", "NaN"].iter().find(|t| rest.starts_with(**t)) {
            out.push_str("null");
            i += tok.len();
            continue;
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Python truthiness of a JSON value (`bool(x)`): null, false, 0, 0.0, "",
/// [] and {} are false.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Python's `str(x)` of a JSON value, the way the Python app turned values
/// into text (`str(None)` is "None", `str(True)` "True", floats by repr).
pub fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => {
            if n.is_f64() {
                py_float(n.as_f64().unwrap())
            } else {
                n.to_string()
            }
        }
        Value::String(s) => s.clone(),
        other => dumps(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn like_python() {
        let v = json!({"a": 1, "b": [1, 2.5, "é", null, true], "c": {}, "d": []});
        assert_eq!(dumps(&v), r#"{"a": 1, "b": [1, 2.5, "\u00e9", null, true], "c": {}, "d": []}"#);
        assert_eq!(dumps_compact(&v), r#"{"a":1,"b":[1,2.5,"\u00e9",null,true],"c":{},"d":[]}"#);
        assert_eq!(
            dumps_indent(&v, 2),
            "{\n  \"a\": 1,\n  \"b\": [\n    1,\n    2.5,\n    \"\\u00e9\",\n    null,\n    true\n  ],\n  \"c\": {},\n  \"d\": []\n}"
        );
        assert_eq!(dumps(&json!("😀")), r#""\ud83d\ude00""#);
        assert_eq!(dumps_utf8(&json!("é")), "\"é\"");
        assert_eq!(dumps(&json!("a/b\u{1}")), r#""a/b\u0001""#);
    }

    #[test]
    fn floats() {
        for (f, s) in [
            (1.0, "1.0"),
            (0.1, "0.1"),
            (1e-5, "1e-05"),
            (1e16, "1e+16"),
            (123456789012345.0, "123456789012345.0"),
            (1.5e-4, "0.00015"),
            (-2.25, "-2.25"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
        ] {
            assert_eq!(py_float(f), s);
        }
    }

    #[test]
    fn loads_nan() {
        let v = loads("{\"a\": NaN, \"b\": \"NaN\", \"c\": -Infinity}").unwrap();
        assert_eq!(v, json!({"a": null, "b": "NaN", "c": null}));
    }
}
