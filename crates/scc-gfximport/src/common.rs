//! What the importers share: Python number rounding, names, and the helpers
//! of apps/gfxengine/gfxengine/psdimport.py the others import
//! (`_field_name`, `guess_kind`, `auto_animate`).

use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::OnceLock;

/// Python `round(x, n)` (correctly rounded, ties to even), as a float.
pub fn round_n(x: f64, n: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{:.*}", n, x).parse().unwrap_or(x)
}

/// Python `round(x)` (ties to even), as an int.
pub fn round_i(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// A float JSON value (Python float).
pub fn fv(x: f64) -> Value {
    serde_json::Number::from_f64(x).map(Value::Number).unwrap_or(Value::Null)
}

/// Python `float(x)` of a JSON number (or 0).
pub fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

/// Python `str[:n]` (by characters).
pub fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Python `str.strip()` with no arguments (Unicode whitespace).
pub fn strip(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace())
}

fn ws_re() -> &'static regex::Regex {
    static R: OnceLock<regex::Regex> = OnceLock::new();
    R.get_or_init(|| regex::Regex::new(r"\s+").unwrap())
}

fn unsafe_re() -> &'static regex::Regex {
    static R: OnceLock<regex::Regex> = OnceLock::new();
    R.get_or_init(|| regex::Regex::new(r"[^\w\- ]+").unwrap())
}

/// `re.sub(r"[^\w\- ]+", "_", name).strip()`.
pub fn safe_base(name: &str) -> String {
    strip(&unsafe_re().replace_all(name, "_")).to_string()
}

/// psdimport `_field_name(name, taken)` (the same in gtimport, figimport).
pub fn field_name(name: &str, taken: &mut HashSet<String>) -> String {
    let base = take_chars(strip(&ws_re().replace_all(name, " ")), 40);
    let base = if base.is_empty() { "Field".to_string() } else { base };
    let mut out = base.clone();
    let mut n = 2;
    while taken.contains(&out.to_lowercase()) {
        out = format!("{base} {n}");
        n += 1;
    }
    taken.insert(out.to_lowercase());
    out
}

/// docimport `_safe(name, used)` (and psdimport/gtimport's inline copy): a
/// file name from a layer name, "-2", "-3" ... when taken.
pub fn unique_file(name: &str, used: &mut HashSet<String>, max: Option<usize>) -> String {
    let mut base = safe_base(name);
    if let Some(m) = max {
        // figimport: re.sub(...).strip()[:60]
        base = take_chars(&base, m);
    }
    let base = if base.is_empty() { "layer".to_string() } else { base };
    let mut out = base.clone();
    let mut n = 2;
    while used.contains(&out.to_lowercase()) {
        out = format!("{base}-{n}");
        n += 1;
    }
    used.insert(out.to_lowercase());
    out
}

fn f(l: &Value, k: &str) -> f64 {
    num(&l[k])
}

/// psdimport `guess_kind(layers)`: "board", "lower third" or "overlay".
pub fn guess_kind(layers: &[Value]) -> &'static str {
    let shown: Vec<&Value> = layers.iter().filter(|l| l.get("visible").map(scc_core::pyjson::truthy).unwrap_or(true)).collect();
    if shown.iter().any(|l| f(l, "w") * f(l, "h") >= 1920.0 * 1080.0 * 0.8) {
        return "board";
    }
    if !shown.is_empty() {
        let min_y = shown.iter().map(|l| f(l, "y")).fold(f64::INFINITY, f64::min);
        let max_r = shown.iter().map(|l| f(l, "x") + f(l, "w")).fold(f64::NEG_INFINITY, f64::max);
        let min_x = shown.iter().map(|l| f(l, "x")).fold(f64::INFINITY, f64::min);
        if min_y >= 1080.0 * 0.55 && max_r - min_x < 1920.0 * 0.8 {
            return "lower third";
        }
    }
    "overlay"
}

/// Python `a // b` for floats.
fn floordiv(a: f64, b: f64) -> f64 {
    (a / b).floor()
}

/// psdimport `auto_animate(layers, width, height)`: backgrounds fade, bars
/// wipe on, text and pictures slide up, one after another from the left.
pub fn auto_animate(layers: &mut [Value], width: f64, height: f64) {
    let mut order: Vec<usize> = (0..layers.len()).collect();
    // (stable sort on (x // 120, y), as Python's sorted)
    order.sort_by(|&a, &b| {
        let ka = (floordiv(f(&layers[a], "x"), 120.0), f(&layers[a], "y"));
        let kb = (floordiv(f(&layers[b], "x"), 120.0), f(&layers[b], "y"));
        ka.partial_cmp(&kb).unwrap_or(std::cmp::Ordering::Equal)
    });
    for (n, &i) in order.iter().enumerate() {
        let layer = &mut layers[i];
        let (w, h) = (f(layer, "w"), f(layer, "h"));
        let (kind, delay) = if w >= width * 0.9 && h >= height * 0.9 {
            ("fade", 0)
        } else if layer["type"] == "text" {
            ("slide-up", 150)
        } else if w > h * 3.0 {
            ("wipe-right", 0)
        } else {
            (if w < 400.0 && h < 400.0 { "scale" } else { "fade" }, 80)
        };
        layer["anim"] = json!({"in": {"type": kind, "dur": 450, "delay": std::cmp::min(700, delay + n as i64 * 12)},
                               "out": {"type": "fade", "dur": 250, "delay": 0}});
    }
}

/// Where the importers' log lines go (`from .log import log`): the GFX
/// Engine's log by default; HUD Builder's figimport sets its own.
static LOG_NAME: Mutex<Option<String>> = Mutex::new(None);

/// Sends the importers' log lines to another part's log (default "gfxengine").
pub fn set_log(name: &str) {
    *LOG_NAME.lock() = Some(name.to_string());
}

/// `log(message, level)`.
pub fn log(message: impl Into<String>, level: &str) {
    let name = LOG_NAME.lock().clone().unwrap_or_else(|| "gfxengine".into());
    scc_core::log::get(&name).log(message, level);
}

/// Python `repr(str)` (for "skipped layer 'x'" messages).
pub fn py_repr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(q);
    for ch in s.chars() {
        match ch {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding() {
        assert_eq!(round_n(0.125, 2), 0.12);
        assert_eq!(round_n(2.675, 2), 2.67);
        assert_eq!(round_i(2.5), 2);
        assert_eq!(round_i(3.5), 4);
        assert_eq!(round_i(-0.4), 0);
    }

    #[test]
    fn names() {
        let mut t = HashSet::new();
        assert_eq!(field_name("  TEAM   LEFT ", &mut t), "TEAM LEFT");
        assert_eq!(field_name("team left", &mut t), "team left 2");
        assert_eq!(field_name("", &mut t), "Field");
        let mut u = HashSet::new();
        assert_eq!(unique_file("a/b", &mut u, None), "a_b");
        assert_eq!(unique_file("A_B", &mut u, None), "A_B-2");
        assert_eq!(unique_file("???", &mut u, None), "_");
        assert_eq!(py_repr("it's"), "\"it's\"");
    }
}
