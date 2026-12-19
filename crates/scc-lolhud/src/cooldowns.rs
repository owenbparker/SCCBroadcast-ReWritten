//! Port of apps/lolhud/lolhud/cooldowns.py: summoner spell and ultimate
//! cooldowns, and Mega Gnar, off the spectator side bars.
//!
//! Riot's live game data has no cooldowns (and nothing about Gnar's form),
//! so they come off the screen like health and mana (sidebar.rs reads the
//! raw pictures). On cooldown the game darkens a spell's picture and
//! uncovers it again clockwise from 12 o'clock as the cooldown runs out, so:
//!
//! - each picture is cut into SECTORS slices round its middle;
//! - the brightest each slice has been while that spell was up is kept as
//!   its "ready" look (a new spell starts again);
//! - a slice much darker than its ready look is still covered; how far round
//!   the covered slices start is how much of the cooldown is left.
//!
//! A picture already dark the first time it's seen is caught by comparing it
//! with the spell's own picture from Data Dragon. Seconds left are worked
//! out from how fast the cover shrinks. Gnar's portrait is compared with his
//! small form's, taken in the first minute and a half (or with the default
//! Gnar / Mega Gnar pictures when the HUD started later).

use crate::pil::{Filter, Img};
use crate::py::{fnum, round0, round_n};
use crate::sidebar::{face, sectors, SECTORS};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// A slice below this share of its ready brightness is covered.
pub const DIM: f64 = 0.6;
/// A whole picture below this share of Data Dragon's is down.
pub const REF_DIM: f64 = 0.6;
pub const GNAR_MINI: &str = "https://ddragon.leagueoflegends.com/cdn/{v}/img/champion/Gnar.png";
pub const GNAR_MEGA: &str = "https://raw.communitydragon.org/latest/game/assets/characters/gnarbig/hud/gnarbig_square.png";

#[derive(Default)]
struct RefsInner {
    images: HashMap<String, Option<Arc<Img>>>,
    asked: HashSet<String>,
    means: HashMap<(String, bool), f64>,
    grids: HashMap<String, Vec<i64>>,
}

/// `Refs`: pictures from the web, fetched once in the background.
#[derive(Clone, Default)]
pub struct Refs {
    inner: Arc<Mutex<RefsInner>>,
    /// Never fetch (the tests' `refs.get = lambda url: None`).
    pub offline: bool,
}

impl Refs {
    pub fn get(&self, url: &str) -> Option<Arc<Img>> {
        if url.is_empty() || self.offline {
            return None;
        }
        let mut st = self.inner.lock();
        if let Some(i) = st.images.get(url) {
            return i.clone();
        }
        if st.asked.insert(url.to_string()) {
            let me = self.inner.clone();
            let u = url.to_string();
            let _ = std::thread::Builder::new().name("lol-ref".into()).spawn(move || {
                let img = crate::net::get(crate::net::web_agent(), &u, &[], 10.0)
                    .ok()
                    .and_then(|b| Img::open_rgb(&b).ok())
                    .map(Arc::new);
                me.lock().images.insert(u, img);
            });
        }
        None
    }

    /// Puts a picture in (tests).
    pub fn put(&self, url: &str, img: Img) {
        self.inner.lock().images.insert(url.to_string(), Some(Arc::new(img)));
    }

    /// Mean brightness of the middle of a picture (as sidebar.sectors sees it).
    pub fn mean(&self, url: &str, round_: bool) -> Option<f64> {
        let img = self.get(url)?;
        let key = (url.to_string(), round_);
        if let Some(m) = self.inner.lock().means.get(&key) {
            return Some(*m);
        }
        let small = img.resize(40, 40, Filter::Bicubic);
        let vals = sectors(&small, 20.0, 20.0, 20.0 * 0.85, SECTORS, round_).ok()?;
        let m = vals.iter().sum::<f64>() / vals.len() as f64;
        self.inner.lock().means.insert(key, m);
        Some(m)
    }

    /// The picture's colours on sidebar.face's grid (upper part of a portrait).
    pub fn grid(&self, url: &str) -> Option<Vec<i64>> {
        let img = self.get(url)?;
        if let Some(g) = self.inner.lock().grids.get(url) {
            return Some(g.clone());
        }
        let (w, h) = (img.w as f64, img.h as f64);
        let crop = img.crop(round0(w * 3.0 / 39.0), round0(h * 3.0 / 39.0), round0(w * 37.0 / 39.0), round0(h * 24.0 / 39.0));
        let crop = crop.resize(34, 21, Filter::Bicubic);
        let g = face(&crop, (0.0, 0.0, 34.0, 21.0), "blue", 34.0, 1.0).ok()?;
        self.inner.lock().grids.insert(url.to_string(), g.clone());
        Some(g)
    }
}

/// `_boundary(dim)`: where the covered slices start (0..n).
pub fn boundary(dim: &[bool]) -> usize {
    let n = dim.len();
    let (mut best, mut best_cost) = (n, None::<usize>);
    for f in 0..=n {
        let cost = dim[..f].iter().filter(|d| **d).count() + dim[f..].iter().filter(|d| !**d).count();
        if best_cost.map(|b| cost < b).unwrap_or(true) {
            best = f;
            best_cost = Some(cost);
        }
    }
    best
}

/// A player: (screen team "blue" / "red", seat 0-4).
pub type Who = (String, usize);

#[derive(Default)]
pub struct CooldownTracker {
    pub refs: Refs,
    ready: HashMap<(Who, usize, String), Vec<f64>>,
    history: HashMap<(Who, usize), Vec<(f64, f64)>>,
    faces: HashMap<Who, HashMap<&'static str, Vec<i64>>>,
    forms: HashMap<Who, (Option<String>, u32)>,
    last: HashMap<(Who, usize), ((f64, String), Value)>,
}

fn dist(a: &[i64], b: &[i64]) -> f64 {
    let s: i64 = a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum();
    s as f64 / a.len().max(1) as f64
}

impl CooldownTracker {
    pub fn new() -> CooldownTracker {
        CooldownTracker::default()
    }

    pub fn reset(&mut self) {
        self.ready.clear();
        self.history.clear();
        self.faces.clear();
        self.forms.clear();
        self.last.clear();
    }

    /// `cooldown(who, slot, url, slices, at, round_)`: {"left", "secs"}, or
    /// Null when it's up (or can't be told).
    pub fn cooldown(&mut self, who: &Who, slot: usize, url: &str, slices: Option<&Value>, at: Option<f64>, round_: bool) -> Value {
        let Some(sl) = slices.and_then(Value::as_array) else { return Value::Null };
        if sl.len() != SECTORS || url.is_empty() {
            return Value::Null;
        }
        let slices: Vec<f64> = sl.iter().map(|v| v.as_f64().unwrap_or(0.0)).collect();
        let at = at.unwrap_or_else(scc_core::util::now);
        let k = (who.clone(), slot);
        if let Some(((t, u), out)) = self.last.get(&k) {
            if *t == at && u == url {
                return out.clone();
            }
        }
        let out = self.cooldown_inner(who, slot, url, &slices, at, round_);
        self.last.insert(k, ((at, url.to_string()), out.clone()));
        out
    }

    fn cooldown_inner(&mut self, who: &Who, slot: usize, url: &str, slices: &[f64], at: f64, round_: bool) -> Value {
        let key = (who.clone(), slot, url.to_string());
        let mean = slices.iter().sum::<f64>() / slices.len() as f64;
        let rf = self.refs.mean(url, round_);
        let down = rf.map(|r| mean < REF_DIM * r).unwrap_or(false);
        let base = match self.ready.get(&key) {
            Some(b) => b.clone(),
            None => {
                if down {
                    return self.track(who, slot, 1.0, at);
                }
                slices.to_vec()
            }
        };
        let base: Vec<f64> = base.iter().zip(slices).map(|(b, v)| b.max(*v)).collect();
        self.ready.insert(key, base.clone());
        if down && (base.iter().sum::<f64>() / base.len() as f64) < REF_DIM * rf.unwrap_or(0.0) {
            return self.track(who, slot, 1.0, at);
        }
        let dim: Vec<bool> = base.iter().zip(slices).map(|(b, v)| *b > 12.0 && *v < DIM * b).collect();
        let left = (SECTORS - boundary(&dim)) as f64 / SECTORS as f64;
        if left < 1.5 / SECTORS as f64 {
            self.history.remove(&(who.clone(), slot));
            return Value::Null;
        }
        self.track(who, slot, left, at)
    }

    fn track(&mut self, who: &Who, slot: usize, left: f64, at: f64) -> Value {
        let h = self.history.entry((who.clone(), slot)).or_default();
        if let Some(last) = h.last() {
            if left > last.1 + 0.2 {
                h.clear();
            }
        }
        h.push((at, left));
        if h.len() > 40 {
            let cut = h.len() - 40;
            h.drain(..cut);
        }
        let mut secs = Value::Null;
        if let Some(first) = h.iter().find(|p| p.1 < 0.999) {
            if at - first.0 >= 2.0 && first.1 - left > 0.03 {
                let rate = (first.1 - left) / (at - first.0);
                secs = json!(round0(left / rate).clamp(1, 999));
            }
        }
        json!({"left": fnum(round_n(left, 3)), "secs": secs})
    }

    /// `form(who, champion, grid, game_time, dead, version)`: "mega" while Gnar is big.
    pub fn form(&mut self, who: &Who, champion: &str, grid: Option<&Value>, game_time: f64, dead: bool, version: &str) -> Option<String> {
        let grid: Option<Vec<i64>> = grid
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
            .map(|a| a.iter().map(|v| v.as_i64().unwrap_or_else(|| v.as_f64().unwrap_or(0.0) as i64)).collect());
        let Some(grid) = grid.filter(|_| champion == "Gnar" && !dead) else {
            return if champion == "Gnar" { self.forms.get(who).and_then(|f| f.0.clone()) } else { None };
        };
        let known = self.faces.entry(who.clone()).or_default();
        if game_time < 90.0 {
            known.insert("mini", grid.clone());
        }
        let has_mini = known.contains_key("mini");
        let mini = known.get("mini").cloned().filter(|g| !g.is_empty()).or_else(|| self.refs.grid(&GNAR_MINI.replace("{v}", version)));
        let mega = known.get("mega").cloned().filter(|g| !g.is_empty()).or_else(|| self.refs.grid(GNAR_MEGA));
        let mini = mini.filter(|m| !m.is_empty())?;
        let d_mini = dist(&grid, &mini);
        let big = match mega.filter(|m| !m.is_empty()) {
            Some(m) => dist(&grid, &m) < d_mini,
            None => d_mini > 45.0,
        };
        if big && has_mini && d_mini > 45.0 {
            self.faces.entry(who.clone()).or_default().insert("mega", grid);
        }
        let (mut form, mut votes) = self.forms.get(who).cloned().unwrap_or((None, 0));
        let now = if big { Some("mega".to_string()) } else { None };
        if now == form {
            votes = 0;
        } else {
            votes += 1;
            if votes >= 2 {
                form = now;
                votes = 0;
            }
        }
        self.forms.insert(who.clone(), (form.clone(), votes));
        form
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::{read_bars, ICONS, STEP};

    fn cover(img: &Img, cx: f64, cy: f64, r: f64, left: f64) -> Img {
        let mut out = img.clone();
        for y in (cy - r - 1.0) as i64..(cy + r + 2.0) as i64 {
            for x in (cx - r - 1.0) as i64..(cx + r + 2.0) as i64 {
                let a = (x as f64 + 0.5 - cx).atan2(-(y as f64 + 0.5 - cy)).to_degrees().rem_euclid(360.0);
                if a >= 360.0 * (1.0 - left) {
                    let i = (y as usize * out.w + x as usize) * 3;
                    for c in 0..3 {
                        out.px[i + c] = (out.px[i + c] as f64 * 0.3) as u8;
                    }
                }
            }
        }
        out
    }

    // (test_cooldowns.py Cooldowns.test_sweep)
    #[test]
    fn sweep() {
        let base = Img::open_rgb_file(&scc_core::paths::resource_root().join("apps/lolhud/tests/fixtures/spectator_sidebars.png")).unwrap();
        let read = |team: &str, i: usize, slot: usize, left: f64| -> Value {
            let ((cx, cy), r) = if slot < 2 { (ICONS.spells[slot], ICONS.spell_r + 1.0) } else { (ICONS.ult, ICONS.ult_r + 1.0) };
            let cy = cy + i as f64 * STEP;
            let x = if team == "blue" { cx } else { 1920.0 - cx };
            let img = if left > 0.0 { cover(&base, x, cy, r, left) } else { base.clone() };
            let icons = read_bars(&img, Some(1080.0), None).unwrap()[team][i]["icons"].clone();
            if slot < 2 {
                icons["spells"][slot].clone()
            } else {
                icons["ult"].clone()
            }
        };
        for (team, i, slot) in [("blue", 0, 0), ("blue", 1, 1), ("red", 4, 1), ("blue", 1, 2), ("red", 3, 2)] {
            let mut t = CooldownTracker::new();
            t.refs.offline = true;
            let who: Who = (team.into(), i);
            let got: Vec<Value> = [(0.0, 0.0), (1.0, 1.0), (3.0, 0.8), (7.0, 0.4), (11.0, 0.0)]
                .iter()
                .map(|(at, left)| t.cooldown(&who, slot, "icon", Some(&read(team, i, slot, *left)), Some(*at), slot == 2))
                .collect();
            assert!(got[0].is_null());
            assert_eq!(got[1]["left"], 1.0);
            assert!((got[2]["left"].as_f64().unwrap() - 0.8).abs() <= 0.06);
            assert!((got[3]["left"].as_f64().unwrap() - 0.4).abs() <= 0.06);
            assert!((got[3]["secs"].as_f64().unwrap() - 4.0).abs() <= 1.0);
            assert!(got[4].is_null());
        }
    }

    #[test]
    fn boundaries() {
        assert_eq!(boundary(&[false, false, true, true]), 2);
        assert_eq!(boundary(&[false; 4]), 4);
        assert_eq!(boundary(&[true; 4]), 0);
    }
}
