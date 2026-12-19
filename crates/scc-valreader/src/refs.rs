//! Port of apps/valhud/valhud/reader.py (its pictures to compare against):
//! the agents' HUD icons and real spectator portraits, the weapon and round
//! win silhouettes, the shield / ult READY / timeout shapes and the observer
//! card's busts, each loaded once and kept, and the matching itself
//! (`identify_agent`, `identify_weapon`, `win_type`, `_silhouette`).

use crate::np::{round_nd, sum_f32};
use crate::pil::{Filter, Image, Mode};
use parking_lot::Mutex;
use scc_vision::Prepared;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

static WEB_DIR: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

/// The VALORANT HUD's web folder (apps/valhud/web in the resources): where
/// the reader's pictures are.
pub fn web_dir() -> PathBuf {
    let cell = WEB_DIR.get_or_init(|| Mutex::new(None));
    if let Some(p) = cell.lock().clone() {
        return p;
    }
    scc_core::paths::part_web("valhud")
}

/// Use another web folder (tests). Clears every picture kept.
pub fn set_web_dir(path: Option<PathBuf>) {
    *WEB_DIR.get_or_init(|| Mutex::new(None)).lock() = path;
    clear_caches();
}

pub fn refs_dir() -> PathBuf {
    web_dir().join("reader_refs")
}

fn open(path: &std::path::Path) -> Option<Image> {
    Image::open(path).ok()
}

/// An image as float RGB values (f64, (h*w*3)) and a mask.
#[derive(Clone)]
pub struct Icon {
    pub w: usize,
    pub h: usize,
    pub rgb: Vec<f64>,
    pub mask: Vec<bool>,
}

type IconKey = (String, usize);

fn icons() -> &'static Mutex<HashMap<IconKey, Arc<Icon>>> {
    static C: OnceLock<Mutex<HashMap<IconKey, Arc<Icon>>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// `_agent_icon(agent, size)`: the HUD's icon at size x size (Lanczos), its
/// RGB and where it's opaque (alpha > 128). A missing picture matches nothing.
pub fn agent_icon(agent: &str, size: usize) -> Arc<Icon> {
    let key = (agent.to_string(), size);
    if let Some(i) = icons().lock().get(&key) {
        return i.clone();
    }
    let path = web_dir().join("hud").join("Resources").join("Agentes").join(agent).join(format!("{agent}.png"));
    let icon = match open(&path) {
        Some(img) => {
            let t = img.convert(Mode::RGBA).resize(size, size, Filter::Lanczos);
            let mut rgb = Vec::with_capacity(size * size * 3);
            let mut mask = Vec::with_capacity(size * size);
            for p in t.data.chunks_exact(4) {
                rgb.extend([p[0] as f64, p[1] as f64, p[2] as f64]);
                mask.push(p[3] > 128);
            }
            Icon { w: size, h: size, rgb, mask }
        }
        None => Icon { w: size, h: size, rgb: vec![0.0; size * size * 3], mask: vec![false; size * size] },
    };
    let icon = Arc::new(icon);
    icons().lock().insert(key, icon.clone());
    icon
}

type RefsKey = (String, String);

fn refs_cache() -> &'static Mutex<HashMap<RefsKey, Arc<Vec<Image>>>> {
    static C: OnceLock<Mutex<HashMap<RefsKey, Arc<Vec<Image>>>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// `_agent_refs(agent, kind)`: real spectator portraits
/// (web/reader_refs/<Agent>-<kind>*.png), RGB.
pub fn agent_refs(agent: &str, kind: Option<&str>) -> Arc<Vec<Image>> {
    let key = (agent.to_string(), kind.unwrap_or("").to_string());
    if let Some(v) = refs_cache().lock().get(&key) {
        return v.clone();
    }
    let mut out = vec![];
    if let Some(kind) = kind.filter(|k| !k.is_empty()) {
        let dir = refs_dir();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let mut names: Vec<String> = rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            let want = format!("{agent}-{kind}").to_lowercase();
            for name in names {
                if name.to_lowercase().starts_with(&want) && name.ends_with(".png") {
                    if let Some(img) = open(&dir.join(&name)) {
                        out.push(img.convert(Mode::RGB));
                    }
                }
            }
        }
    }
    let v = Arc::new(out);
    refs_cache().lock().insert(key, v.clone());
    v
}

fn templates_of(rgb: &[f64], mask: &[f64], count: usize, n: usize) -> Prepared {
    scc_vision::templates(rgb, mask, count, n).expect("template shapes")
}

type BankKey = (Vec<String>, usize);

fn icon_banks() -> &'static Mutex<HashMap<BankKey, Arc<Prepared>>> {
    static C: OnceLock<Mutex<HashMap<BankKey, Arc<Prepared>>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// `_icon_bank(agents, s)`: templates() of these agents' icons at size s.
pub fn icon_bank(agents: &[String], s: usize) -> Arc<Prepared> {
    let key = (agents.to_vec(), s);
    if let Some(b) = icon_banks().lock().get(&key) {
        return b.clone();
    }
    let mut rgb = Vec::with_capacity(agents.len() * s * s * 3);
    let mut mask = Vec::with_capacity(agents.len() * s * s);
    for a in agents {
        let i = agent_icon(a, s);
        rgb.extend_from_slice(&i.rgb);
        mask.extend(i.mask.iter().map(|&m| if m { 1.0 } else { 0.0 }));
    }
    let bank = Arc::new(templates_of(&rgb, &mask, agents.len(), s * s));
    let mut c = icon_banks().lock();
    if c.len() > 64 {
        c.clear();
    }
    c.insert(key, bank.clone());
    bank
}

/// One size of real portraits: (h, w), templates, the agent index of each.
pub struct RefBank {
    pub h: usize,
    pub w: usize,
    pub bank: Prepared,
    pub owner: Vec<usize>,
}

type RefBanksKey = (Vec<String>, String);

fn ref_banks_cache() -> &'static Mutex<HashMap<RefBanksKey, Arc<Vec<RefBank>>>> {
    static C: OnceLock<Mutex<HashMap<RefBanksKey, Arc<Vec<RefBank>>>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// `_refs_banks(agents, kind)`.
pub fn refs_banks(agents: &[String], kind: Option<&str>) -> Arc<Vec<RefBank>> {
    let key = (agents.to_vec(), kind.unwrap_or("").to_string());
    if let Some(b) = ref_banks_cache().lock().get(&key) {
        return b.clone();
    }
    // (sizes in the order first seen, like the Python dict)
    let mut found: Vec<((usize, usize), Vec<(usize, Image)>)> = vec![];
    for (i, agent) in agents.iter().enumerate() {
        for r in agent_refs(agent, kind).iter() {
            let shape = (r.height, r.width);
            match found.iter_mut().find(|(s, _)| *s == shape) {
                Some((_, v)) => v.push((i, r.clone())),
                None => found.push((shape, vec![(i, r.clone())])),
            }
        }
    }
    let mut banks = vec![];
    for ((h, w), refs) in found {
        let mut rgb = Vec::with_capacity(refs.len() * h * w * 3);
        for (_, r) in &refs {
            rgb.extend(r.data.iter().map(|&v| v as f64));
        }
        let mask = vec![1.0; refs.len() * h * w];
        banks.push(RefBank { h, w, bank: templates_of(&rgb, &mask, refs.len(), h * w), owner: refs.iter().map(|(i, _)| *i).collect() });
    }
    let banks = Arc::new(banks);
    let mut c = ref_banks_cache().lock();
    if c.len() > 64 {
        c.clear();
    }
    c.insert(key, banks.clone());
    banks
}

type IdentKey = (usize, usize, Vec<u8>, Vec<usize>, i64, Vec<String>, String);

fn identified() -> &'static Mutex<HashMap<IdentKey, Vec<(f64, String)>>> {
    static C: OnceLock<Mutex<HashMap<IdentKey, Vec<(f64, String)>>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// `identify_agent(crop, sizes, slack, agents, kind)`: [(score, agent)]
/// best first, for a portrait crop whose top-left is roughly where the icon
/// starts (within `slack` px). kind ("top" / "row") also compares against
/// real portraits. The same pixels asked about again give the answer
/// worked out then.
pub fn identify_agent(crop: &Image, sizes: &[usize], slack: i64, agents: Option<&[String]>, kind: Option<&str>) -> Vec<(f64, String)> {
    let agents: Vec<String> = match agents {
        Some(a) if !a.is_empty() => a.to_vec(),
        _ => crate::game::AGENTS.iter().map(|s| s.to_string()).collect(),
    };
    let key = (crop.width, crop.height, crop.data.clone(), sizes.to_vec(), slack, agents.clone(), kind.unwrap_or("").to_string());
    if let Some(done) = identified().lock().get(&key) {
        return done.clone();
    }
    let out = identify_agent_inner(crop, sizes, slack, &agents, kind);
    let mut c = identified().lock();
    if c.len() >= 256 {
        c.clear();
    }
    c.insert(key, out.clone());
    out
}

fn identify_agent_inner(crop: &Image, sizes: &[usize], slack: i64, agents: &[String], kind: Option<&str>) -> Vec<(f64, String)> {
    let c = crop.rgb_pixels();
    let (hh, ww) = (crop.height, crop.width);
    let mut best = vec![-1.0f64; agents.len()];
    for rb in refs_banks(agents, kind).iter() {
        if hh < rb.h || ww < rb.w {
            continue;
        }
        let mut origins = vec![];
        for y in 0..=(hh - rb.h) {
            for x in 0..=(ww - rb.w) {
                origins.push((y as i64, x as i64));
            }
        }
        let win = scc_vision::windows_from_image(&c[..], hh, ww, 3, &origins, rb.h, rb.w).expect("windows");
        let (score, _) = scc_vision::ncc_many(&rb.bank.as_bank(), &win.as_windows()).expect("ncc");
        let o = origins.len();
        for (t, &owner) in rb.owner.iter().enumerate() {
            let m = score[t * o..(t + 1) * o].iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            if m > best[owner] {
                best[owner] = m;
            }
        }
    }
    let mut offsets = vec![];
    for dy in -slack..=slack {
        for dx in -slack..=slack {
            offsets.push((dy, dx));
        }
    }
    for &s in sizes {
        let span: Vec<i64> = (-slack..=slack).map(|d| (hh as i64).min(d + s as i64) - d.max(0)).collect();
        let spanx: Vec<i64> = (-slack..=slack).map(|d| (ww as i64).min(d + s as i64) - d.max(0)).collect();
        let mut wide = vec![];
        for sy in &span {
            for sx in &spanx {
                wide.push(*sy >= 10 && *sx >= 10);
            }
        }
        let win = scc_vision::windows_from_image(&c[..], hh, ww, 3, &offsets, s, s).expect("windows");
        let bank = icon_bank(agents, s);
        let (score, count) = scc_vision::ncc_many(&bank.as_bank(), &win.as_windows()).expect("ncc");
        let o = offsets.len();
        for (a, b) in best.iter_mut().enumerate() {
            let mut m = f64::NEG_INFINITY;
            for j in 0..o {
                let v = if wide[j] && count[a * o + j] >= 120.0 { score[a * o + j] } else { f64::NEG_INFINITY };
                if v > m {
                    m = v;
                }
            }
            if m > *b {
                *b = m;
            }
        }
    }
    let mut out: Vec<(f64, String)> = best.iter().zip(agents).map(|(&b, a)| (round_nd(b, 3), a.clone())).collect();
    out.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| y.1.cmp(&x.1)));
    out
}

/// `clear_match(best)`: a good match, or a fair one well ahead of the next agent.
pub fn clear_match(best: &[(f64, String)]) -> bool {
    let top = best[0].0;
    let second = if best.len() > 1 { best[1].0 } else { -1.0 };
    (top >= 0.6 && top - second >= 0.05) || (top >= 0.5 && top - second >= 0.15)
}

/// A silhouette: (w x h float32 coverage, aspect of the ink's box).
#[derive(Clone)]
pub struct Silhouette {
    pub shape: Vec<f32>,
    pub ratio: f64,
}

/// `_silhouette(mask, size)`: the ink cropped to its box, scaled to fit
/// size (bilinear) and centred; None for under 20 pixels of ink.
pub fn silhouette(mask: &[bool], mw: usize, mh: usize, size: (usize, usize)) -> Option<Silhouette> {
    let count = mask.iter().filter(|&&m| m).count();
    if count < 20 {
        return None;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for y in 0..mh {
        for x in 0..mw {
            if mask[y * mw + x] {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
    let mut data = Vec::with_capacity(w * h);
    for y in y0..=y1 {
        for x in x0..=x1 {
            data.push(if mask[y * mw + x] { 255 } else { 0 });
        }
    }
    let img = Image::from_raw(Mode::L, w, h, data);
    let k = (size.0 as f64 / w as f64).min(size.1 as f64 / h as f64);
    let nw = ((w as f64 * k).round_ties_even() as usize).max(1);
    let nh = ((h as f64 * k).round_ties_even() as usize).max(1);
    let img = img.resize(nw, nh, Filter::Bilinear);
    let mut out = Image::new(Mode::L, size.0, size.1, 0);
    out.paste(&img, (size.0 as i64 - img.width as i64).div_euclid(2), (size.1 as i64 - img.height as i64).div_euclid(2));
    Some(Silhouette { shape: out.data.iter().map(|&v| v as f32 / 255.0).collect(), ratio: w as f64 / h as f64 })
}

/// The overlap score of two silhouettes: float32 sums as numpy adds them.
fn sil_score(a: &Silhouette, t: &Silhouette) -> f64 {
    let mins: Vec<f32> = a.shape.iter().zip(&t.shape).map(|(x, y)| x.min(*y)).collect();
    let maxs: Vec<f32> = a.shape.iter().zip(&t.shape).map(|(x, y)| x.max(*y)).collect();
    let r = sum_f32(&mins) / sum_f32(&maxs);
    r as f64 - 0.15 * (a.ratio / t.ratio).ln().abs()
}

fn weapons() -> &'static Vec<(&'static str, Option<Silhouette>)> {
    static W: OnceLock<Vec<(&'static str, Option<Silhouette>)>> = OnceLock::new();
    W.get_or_init(|| {
        let folder = web_dir().join("hud").join("Resources").join("Armas");
        crate::game::WEAPONS
            .iter()
            .map(|(name, _)| {
                let sil = open(&folder.join(format!("{name}.png"))).and_then(|img| {
                    let a = img.convert(Mode::RGBA);
                    let mask: Vec<bool> = a.data.chunks_exact(4).map(|p| p[3] > 100).collect();
                    silhouette(&mask, a.width, a.height, (72, 24))
                });
                (*name, sil)
            })
            .collect()
    })
}

/// `identify_weapon(crop)`: (weapon, score) from the white weapon icon in a
/// scoreboard cell; (None, 0.0) when there's no icon.
pub fn identify_weapon(crop: &Image) -> (Option<String>, f64) {
    let g = crop.l_pixels();
    let mask: Vec<bool> = g.iter().map(|&v| v > 170).collect();
    let Some(seen) = silhouette(&mask, crop.width, crop.height, (72, 24)) else {
        return (None, 0.0);
    };
    let mut best: (Option<String>, f64) = (None, -1.0);
    for (name, t) in weapons() {
        // (a weapon whose picture is missing: Python would have failed here)
        let Some(t) = t else { continue };
        let score = sil_score(&seen, t);
        if score > best.1 {
            best = (Some(name.to_string()), round_nd(score, 3));
        }
    }
    best
}

pub const WIN_TYPES: [&str; 4] = ["Elimination", "Deactivation", "Detonation", "Time"];

fn win_templates() -> &'static Vec<(&'static str, Silhouette)> {
    static W: OnceLock<Vec<(&'static str, Silhouette)>> = OnceLock::new();
    W.get_or_init(|| {
        let mut out = vec![];
        for kind in WIN_TYPES {
            for path in [
                refs_dir().join(format!("round-{kind}.png")),
                web_dir().join("scoreboard").join("Resources").join("Logos").join(format!("{kind}.png")),
            ] {
                if let Some(img) = open(&path) {
                    let rgba = img.convert(Mode::RGBA);
                    let min_alpha = rgba.data.chunks_exact(4).map(|p| p[3]).min().unwrap_or(255);
                    let mask: Vec<bool> = if min_alpha < 200 {
                        rgba.data.chunks_exact(4).map(|p| p[3] > 100).collect()
                    } else {
                        img.convert(Mode::L).data.iter().map(|&v| v > 127).collect()
                    };
                    if let Some(sil) = silhouette(&mask, img.width, img.height, (20, 20)) {
                        out.push((kind, sil));
                    }
                }
            }
        }
        out
    })
}

/// `win_type(mask)`: the round win type by the icon's silhouette.
pub fn win_type(mask: &[bool], w: usize, h: usize) -> &'static str {
    let Some(seen) = silhouette(mask, w, h, (20, 20)) else { return "Elimination" };
    let mut best = ("Elimination", -1.0);
    for (kind, t) in win_templates() {
        let score = sil_score(&seen, t);
        if score > best.1 {
            best = (kind, score);
        }
    }
    best.0
}

/// A bool picture (h rows of w).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mask {
    pub w: usize,
    pub h: usize,
    pub px: Vec<bool>,
}

impl Mask {
    pub fn at(&self, x: usize, y: usize) -> bool {
        self.px[y * self.w + x]
    }
}

/// `_timeout_templates()`: {"starting"/"active": shape} (web/reader_refs/timeout-*.png).
pub fn timeout_templates() -> &'static Vec<(&'static str, Mask)> {
    static T: OnceLock<Vec<(&'static str, Mask)>> = OnceLock::new();
    T.get_or_init(|| {
        let mut out = vec![];
        for state in ["starting", "active"] {
            if let Some(img) = open(&refs_dir().join(format!("timeout-{state}.png"))) {
                let g = img.convert(Mode::L);
                out.push((state, Mask { w: g.width, h: g.height, px: g.data.iter().map(|&v| v > 127).collect() }));
            }
        }
        out
    })
}

pub const SHIELD_KINDS: [(&str, (i64, bool)); 3] = [("light", (25, false)), ("heavy", (50, false)), ("regen", (25, true))];

/// The shield icons' white shapes (web/reader_refs/shield-*.png), None if one is missing.
pub fn shield_refs() -> Option<&'static Vec<(&'static str, Mask)>> {
    static S: OnceLock<Option<Vec<(&'static str, Mask)>>> = OnceLock::new();
    S.get_or_init(|| {
        let mut out = vec![];
        for (k, _) in SHIELD_KINDS {
            let img = open(&refs_dir().join(format!("shield-{k}.png")))?;
            let g = img.convert(Mode::L);
            out.push((k, Mask { w: g.width, h: g.height, px: g.data.iter().map(|&v| v as f32 > 170.0).collect() }));
        }
        Some(out)
    })
    .as_ref()
}

/// The READY word (web/reader_refs/ult-ready.png, > 150).
pub fn ult_ready_ref() -> Option<&'static Mask> {
    static R: OnceLock<Option<Mask>> = OnceLock::new();
    R.get_or_init(|| {
        let g = open(&refs_dir().join("ult-ready.png"))?.convert(Mode::L);
        Some(Mask { w: g.width, h: g.height, px: g.data.iter().map(|&v| v > 150).collect() })
    })
    .as_ref()
}

/// The observer card's agent busts at 80x80: (names, templates()).
pub fn bust_bank() -> &'static (Vec<String>, Option<Prepared>) {
    static B: OnceLock<(Vec<String>, Option<Prepared>)> = OnceLock::new();
    B.get_or_init(|| {
        let folder = web_dir().join("reader_refs").join("select").join("agents");
        let mut names: Vec<String> = std::fs::read_dir(&folder)
            .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        names.sort();
        let mut out_names = vec![];
        let (mut rgb, mut mask) = (vec![], vec![]);
        for name in names {
            if !name.ends_with(".png") {
                continue;
            }
            let Some(img) = open(&folder.join(&name)) else { continue };
            let t = img.convert(Mode::RGBA).resize(80, 80, Filter::Bilinear);
            for p in t.data.chunks_exact(4) {
                rgb.extend([p[0] as f64, p[1] as f64, p[2] as f64]);
                mask.push(if p[3] > 230 { 1.0 } else { 0.0 });
            }
            out_names.push(name[..name.len() - 4].to_string());
        }
        let bank = if out_names.is_empty() { None } else { Some(templates_of(&rgb, &mask, out_names.len(), 6400)) };
        (out_names, bank)
    })
}

fn clear_caches() {
    icons().lock().clear();
    refs_cache().lock().clear();
    icon_banks().lock().clear();
    ref_banks_cache().lock().clear();
    identified().lock().clear();
}
