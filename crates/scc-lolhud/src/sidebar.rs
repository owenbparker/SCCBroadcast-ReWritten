//! Port of apps/lolhud/lolhud/sidebar.py: each player's health and mana off
//! the spectator side bars.
//!
//! Riot's live game data has no health or mana, but the spectator screen
//! shows both teams down the sides (blue on the left, red on the right):
//! each player's portrait with a green health bar and a mana bar under it.
//! This measures how full each bar is from the same capture of the League
//! window as the top bar's gold (ocr.rs): a filled part is coloured, an
//! empty part dark. It also takes the raw readings cooldowns.rs works from
//! (the spell / ultimate pictures cut into slices, the portrait's colours).

use crate::pil::Img;
use crate::py::{fnum, round0, round_n};
use serde_json::{json, Map, Value};

pub const REF_HEIGHT: f64 = 1080.0;
/// Rows of the screen the bars need (1080p).
pub const ROWS: i64 = 650;
pub const PLAYERS: usize = 5;
pub const SECTORS: usize = 24;

/// `BARS`: where the bars are on a 1920x1080 spectator screen.
pub fn bars_default() -> Value {
    json!({"x": [31, 73], "hp_y": 209, "mana_y": 218, "step": 102.75})
}

/// `ICONS` (1080p, first player; x from that side's edge).
pub struct Icons {
    pub spells: [(f64, f64); 2],
    pub spell_r: f64,
    pub ult: (f64, f64),
    pub ult_r: f64,
    pub face: (f64, f64, f64, f64),
}

pub const ICONS: Icons =
    Icons { spells: [(15.0, 166.5), (15.0, 190.5)], spell_r: 8.0, ult: (71.5, 162.5), ult_r: 7.5, face: (34.0, 163.0, 68.0, 184.0) };
pub const STEP: f64 = 102.75;

fn lit(p: [u8; 3]) -> bool {
    let hi = *p.iter().max().unwrap() as i32;
    let lo = *p.iter().min().unwrap() as i32;
    (hi > 85 && hi - lo > 45) || lo > 150
}

fn dark(p: [u8; 3]) -> bool {
    *p.iter().max().unwrap() < 70
}

/// `fill(image, x0, x1, y, s)`: how full the bar between columns x0..x1 on
/// row y is (0-1), or None when it doesn't look like a bar. Err: a pixel
/// outside the picture (Python's IndexError).
pub fn fill(image: &Img, x0: i64, x1: i64, y: i64, s: f64) -> Result<Option<f64>, ()> {
    let rs = round0(s);
    let rows: Vec<i64> = [y - rs, y, y + rs].into_iter().filter(|r| *r >= 0 && *r < image.h as i64).collect();
    let (mut lit_n, mut dark_n) = (0usize, 0usize);
    let mut marks: Vec<Option<u8>> = Vec::new();
    for x in (x0 + 1)..(x1 - 1) {
        let mut votes = 0;
        let mut all_dark = true;
        for &r in &rows {
            let p = image.at(x, r).ok_or(())?;
            if lit(p) {
                votes += 1;
            }
            if !dark(p) {
                all_dark = false;
            }
        }
        if votes * 2 > rows.len() {
            lit_n += 1;
            marks.push(Some(1));
        } else if all_dark {
            dark_n += 1;
            marks.push(Some(0));
        } else {
            marks.push(None);
        }
    }
    let n = marks.len();
    if n == 0 || ((lit_n + dark_n) as f64) < n as f64 * 0.8 {
        return Ok(None);
    }
    // A bar fills from the left: lit columns after the first dark run are noise.
    let first_dark = marks.iter().position(|m| *m == Some(0));
    let stray = match first_dark {
        Some(fd) => marks.iter().enumerate().filter(|(i, m)| **m == Some(1) && *i > fd).count(),
        None => 0,
    };
    if stray as f64 > 2f64.max(n as f64 * 0.1) {
        return Ok(None);
    }
    Ok(Some(round_n(lit_n as f64 / n as f64, 3)))
}

fn num(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}

/// `read_bars(image, height, bars)`: {"blue": [{"hp", "mana", "icons"}, ...5], "red": [...]}.
/// Err: Python's IndexError (a bar outside the picture), as `repr()` says it.
pub fn read_bars(image: &Img, height: Option<f64>, bars: Option<&Value>) -> Result<Value, String> {
    let height = height.unwrap_or(image.h as f64);
    let default = bars_default();
    let b = match bars {
        Some(v) if scc_core::pyjson::truthy(v) => v,
        _ => &default,
    };
    let s = height / REF_HEIGHT;
    let xs = b.get("x").and_then(Value::as_array).cloned().unwrap_or_default();
    let xa = xs.first().and_then(Value::as_f64).unwrap_or(31.0);
    let xz = xs.get(1).and_then(Value::as_f64).unwrap_or(73.0);
    let mut out = Map::new();
    for team in ["blue", "red"] {
        let (a, z) = (round0(xa * s), round0(xz * s));
        let (x0, x1) = if team == "blue" { (a, z) } else { (image.w as i64 - z, image.w as i64 - a) };
        let mut players = Vec::new();
        for i in 0..PLAYERS {
            let mut row = Map::new();
            for kind in ["hp", "mana"] {
                let y = round0((num(b, &format!("{}_y", kind)) + i as f64 * num(b, "step")) * s);
                let v = if y < image.h as i64 {
                    fill(image, x0, x1, y, s).map_err(|_| "IndexError('image index out of range')".to_string())?
                } else {
                    None
                };
                row.insert(kind.into(), v.map(fnum).unwrap_or(Value::Null));
            }
            row.insert("icons".into(), read_icons(image, s, team, i).unwrap_or(Value::Null));
            players.push(Value::Object(row));
        }
        out.insert(team.into(), Value::Array(players));
    }
    Ok(Value::Object(out))
}

/// `sectors(px, cx, cy, r, n, round_)`: mean brightness of n slices,
/// clockwise from 12 o'clock. Err: a pixel outside the picture.
pub fn sectors(img: &Img, cx: f64, cy: f64, r: f64, n: usize, round_: bool) -> Result<Vec<f64>, ()> {
    let mut acc = vec![0.0f64; n];
    let mut cnt = vec![0usize; n];
    let (y0, y1) = ((cy - r).trunc() as i64, (cy + r).trunc() as i64);
    let (x0, x1) = ((cx - r).trunc() as i64, (cx + r).trunc() as i64);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let (dx, dy) = (x as f64 + 0.5 - cx, y as f64 + 0.5 - cy);
            if dx.abs() > r || dy.abs() > r || (round_ && dx * dx + dy * dy > r * r) || dx * dx + dy * dy < 1.0 {
                continue;
            }
            let deg = dx.atan2(-dy).to_degrees().rem_euclid(360.0);
            let k = ((deg / 360.0 * n as f64) as usize) % n;
            let p = img.at(x, y).ok_or(())?;
            acc[k] += (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0;
            cnt[k] += 1;
        }
    }
    Ok(acc.iter().zip(&cnt).map(|(a, c)| if *c > 0 { round_n(a / *c as f64, 1) } else { 0.0 }).collect())
}

/// `face(px, box, team, width, s)`: mean colour of each cell of a 4x2 grid.
pub fn face(img: &Img, bx: (f64, f64, f64, f64), team: &str, width: f64, s: f64) -> Result<Vec<i64>, ()> {
    let (mut x0, y0, mut x1, y1) = bx;
    if team != "blue" {
        let (a, b) = (width / s - x1, width / s - x0);
        x0 = a;
        x1 = b;
    }
    let (gw, gh) = (4usize, 2usize);
    let mut out = Vec::new();
    for gy in 0..gh {
        for gx in 0..gw {
            let a = x0 + (x1 - x0) * gx as f64 / gw as f64;
            let b = x0 + (x1 - x0) * (gx + 1) as f64 / gw as f64;
            let c = y0 + (y1 - y0) * gy as f64 / gh as f64;
            let d = y0 + (y1 - y0) * (gy + 1) as f64 / gh as f64;
            let mut tot = [0i64; 3];
            let mut n = 0i64;
            for y in round0(c * s)..round0(d * s) {
                for x in round0(a * s)..round0(b * s) {
                    let p = img.at(x, y).ok_or(())?;
                    for k in 0..3 {
                        tot[k] += p[k] as i64;
                    }
                    n += 1;
                }
            }
            for t in tot {
                out.push(if n > 0 { round0(t as f64 / n as f64) } else { 0 });
            }
        }
    }
    Ok(out)
}

/// `read_icons(rgb, s, team, i)`: the raw readings cooldowns.rs works from.
pub fn read_icons(img: &Img, s: f64, team: &str, i: usize) -> Option<Value> {
    let ic = &ICONS;
    let w = img.w as f64;
    let dy = i as f64 * STEP;
    let x_of = |x: f64| if team == "blue" { x * s } else { w - x * s };
    if (ic.face.3 + dy) * s >= img.h as f64 {
        return None;
    }
    let mut spells = Vec::new();
    for (x, y) in ic.spells {
        spells.push(json!(sectors(img, x_of(x), (y + dy) * s, ic.spell_r * s, SECTORS, false).ok()?));
    }
    let ult = sectors(img, x_of(ic.ult.0), (ic.ult.1 + dy) * s, ic.ult_r * s, SECTORS, true).ok()?;
    let face = face(img, (ic.face.0, ic.face.1 + dy, ic.face.2, ic.face.3 + dy), team, w, s).ok()?;
    Some(json!({"spells": spells, "ult": ult, "face": face}))
}

/// `plausible(bars)`: most health bars read (the side bars are on screen).
pub fn plausible(bars: &Value) -> bool {
    let mut n = 0;
    if let Some(o) = bars.as_object() {
        for t in o.values() {
            for p in t.as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
                if !p.get("hp").map(Value::is_null).unwrap_or(true) {
                    n += 1;
                }
            }
        }
    }
    n >= 6
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    pub fn fixture(name: &str) -> PathBuf {
        scc_core::paths::resource_root().join("apps/lolhud/tests/fixtures").join(name)
    }

    // (test_hud.py SidebarTests)
    #[test]
    fn reads_health_and_mana_off_the_side_bars() {
        let image = Img::open_rgb_file(&fixture("spectator_sidebars.png")).unwrap();
        let bars = read_bars(&image, Some(1080.0), None).unwrap();
        let hp: Vec<f64> = ["blue", "red"]
            .iter()
            .flat_map(|t| bars[t].as_array().unwrap().iter().map(|p| round_n(p["hp"].as_f64().unwrap(), 1)).collect::<Vec<_>>())
            .collect();
        assert_eq!(hp, vec![1.0, 1.0, 1.0, 0.9, 1.0, 0.7, 0.8, 0.9, 1.0, 1.0]);
        assert!((bars["blue"][0]["mana"].as_f64().unwrap() - 0.62).abs() <= 0.05);
        assert_eq!(bars["blue"][2]["mana"].as_f64().unwrap(), 0.0);
        assert!((bars["red"][1]["mana"].as_f64().unwrap() - 0.25).abs() <= 0.05);
        assert!(plausible(&bars));
        let mut blank = Img::new(1920, 650, 3, 0);
        for p in blank.px.chunks_exact_mut(3) {
            p.copy_from_slice(&[70, 110, 70]);
        }
        assert!(!plausible(&read_bars(&blank, Some(1080.0), None).unwrap()));
    }
}
