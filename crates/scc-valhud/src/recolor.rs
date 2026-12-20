//! Port of apps/valhud/valhud/recolor.py: team colours. The HUD templates
//! are drawn in teal (the defending team) and red (the attacking team); the
//! control panel can pick other colours, and the templates' art and styles
//! are recoloured as they're served.
//!
//! Only colours near the template's teal or red change, keeping their
//! shading, so greys, the gold highlight and the agents' portraits stay as
//! they are. The arithmetic is the Python's: colorsys in doubles for the
//! styles, numpy's float32 for the pictures (so the pixels are the same;
//! the PNG's compression may differ).

use parking_lot::Mutex;
use regex::Regex;
use scc_core::util::get;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

pub const DEFAULTS: [(&str, &str); 2] = [("defense_color", "#00ffcc"), ("attack_color", "#ff4e5d")];
pub const FAMILIES: [(&str, f64); 2] = [("defense_color", 168.0), ("attack_color", 345.0)];
pub const FULL: f64 = 25.0;
pub const FADE: f64 = 40.0;

fn hex(c: &Value) -> Option<String> {
    let c = scc_core::util::s(c).trim().to_lowercase();
    let ok = c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|x| x.is_ascii_hexdigit());
    if ok {
        Some(c)
    } else {
        None
    }
}

/// `colours(cfg)`: the chosen colours that differ from the templates' own
/// (in DEFAULTS' order).
pub fn colours(cfg: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (key, default) in DEFAULTS {
        if let Some(c) = hex(get(cfg, key)) {
            if c != default {
                out.push((key.to_string(), c));
            }
        }
    }
    out
}

/// `applies(rel)`: is this web file one that gets recoloured?
pub fn applies(rel: &str) -> bool {
    let r = rel.replace('\\', "/");
    let parts: Vec<&str> = r.trim_start_matches('/').split('/').collect();
    if parts.is_empty() || !(parts[0] == "hud" || parts[0] == "scoreboard") {
        return false;
    }
    let name = parts[parts.len() - 1].to_lowercase();
    if name.ends_with(".css") || name.ends_with(".js") || name.ends_with(".html") {
        return parts.len() == 2;
    }
    name.ends_with(".png") && parts.len() == 3 && parts[1] == "Resources"
}

// --- colorsys ------------------------------------------------------------------

pub fn rgb_to_hsv(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let maxc = r.max(g).max(b);
    let minc = r.min(g).min(b);
    let rangec = maxc - minc;
    let v = maxc;
    if minc == maxc {
        return (0.0, 0.0, v);
    }
    let s = rangec / maxc;
    let rc = (maxc - r) / rangec;
    let gc = (maxc - g) / rangec;
    let bc = (maxc - b) / rangec;
    let h = if r == maxc {
        bc - gc
    } else if g == maxc {
        2.0 + rc - bc
    } else {
        4.0 + gc - rc
    };
    (py_mod(h / 6.0, 1.0), s, v)
}

pub fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (f64, f64, f64) {
    if s == 0.0 {
        return (v, v, v);
    }
    let i = (h * 6.0).trunc();
    let f = h * 6.0 - i;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    match (i as i64).rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    }
}

/// Python's float `%` (the result has the divisor's sign).
pub fn py_mod(a: f64, b: f64) -> f64 {
    let m = a % b;
    if m != 0.0 && ((b < 0.0) != (m < 0.0)) {
        m + b
    } else if m == 0.0 {
        0.0f64.copysign(b)
    } else {
        m
    }
}

fn hsv_hex(c: &str) -> (f64, f64, f64) {
    let ch = |i: usize| u8::from_str_radix(&c[i..i + 2], 16).unwrap_or(0) as f64 / 255.0;
    let (h, s, v) = rgb_to_hsv(ch(1), ch(3), ch(5));
    (h * 360.0, s, v)
}

/// (family hue, hue shift, saturation factor, value factor)
pub type Plan = Vec<(f64, f64, f64, f64)>;

pub fn plan(chosen: &[(String, String)]) -> Plan {
    let mut out = Vec::new();
    for (key, centre) in FAMILIES {
        let Some((_, c)) = chosen.iter().find(|(k, _)| k == key) else { continue };
        let default = DEFAULTS.iter().find(|(k, _)| *k == key).map(|(_, d)| *d).unwrap_or("#000000");
        let (rh, rs, rv) = hsv_hex(default);
        let (th, ts, tv) = hsv_hex(c);
        out.push((centre, py_mod(th - rh, 360.0), ts / rs.max(1e-3), tv / rv.max(1e-3)));
    }
    out
}

fn weight(dist: f64) -> f64 {
    if dist <= FULL {
        1.0
    } else if dist >= FADE {
        0.0
    } else {
        (FADE - dist) / (FADE - FULL)
    }
}

/// Python's `round(x)` (half to even) as an int.
fn round_even(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// `recolour_rgb(r, g, b, plan)`: one colour (0-255 channels).
pub fn recolour_rgb(r: i64, g: i64, b: i64, plan: &Plan) -> (i64, i64, i64) {
    let (h, s, v) = rgb_to_hsv(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
    if s < 0.15 || v < 0.06 {
        return (r, g, b);
    }
    let h = h * 360.0;
    for &(centre, shift, fs, fv) in plan {
        let w = weight(py_mod(h - centre + 180.0, 360.0).abs_sub_180());
        if w <= 0.0 {
            continue;
        }
        let (nr, ng, nb) = hsv_to_rgb(py_mod(h + shift, 360.0) / 360.0, (s * fs).min(1.0), (v * fv).min(1.0));
        let mix = |o: i64, n: f64| round_even(o as f64 + (n * 255.0 - o as f64) * w);
        return (mix(r, nr), mix(g, ng), mix(b, nb));
    }
    (r, g, b)
}

trait AbsSub {
    fn abs_sub_180(self) -> f64;
}
impl AbsSub for f64 {
    fn abs_sub_180(self) -> f64 {
        (self - 180.0).abs()
    }
}

fn colour_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"#(?:[0-9a-fA-F]{8}|[0-9a-fA-F]{6}|[0-9a-fA-F]{3})\b|rgba?\(\s*([0-9.]+)[\s,]+([0-9.]+)[\s,]+([0-9.]+)").unwrap()
    })
}

/// `recolour_text(text, plan)`.
pub fn recolour_text(text: &str, plan: &Plan) -> String {
    colour_re()
        .replace_all(text, |c: &regex::Captures| {
            let t = c.get(0).unwrap().as_str();
            if let Some(d) = t.strip_prefix('#') {
                let d: String = if d.len() == 3 { d.chars().flat_map(|ch| [ch, ch]).collect() } else { d.to_string() };
                let ch = |i: usize| i64::from_str_radix(&d[i..i + 2], 16).unwrap_or(0);
                let (r, g, b) = (ch(0), ch(2), ch(4));
                let (nr, ng, nb) = recolour_rgb(r, g, b, plan);
                if (nr, ng, nb) == (r, g, b) {
                    return t.to_string();
                }
                return format!("#{:02x}{:02x}{:02x}{}", nr, ng, nb, &d[6..]);
            }
            let num = |i: usize| c.get(i).unwrap().as_str().parse::<f64>().ok().filter(|_| valid_float(c.get(i).unwrap().as_str()));
            let (Some(r), Some(g), Some(b)) = (num(1), num(2), num(3)) else { return t.to_string() };
            let (ri, gi, bi) = (round_even(r), round_even(g), round_even(b));
            let (nr, ng, nb) = recolour_rgb(ri, gi, bi, plan);
            if (nr, ng, nb) == (ri, gi, bi) {
                return t.to_string();
            }
            let head = &t[..t.find('(').unwrap() + 1];
            let sep = if t.contains(',') { "," } else { " " };
            let sp = if sep == "," { " " } else { "" };
            format!("{head}{nr}{sep}{sp}{ng}{sep}{sp}{nb}")
        })
        .into_owned()
}

/// Python's `float(text)` for digits and dots: one dot at most, some digit.
fn valid_float(t: &str) -> bool {
    t.matches('.').count() <= 1 && t.chars().any(|c| c.is_ascii_digit())
}

// --- pictures (numpy float32) ------------------------------------------------------

fn np_mod(a: f32, b: f32) -> f32 {
    let m = a % b;
    if m != 0.0 && ((b < 0.0) != (m < 0.0)) {
        m + b
    } else if m == 0.0 {
        0.0f32.copysign(b)
    } else {
        m
    }
}

fn np_floordiv(a: f32, b: f32) -> f32 {
    let mut m = a % b;
    let mut div = (a - m) / b;
    if m != 0.0 && ((b < 0.0) != (m < 0.0)) {
        m += b;
        div -= 1.0;
    }
    let _ = m;
    if div != 0.0 {
        let mut fl = div.floor();
        if div - fl > 0.5 {
            fl += 1.0;
        }
        fl
    } else {
        0.0f32.copysign(a / b)
    }
}

/// `recolour_image(data, plan)`: PNG bytes -> recoloured PNG bytes (None if
/// nothing in it changes).
pub fn recolour_image(data: &[u8], plan: &Plan) -> Option<Vec<u8>> {
    let img = image::load_from_memory(data).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let mut px = img.into_raw();
    let changed = recolour_pixels(&mut px, plan);
    if !changed {
        return None;
    }
    let mut out = Vec::new();
    let enc = image::codecs::png::PngEncoder::new_with_quality(
        &mut out,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Adaptive,
    );
    use image::ImageEncoder;
    enc.write_image(&px, w, h, image::ExtendedColorType::Rgba8).ok()?;
    Some(out)
}

/// The pixel work of `recolour_image` on RGBA bytes; true when any changed.
pub fn recolour_pixels(px: &mut [u8], plan: &Plan) -> bool {
    let mut any = false;
    for p in px.chunks_exact_mut(4) {
        let (r8, g8, b8, a8) = (p[0], p[1], p[2], p[3]);
        let mx8 = r8.max(g8).max(b8);
        let mn8 = r8.min(g8).min(b8);
        if !(a8 > 0 && mx8 >= 16 && ((mx8 - mn8) as f64) >= 0.15 * mx8 as f64 && mx8 > mn8) {
            continue;
        }
        let (r, g, b) = (r8 as f32 / 255.0, g8 as f32 / 255.0, b8 as f32 / 255.0);
        let mx = r.max(g).max(b);
        let mn = r.min(g).min(b);
        let d = mx - mn;
        let s = d / mx.max(1e-6f32);
        let h = if mx == r {
            np_mod((g - b) / d, 6.0)
        } else if mx == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        } * 60.0;
        let mut out = [r, g, b];
        let mut done = false;
        for &(centre, shift, fs, fv) in plan {
            let dist = (np_mod(h - centre as f32 + 180.0, 360.0) - 180.0).abs();
            let w = if done { 0.0 } else { ((FADE as f32 - dist) / (FADE - FULL) as f32).clamp(0.0, 1.0) };
            if w <= 0.0 {
                continue;
            }
            let nh = np_mod(h + shift as f32, 360.0);
            let ns = (s * fs as f32).clamp(0.0, 1.0);
            let nv = (mx * fv as f32).clamp(0.0, 1.0);
            let c = nv * ns;
            let x = c * (1.0 - (np_mod(nh / 60.0, 2.0) - 1.0).abs());
            let m = nv - c;
            let k = (np_floordiv(nh, 60.0) as i64).rem_euclid(6);
            let z = 0.0f32;
            let (r_, g_, b_) = match k {
                0 => (c, x, z),
                1 => (x, c, z),
                2 => (z, c, x),
                3 => (z, x, c),
                4 => (x, z, c),
                _ => (c, z, x),
            };
            let new = [r_ + m, g_ + m, b_ + m];
            for i in 0..3 {
                out[i] += (new[i] - out[i]) * w;
            }
            done = true;
        }
        if done {
            any = true;
            for i in 0..3 {
                p[i] = (out[i] * 255.0).round_ties_even() as i64 as u8;
            }
        }
    }
    any
}

type CacheKey = (PathBuf, Option<SystemTime>, Vec<(String, String)>);

fn cache() -> &'static Mutex<HashMap<CacheKey, Vec<u8>>> {
    static C: OnceLock<Mutex<HashMap<CacheKey, Vec<u8>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `served(path, rel, chosen)`: the bytes to serve for web file `path`
/// (`rel` relative to web/) with the chosen colours, or None to serve the
/// file as it is.
pub fn served(path: &Path, rel: &str, chosen: &[(String, String)]) -> std::io::Result<Option<Vec<u8>>> {
    if chosen.is_empty() || !applies(rel) {
        return Ok(None);
    }
    let mtime = std::fs::metadata(path)?.modified().ok();
    let mut sorted = chosen.to_vec();
    sorted.sort();
    let key = (path.to_path_buf(), mtime, sorted);
    if let Some(v) = cache().lock().get(&key) {
        return Ok(Some(v.clone()));
    }
    let pl = plan(chosen);
    let data = std::fs::read(path)?;
    let out = if path.to_string_lossy().to_lowercase().ends_with(".png") {
        recolour_image(&data, &pl).unwrap_or(data)
    } else {
        recolour_text(&String::from_utf8_lossy(&data), &pl).into_bytes()
    };
    let mut c = cache().lock();
    if c.len() > 64 {
        c.clear();
    }
    c.insert(key, out.clone());
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_recolour() {
        let chosen = colours(&json!({"defense_color": "#3366ff", "attack_color": "#ff4e5d"}));
        assert_eq!(chosen, vec![("defense_color".to_string(), "#3366ff".to_string())]);
        let p = plan(&chosen);
        let out = recolour_text("a{color:#00ffcc} b{color:#888888} c{color: rgba(0, 255, 204, 0.5)}", &p);
        assert!(!out.contains("#00ffcc"));
        assert!(out.contains("#888888"));
        assert!(applies("hud/Main.css"));
        assert!(!applies("hud/Resources/Agentes/x.png"));
        assert!(applies("hud/Resources/HUD-1.png"));
    }
}
