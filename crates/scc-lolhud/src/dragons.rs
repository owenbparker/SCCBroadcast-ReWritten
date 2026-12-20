//! Port of apps/lolhud/lolhud/dragons.py: which dragon has spawned, from the
//! "Dragon has spawned!" banner.
//!
//! League's game data only names a dragon once it's killed, so until the
//! rift forms (the third dragon) the HUD can't know the next one's element.
//! The game does show it, though: the banner in the middle of the screen has
//! the dragon's portrait. This tells the element from the portrait's colours:
//!
//! ```text
//! Infernal  fiery orange and red, strongly coloured
//! Mountain  brown stone (warm but dull)
//! Ocean     blue-green          Hextech  blue and violet
//! Chemtech  toxic green         Cloud    pale, nearly white
//! ```
//!
//! and says nothing when the colours don't clearly point one way. Each
//! banner it reads is saved in the app's dragon-banners folder, for checking.

use crate::ocr::{prepare, scaled_box, Ocr};
use crate::pil::{Filter, Img};
use crate::py::round0;
use scc_core::log::Log;
use std::path::Path;

/// On a 1920x1080 screen (centred, scaled by height like the top bar).
pub const BANNER_TEXT: [f64; 4] = [800.0, 222.0, 320.0, 38.0]; // "Dragon has spawned!"
/// centre x, y and radius of the round portrait
pub const PORTRAIT: (f64, f64, f64) = (958.0, 167.0, 34.0);
/// rows of the screen the banner needs
pub const TOP_ROWS: i64 = 270;

fn crop_box(image: &Img, b: [f64; 4], height: f64) -> Img {
    let (x0, y0, x1, y1) = scaled_box(b, image.w as f64, height);
    image.crop(x0, y0, x1, y1)
}

/// `banner_showing(image, height)`: cheap check: is there a line of the
/// banner's beige text?
pub fn banner_showing(image: &Img, height: f64) -> bool {
    let crop = crop_box(image, BANNER_TEXT, height);
    let crop = crop.resize(1.max(crop.w / 2), 1.max(crop.h / 2), Filter::Bicubic);
    let n = crop.w * crop.h;
    let beige = crop
        .px
        .chunks_exact(3)
        .filter(|p| {
            let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
            r > 190 && g > 165 && b < 190 && r - b > 30
        })
        .count();
    beige as f64 / n.max(1) as f64 > 0.06
}

/// `colorsys.rgb_to_hsv`.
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
    ((h / 6.0).rem_euclid(1.0), s, v)
}

/// `portrait_colours(image, height)`: shares of the portrait's colours.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Colours {
    pub warm: f64,
    pub green: f64,
    pub teal: f64,
    pub blue: f64,
    pub whitish: f64,
    pub saturation: f64,
}

pub fn portrait_colours(image: &Img, height: f64) -> Colours {
    let s = height / 1080.0;
    let (cx, cy, r) = PORTRAIT;
    let x = image.w as f64 / 2.0 + (cx - 960.0) * s;
    let (y, r) = (cy * s, r * s);
    let crop = image.crop(round0(x - r), round0(y - r), round0(x + r), round0(y + r));
    let size = crop.w;
    let (mut warm, mut green, mut teal, mut blue, mut whitish) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let (mut coloured, mut total) = (0usize, 0usize);
    let mut sat = 0.0;
    let half = size as f64 / 2.0;
    for (i, p) in crop.px.chunks_exact(crop.bands.max(1)).enumerate() {
        let px = (i % size.max(1)) as f64 - half;
        let py = (i / size.max(1)) as f64 - half;
        if px * px + py * py > half * half {
            continue;
        }
        let (rr, gg, bb) = if crop.bands >= 3 { (p[0], p[1], p[2]) } else { (p[0], p[0], p[0]) };
        let (h, sv, v) = rgb_to_hsv(rr as f64 / 255.0, gg as f64 / 255.0, bb as f64 / 255.0);
        let h = h * 360.0;
        total += 1;
        sat += sv;
        if sv < 0.2 && v > 0.7 {
            whitish += 1;
        }
        if sv <= 0.35 || v <= 0.25 {
            continue;
        }
        coloured += 1;
        if !(45.0..320.0).contains(&h) {
            warm += 1;
        } else if (60.0..150.0).contains(&h) {
            green += 1;
        } else if (150.0..200.0).contains(&h) {
            teal += 1;
        } else if (200.0..320.0).contains(&h) {
            blue += 1;
        }
    }
    let share = |n: usize| if coloured > 0 { n as f64 / coloured as f64 } else { 0.0 };
    Colours {
        warm: share(warm),
        green: share(green),
        teal: share(teal),
        blue: share(blue),
        whitish: whitish as f64 / total.max(1) as f64,
        saturation: sat / total.max(1) as f64,
    }
}

/// `classify(c)`: the dragon's element from portrait_colours(), or None if unsure.
pub fn classify(c: &Colours) -> Option<&'static str> {
    if c.whitish > 0.3 {
        return Some("Cloud");
    }
    if c.warm > 0.6 {
        return Some(if c.saturation >= 0.5 { "Infernal" } else { "Mountain" });
    }
    for (v, name) in [(c.green, "Chemtech"), (c.teal, "Ocean"), (c.blue, "Hextech")] {
        if v > 0.5 {
            return Some(name);
        }
    }
    None
}

/// `read_banner(image, ocr, height, folder)`: (element or None, banner
/// text) if a dragon's spawn banner is up, else None.
pub fn read_banner(image: &Img, ocr: &dyn Ocr, height: f64, folder: Option<&Path>, log: &Log) -> Result<Option<(Option<String>, String)>, String> {
    if !banner_showing(image, height) {
        return Ok(None);
    }
    let crop = crop_box(image, BANNER_TEXT, height);
    let text = ocr.read(&prepare(&crop, 2))?;
    let low = text.to_lowercase();
    if !(low.contains("drag") || low.contains("drake")) || !low.contains("spawn") {
        return Ok(None);
    }
    if low.contains("elder") {
        return Ok(Some((Some("Elder".into()), text)));
    }
    let element = classify(&portrait_colours(image, height)).map(str::to_string);
    if let Some(folder) = folder {
        let save = || -> std::io::Result<()> {
            std::fs::create_dir_all(folder)?;
            let s = height / 1080.0;
            let w2 = image.w as f64 / 2.0;
            let shot = image.crop(round0(w2 - 140.0 * s), round0(100.0 * s), round0(w2 + 140.0 * s), round0(265.0 * s));
            let name = format!("{}{}.png", scc_core::util::strftime("%Y%m%d-%H%M%S-"), element.as_deref().unwrap_or("unsure"));
            std::fs::write(folder.join(name), shot.png())?;
            let mut names: Vec<String> =
                std::fs::read_dir(folder)?.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            let n = names.len();
            for old in names.into_iter().take(n.saturating_sub(40)) {
                // keep the last 40
                std::fs::remove_file(folder.join(old))?;
            }
            Ok(())
        };
        if let Err(e) = save() {
            log.warn(format!("Couldn't save the dragon banner: {}", e));
        }
    }
    Ok(Some((element, text)))
}
