//! Port of apps/codhud/codhud/detect.py: reading the CoD caster HUD off the
//! game's picture (a 1920x1080 RGB frame): is the HUD on screen, and whose
//! scoreboard row is the spectated player's. (The players' names are read
//! in names.rs.)
//!
//! The rules are the CoD Scoreboard Suite's: a pixel "matches" a colour when
//! no channel is further from it than the tolerance.

use crate::py::{item, repr_str, to_float, to_num, PyErr};
use scc_core::pyjson::truthy;
use scc_valreader::pil::Image;
use serde_json::Value;

/// Debounce for the HUD detector, in seconds: the HUD has to be gone this
/// long before the overlay hides, and back this long before it shows again.
pub const HUD_LOSS_GRACE: f64 = 0.35;
pub const HUD_GAIN_CONFIRM: f64 = 0.08;

pub type Rgb = (u8, u8, u8);

/// `hex_rgb(text)`: "#23252D" (or "23252D", "#fff") -> (r, g, b).
pub fn hex_rgb(text: &str) -> Result<Rgb, PyErr> {
    let t = text.trim();
    let t = t.trim_start_matches('#');
    let t: String = if t.chars().count() == 3 { t.chars().flat_map(|c| [c, c]).collect() } else { t.to_string() };
    if t.len() != 6 || !t.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(PyErr::value(format!("not a colour: {}", repr_str(&t))));
    }
    let v = |i: usize| u8::from_str_radix(&t[i..i + 2], 16).unwrap();
    Ok((v(0), v(2), v(4)))
}

/// `hex_rgb` of a setting (`None` is "").
pub fn hex_rgb_v(v: &Value) -> Result<Rgb, PyErr> {
    match v {
        Value::String(s) => hex_rgb(s),
        Value::Null => hex_rgb(""),
        Value::Bool(false) => hex_rgb(""),
        other => Err(PyErr::new("AttributeError", format!("'{}' object has no attribute 'strip'", crate::py::type_name(other)))),
    }
}

/// `hex_list(text)`: every colour in "a, b; c".
pub fn hex_list(text: &str) -> Vec<Rgb> {
    let re = regex::Regex::new(r"[,\s;]+").unwrap();
    re.split(text).filter_map(|t| hex_rgb(t).ok()).collect()
}

/// `rgb_hex(rgb)`: "#23252D".
pub fn rgb_hex(rgb: Rgb) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb.0, rgb.1, rgb.2)
}

/// `pixel(frame, x, y)`: the colour there, or None off the picture.
pub fn pixel(frame: &Image, x: f64, y: f64) -> Option<Rgb> {
    let (w, h) = (frame.width as f64, frame.height as f64);
    if 0.0 <= x && x < w && 0.0 <= y && y < h {
        let p = frame.px(x as usize, y as usize);
        Some((p[0], p[1], p[2]))
    } else {
        None
    }
}

/// `pixel(frame, p["x"], p["y"])` of a setting.
pub fn pixel_at(frame: &Image, p: &Value) -> Result<Option<Rgb>, PyErr> {
    let x = to_num(item(p, "x")?, "int")?;
    let y = to_num(item(p, "y")?, "int")?;
    Ok(pixel(frame, x, y))
}

/// `matches(rgb, colour, tolerance)`.
pub fn matches(rgb: Option<Rgb>, colour: Rgb, tolerance: f64) -> bool {
    match rgb {
        None => false,
        Some(c) => {
            let d = [(c.0 as i32 - colour.0 as i32).abs(), (c.1 as i32 - colour.1 as i32).abs(), (c.2 as i32 - colour.2 as i32).abs()];
            (*d.iter().max().unwrap() as f64) <= tolerance
        }
    }
}

/// `hud_reading(frame, cfg)`: "on" (the HUD is up), "score" (only the score
/// box, when score_box_only is set) or "off"; with the pixels' colours
/// (score box, right scoreboard, left scoreboard).
pub fn hud_reading(frame: &Image, cfg: &Value) -> Result<(&'static str, [Option<String>; 3]), PyErr> {
    let d = item(cfg, "detector")?;
    let p1 = item(d, "pixel1")?;
    let boards = [item(d, "pixel2")?, item(d, "pixel3")?];
    let rgb1 = pixel_at(frame, p1)?;
    let one = matches(rgb1, hex_rgb_v(item(p1, "color")?)?, to_float(item(p1, "tolerance")?)?);
    let check = boards[0].get("enabled").map(truthy).unwrap_or(true);
    let mut rgbs = [None, None];
    if check {
        for (i, p) in boards.iter().enumerate() {
            rgbs[i] = pixel_at(frame, p)?;
        }
    }
    let two = if !check {
        true
    } else {
        let mut all = true;
        for (c, p) in rgbs.iter().zip(boards.iter()) {
            if !matches(*c, hex_rgb_v(item(p, "color")?)?, to_float(item(p, "tolerance")?)?) {
                all = false;
                break;
            }
        }
        all
    };
    let state = if one && two {
        "on"
    } else if one && check && d.get("score_box_only").map(truthy).unwrap_or(false) {
        "score"
    } else {
        "off"
    };
    Ok((state, [rgb1.map(rgb_hex), rgbs[0].map(rgb_hex), rgbs[1].map(rgb_hex)]))
}

/// `HudDebounce`: a change in the detector's reading only counts once it
/// has lasted: HUD_LOSS_GRACE to hide, HUD_GAIN_CONFIRM to show (at least
/// two reads).
#[derive(Clone, Debug, Default)]
pub struct HudDebounce {
    pub state: Option<&'static str>,
    cand: Option<&'static str>,
    since: f64,
    count: u32,
}

impl HudDebounce {
    pub fn new() -> HudDebounce {
        HudDebounce::default()
    }

    pub fn feed(&mut self, raw: &'static str, now: f64) -> &'static str {
        match self.state {
            None => self.state = Some(raw),
            Some(s) if s == raw => self.cand = None,
            Some(_) => {
                if Some(raw) != self.cand {
                    self.cand = Some(raw);
                    self.since = now;
                    self.count = 0;
                }
                self.count += 1;
                let hold = if raw == "off" { HUD_LOSS_GRACE } else { HUD_GAIN_CONFIRM };
                if self.count >= 2 && now - self.since >= hold {
                    self.state = Some(raw);
                    self.cand = None;
                }
            }
        }
        self.state.unwrap()
    }
}

/// `spectated(frame, cfg)`: each row: is it the spectated player's (its name
/// cell isn't the idle colour).
pub fn spectated(frame: &Image, cfg: &Value) -> Result<Vec<bool>, PyErr> {
    let s = item(cfg, "spectated")?;
    let idle = hex_rgb_v(item(s, "idle_color")?)?;
    let tolerance = match s.get("tolerance") {
        Some(t) => to_float(t)?,
        None => 0.0,
    };
    let mut out = Vec::new();
    let pixels = item(s, "pixels")?;
    let list: &[Value] = pixels.as_array().map(|a| a.as_slice()).unwrap_or(&[]);
    for p in list.iter().take(8) {
        let rgb = if p.get("enabled").map(truthy).unwrap_or(true) { pixel_at(frame, p)? } else { None };
        out.push(rgb.is_some() && !matches(rgb, idle, tolerance));
    }
    Ok(out)
}

/// `crop(frame, x, y, w, h)`: frame[y:y+h, x:x+w], padded with black where it
/// runs off the picture.
pub fn crop(frame: &Image, x: i64, y: i64, w: i64, h: i64) -> Image {
    let (w, h) = (w.max(1), h.max(1));
    frame.crop(x, y, x + w, y + h)
}

/// `crop` of a box setting ({"x", "y", "w", "h"}), `int()` of each.
pub fn crop_box(frame: &Image, b: &Value) -> Result<Image, PyErr> {
    let n = |k: &str| -> Result<i64, PyErr> { crate::py::to_int(item(b, k)?) };
    Ok(crop(frame, n("x")?, n("y")?, n("w")?, n("h")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours() {
        assert_eq!(hex_rgb("#23252D").unwrap(), (0x23, 0x25, 0x2d));
        assert_eq!(hex_rgb("fff").unwrap(), (255, 255, 255));
        assert_eq!(hex_rgb("zz").unwrap_err().repr(), "ValueError(\"not a colour: 'zz'\")");
        assert_eq!(rgb_hex((1, 2, 255)), "#0102FF");
        assert_eq!(hex_list("#fff, 000000; nope"), vec![(255, 255, 255), (0, 0, 0)]);
    }

    #[test]
    fn debounce() {
        let mut d = HudDebounce::new();
        assert_eq!(d.feed("on", 0.0), "on");
        assert_eq!(d.feed("off", 0.10), "on");
        assert_eq!(d.feed("off", 0.30), "on");
        assert_eq!(d.feed("on", 0.32), "on");
        d.feed("off", 1.0);
        assert_eq!(d.feed("off", 1.2), "on");
        assert_eq!(d.feed("off", 1.0 + HUD_LOSS_GRACE), "off");
        d.feed("on", 2.0);
        assert_eq!(d.feed("on", 2.0 + HUD_GAIN_CONFIRM), "on");
    }
}
