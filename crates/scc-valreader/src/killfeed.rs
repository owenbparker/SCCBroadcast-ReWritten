//! Port of apps/valhud/valhud/killfeed.py: the kill feed off the spectator
//! screen (top right), and `LiveKda`, each player's K/D/A through the round.
//!
//! Each kill is a bar: the killer's agent icon and name on their team's
//! colour (teal defenders, red attackers), the gun (white), then the
//! victim's name and agent icon on their team's colour.

use crate::pil::Image;
use crate::reader::{Frame, Seat, Side};
use crate::refs::{agent_icon, identify_weapon};
use parking_lot::Mutex;
use scc_vision::Prepared;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock};

pub const AREA: (i64, i64, i64, i64) = (1100, 80, 1920, 560);
pub const BAND_H: (usize, usize) = (22, 48);
pub const MIN_COLOURED: usize = 110;

/// A bar on screen: (x0, y0, x1, y1) in 1080p, killer colour, victim colour.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Bar {
    pub x0: i64,
    pub y0: i64,
    pub x1: i64,
    pub y1: i64,
    pub killer: &'static str,
    pub victim: &'static str,
}

fn colours(p: &[u8]) -> (bool, bool) {
    let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
    (g > r + 45 && b > r + 30 && g > 120, r > g + 70 && r > b + 60 && r > 150)
}

/// `find_bars(frame)`: each kill bar on screen, top first.
pub fn find_bars(frame: &Frame) -> Vec<Bar> {
    let (x0, y0, x1, y1) = AREA;
    let img = frame.crop(x0, y0, x1, y1);
    let a = img.rgb_pixels();
    let (w, h) = (img.width, img.height);
    let mut teal = vec![false; w * h];
    let mut red = vec![false; w * h];
    for i in 0..w * h {
        let (t, r) = colours(&a[i * 3..i * 3 + 3]);
        teal[i] = t;
        red[i] = r;
    }
    let rows: Vec<bool> = (0..h).map(|y| (0..w).filter(|&x| teal[y * w + x] || red[y * w + x]).count() >= MIN_COLOURED).collect();
    let mut bars = vec![];
    let mut y = 0;
    while y < h {
        if !rows[y] {
            y += 1;
            continue;
        }
        let start = y;
        while y < h && rows[y] {
            y += 1;
        }
        let bh = y - start;
        if !(BAND_H.0..=BAND_H.1).contains(&bh) {
            continue;
        }
        let (m0, m1) = (start + bh / 4, y - bh / 4);
        let n = (m1 - m0) as f64;
        let t: Vec<f64> = (0..w).map(|x| (m0..m1).filter(|&yy| teal[yy * w + x]).count() as f64 / n).collect();
        let r: Vec<f64> = (0..w).map(|x| (m0..m1).filter(|&yy| red[yy * w + x]).count() as f64 / n).collect();
        let cols: Vec<usize> = (0..w).filter(|&x| t[x] + r[x] >= 0.3).collect();
        if cols.len() < 120 {
            continue;
        }
        let (left, right) = (cols[0], cols[cols.len() - 1]);
        let span = 8.max((right - left) / 8);
        let sum = |v: &[f64], a: usize, b: usize| crate::np::sum_f64(&v[a.min(w)..b.min(w)]);
        let ls = right.saturating_sub(span);
        let killer = if sum(&t, left, left + span) >= sum(&r, left, left + span) { "teal" } else { "red" };
        let victim = if sum(&t, ls, right + 1) >= sum(&r, ls, right + 1) { "teal" } else { "red" };
        bars.push(Bar { x0: x0 + left as i64, y0: y0 + start as i64, x1: x0 + right as i64 + 1, y1: y0 + y as i64, killer, victim });
    }
    bars
}

pub const ICON_K: [f64; 3] = [2.0, 2.1, 2.2];
pub const ICON_ROWS: (f64, f64) = (0.45, 0.85);

type StripKey = (Vec<String>, usize, usize, usize, bool);

fn strips() -> &'static Mutex<HashMap<StripKey, Arc<(Prepared, Vec<bool>)>>> {
    static C: OnceLock<Mutex<HashMap<StripKey, Arc<(Prepared, Vec<bool>)>>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// `_strip_bank(agents, s, oy, h, mirrored)`: rows oy..oy+h of these agents'
/// icons at size s, and which have enough pixels.
fn strip_bank(agents: &[String], s: usize, oy: usize, h: usize, mirrored: bool) -> Arc<(Prepared, Vec<bool>)> {
    let key = (agents.to_vec(), s, oy, h, mirrored);
    if let Some(b) = strips().lock().get(&key) {
        return b.clone();
    }
    let mut rgb = vec![];
    let mut mask = vec![];
    let mut enough = vec![];
    for a in agents {
        let icon = agent_icon(a, s);
        let mut count = 0;
        for y in oy..(oy + h).min(s) {
            for x in 0..s {
                let sx = if mirrored { s - 1 - x } else { x };
                let i = y * s + sx;
                rgb.extend_from_slice(&icon.rgb[i * 3..i * 3 + 3]);
                let m = icon.mask[i];
                mask.push(if m { 1.0 } else { 0.0 });
                count += m as usize;
            }
        }
        enough.push(count >= 150);
    }
    let n = (oy + h).min(s).saturating_sub(oy) * s;
    let bank = scc_vision::templates(&rgb, &mask, agents.len(), n).expect("strip bank");
    let got = Arc::new((bank, enough));
    let mut c = strips().lock();
    if c.len() > 512 {
        c.clear();
    }
    c.insert(key, got.clone());
    got
}

/// `_icon_agent(frame, x, y0, y1, agents, mirrored, reach)`.
#[allow(clippy::too_many_arguments)]
fn icon_agent(frame: &Frame, x: i64, y0: i64, y1: i64, agents: &[String], mirrored: bool, reach: i64) -> Option<String> {
    if agents.is_empty() {
        return None;
    }
    let h = (y1 - y0) as usize;
    let big = ICON_K.iter().map(|k| crate::np::round_i(h as f64 * k)).max().unwrap();
    let area = frame.crop(x - reach, y0, x + reach + big, y1);
    let px = area.rgb_pixels();
    let (aw, ah) = (area.width, area.height);
    let mut best = vec![-1.0f64; agents.len()];
    for k in ICON_K {
        let s = crate::np::round_i(h as f64 * k) as usize;
        let starts: Vec<usize> = (0..=(2 * reach) as usize).step_by(2).filter(|&dx| aw.saturating_sub(dx).min(s) == s).collect();
        if starts.is_empty() {
            continue;
        }
        let origins: Vec<(i64, i64)> = starts.iter().map(|&dx| (0, dx as i64)).collect();
        let prepared = scc_vision::windows_from_image(&px[..], ah, aw, 3, &origins, ah, s).expect("windows");
        let lo = crate::np::round_i(h as f64 * ICON_ROWS.0);
        let hi = (s as i64 - h as i64).min(crate::np::round_i(h as f64 * ICON_ROWS.1));
        let mut oy = lo;
        while oy <= hi {
            let got = strip_bank(agents, s, oy as usize, h, mirrored);
            let (bank, enough) = (&got.0, &got.1);
            if enough.iter().any(|&e| e) {
                let (score, _) = scc_vision::ncc_many(&bank.as_bank(), &prepared.as_windows()).expect("ncc");
                let o = origins.len();
                for (i, b) in best.iter_mut().enumerate() {
                    let v = if enough[i] { score[i * o..(i + 1) * o].iter().cloned().fold(f64::NEG_INFINITY, f64::max) } else { -1.0 };
                    if v > *b {
                        *b = v;
                    }
                }
            }
            oy += 2;
        }
    }
    // (a dict by agent, then sorted (score, agent) best first)
    let mut scores: Vec<(String, f64)> = vec![];
    for (a, v) in agents.iter().zip(&best) {
        match scores.iter_mut().find(|(k, _)| k == a) {
            Some(e) => e.1 = *v,
            None => scores.push((a.clone(), *v)),
        }
    }
    let mut ranked: Vec<(f64, String)> = scores.into_iter().map(|(a, v)| (v, a)).collect();
    ranked.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| y.1.cmp(&x.1)));
    let top = ranked[0].0;
    let second = if ranked.len() > 1 { ranked[1].0 } else { -1.0 };
    if top >= 0.6 && top - second >= 0.1 {
        Some(ranked[0].1.clone())
    } else {
        None
    }
}

/// `_gun(frame, x0, y0, x1, y1)`: (weapon, score) from the white gun on the killer's part of a bar.
fn gun(frame: &Frame, x0: i64, y0: i64, x1: i64, y1: i64) -> (Option<String>, f64) {
    let strip = frame.crop(x0, y0 + 2, x1, y1 - 2);
    let g = strip.l_pixels();
    let (w, h) = (strip.width, strip.height);
    let cols: Vec<bool> = (0..w).map(|x| (0..h).any(|y| g[y * w + x] > 190)).collect();
    let mut runs = vec![];
    let (mut start, mut last): (Option<usize>, usize) = (None, 0);
    for (x, &lit) in cols.iter().enumerate() {
        if lit {
            match start {
                None => start = Some(x),
                Some(s) if x - last > 3 => {
                    runs.push((s, last));
                    start = Some(x);
                }
                _ => {}
            }
            last = x;
        }
    }
    if let Some(s) = start {
        runs.push((s, last));
    }
    let mut best: (Option<String>, f64) = (None, 0.0);
    for (a0, a1) in runs {
        if a1 - a0 + 1 < 26 {
            continue;
        }
        let piece = strip.crop(a0 as i64, 0, a1 as i64 + 1, h as i64).flip_lr();
        let (weapon, score) = identify_weapon(&piece);
        if weapon.is_some() && score > best.1 {
            best = (weapon, score);
        }
    }
    best
}

/// A kill bar read (`read_bar`'s dict).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kill {
    pub killer: Option<Seat>,
    pub victim: Option<Seat>,
    pub weapon: Option<String>,
    pub team_kill: bool,
}

/// `read(frame, seats, attackers)`: the bars on screen, top (newest) first.
pub fn read(frame: &Frame, seats: &BTreeMap<Seat, String>, attackers: Side) -> Vec<Kill> {
    find_bars(frame).iter().map(|b| read_bar(frame, b, seats, attackers)).collect()
}

/// `read_bar(frame, bar, seats, attackers)`.
pub fn read_bar(frame: &Frame, bar: &Bar, seats: &BTreeMap<Seat, String>, attackers: Side) -> Kill {
    let h = bar.y1 - bar.y0;
    let team_of = |c: &str| if c == "red" { attackers } else { attackers.other() };
    let mut entry = Kill { killer: None, victim: None, weapon: None, team_kill: bar.killer == bar.victim };
    for (role, colour, x, mirrored) in [(0, bar.killer, bar.x0 + 4, false), (1, bar.victim, bar.x1 - 10, true)] {
        let team = team_of(colour);
        let mut team_agents: Vec<String> = seats.iter().filter(|((t, _), a)| *t == team && !a.is_empty()).map(|(_, a)| a.clone()).collect();
        team_agents.sort();
        team_agents.dedup();
        if let Some(agent) = icon_agent(frame, x, bar.y0, bar.y1, &team_agents, mirrored, 10) {
            let slots: Vec<i64> = seats.iter().filter(|((t, _), a)| *t == team && **a == agent).map(|((_, s), _)| *s).collect();
            if slots.len() == 1 {
                let seat = Some((team, slots[0]));
                if role == 0 {
                    entry.killer = seat;
                } else {
                    entry.victim = seat;
                }
            }
        }
    }
    let (weapon, score) = gun(frame, bar.x0 + 2 * h, bar.y0, bar.x1 - h / 2, bar.y1);
    if let Some(w) = weapon {
        if score >= 0.55 {
            entry.weapon = Some(crate::game::weapon_name(&w));
        }
    }
    entry
}

/// `LiveKda`: each player's K/D/A through the round. The Tab scoreboard's
/// numbers are the base; on top go the deaths seen on the top bar and the
/// kills read off the kill feed, each death once (see the Python docs).
#[derive(Default)]
pub struct LiveKda {
    inner: Mutex<KdaInner>,
}

#[derive(Default, Clone)]
struct KdaInner {
    base: HashMap<Seat, [i64; 3]>,
    extra: HashMap<Seat, [i64; 3]>,
    events: HashMap<Seat, Vec<(f64, usize)>>,
    life: HashMap<Seat, i64>,
    dead: HashMap<Seat, bool>,
    died: HashMap<Seat, i64>,
    killed: HashMap<Seat, i64>,
    odd: HashMap<Seat, [i64; 3]>,
    floor: HashMap<Seat, [i64; 3]>,
    lower: HashMap<Seat, [i64; 3]>,
    rejected: u64,
    last_rejected: Option<(Seat, [i64; 3], String)>,
}

impl LiveKda {
    pub const NEAR: f64 = 1.0;

    pub fn new() -> LiveKda {
        LiveKda::default()
    }

    /// Has a board been read (Python's `if self.kda.base`)?
    pub fn has_base(&self) -> bool {
        !self.inner.lock().base.is_empty()
    }

    pub fn rejected(&self) -> u64 {
        self.inner.lock().rejected
    }

    /// (seat, reading, why) of the last board turned away.
    pub fn last_rejected(&self) -> Option<(Seat, [i64; 3], String)> {
        self.inner.lock().last_rejected.clone()
    }

    /// The Tab scoreboard's K/D/A for a seat. Returns false if the rules turned it away.
    pub fn board(&self, seat: Seat, kills: i64, deaths: i64, assists: i64, at: Option<f64>, rounds: Option<i64>) -> bool {
        let at = at.unwrap_or_else(scc_core::util::now);
        let reading = [kills, deaths, assists];
        let mut s = self.inner.lock();
        if let Some(why) = odd_board(&s, seat, reading, rounds) {
            if s.odd.get(&seat) != Some(&reading) {
                s.odd.insert(seat, reading);
                s.rejected += 1;
                s.last_rejected = Some((seat, reading, why));
                return false;
            }
        }
        s.odd.remove(&seat);
        let events = s.events.get(&seat).cloned().unwrap_or_default();
        let before: Vec<(f64, usize)> = events.iter().copied().filter(|e| e.0 <= at).collect();
        let after: Vec<(f64, usize)> = events.iter().copied().filter(|e| e.0 > at).collect();
        let prev = s.base.get(&seat).copied();
        let mut keep = vec![];
        for i in 0..2 {
            let mut mine: Vec<(f64, usize)> = after.iter().copied().filter(|e| e.1 == i).collect();
            if let Some(prev) = prev {
                let surplus = reading[i] - (prev[i] + before.iter().filter(|e| e.1 == i).count() as i64);
                let near = mine.iter().filter(|e| e.0 - at <= Self::NEAR).count() as i64;
                let drop = surplus.max(0).min(near) as usize;
                mine.drain(..drop);
            }
            keep.extend(mine);
        }
        s.base.insert(seat, reading);
        keep.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let extra = [keep.iter().filter(|e| e.1 == 0).count() as i64, keep.iter().filter(|e| e.1 == 1).count() as i64, 0];
        s.events.insert(seat, keep.clone());
        s.extra.insert(seat, extra);
        let total = [reading[0] + extra[0], reading[1] + extra[1], reading[2] + extra[2]];
        let floor = s.floor.get(&seat).copied();
        if floor.map(|f| (0..3).any(|i| total[i] < f[i])).unwrap_or(false) {
            if s.lower.get(&seat) == Some(&reading) {
                s.floor.insert(seat, total);
                s.lower.remove(&seat);
            } else {
                s.lower.insert(seat, reading);
            }
        } else {
            s.lower.remove(&seat);
        }
        if s.dead.get(&seat).copied().unwrap_or(false) && !keep.iter().any(|e| e.1 == 1) {
            let life = s.life.get(&seat).copied().unwrap_or(0);
            s.died.insert(seat, life);
            s.killed.insert(seat, life);
        }
        true
    }

    /// The top bar's say on a seat. Returns true when a new death was counted.
    pub fn alive(&self, seat: Seat, alive: bool, at: Option<f64>) -> bool {
        let mut s = self.inner.lock();
        let was_dead = s.dead.get(&seat).copied();
        s.dead.insert(seat, !alive);
        if alive {
            if was_dead == Some(true) {
                *s.life.entry(seat).or_insert(0) += 1;
            }
            return false;
        }
        if was_dead.is_none() {
            return false;
        }
        death(&mut s, seat, at)
    }

    /// A kill bar. Counts once per death, and only while the victim is dead.
    pub fn kill(&self, killer: Option<Seat>, victim: Seat, at: Option<f64>) -> bool {
        let mut s = self.inner.lock();
        if !s.dead.get(&victim).copied().unwrap_or(false) {
            return false;
        }
        let life = s.life.get(&victim).copied().unwrap_or(0);
        if s.killed.get(&victim) == Some(&life) {
            return false;
        }
        s.killed.insert(victim, life);
        death(&mut s, victim, at);
        if let Some(k) = killer {
            if k.0 != victim.0 {
                add(&mut s, k, 0, at);
            }
        }
        true
    }

    /// (kills, deaths, assists), or None before the scoreboard's been read.
    pub fn values(&self, seat: Seat) -> Option<(i64, i64, i64)> {
        let mut s = self.inner.lock();
        let base = *s.base.get(&seat)?;
        let extra = s.extra.get(&seat).copied().unwrap_or([0; 3]);
        let mut now = [base[0] + extra[0], base[1] + extra[1], base[2] + extra[2]];
        if let Some(f) = s.floor.get(&seat) {
            for i in 0..3 {
                now[i] = now[i].max(f[i]);
            }
        }
        s.floor.insert(seat, now);
        Some((now[0], now[1], now[2]))
    }
}

fn odd_board(s: &KdaInner, seat: Seat, reading: [i64; 3], rounds: Option<i64>) -> Option<String> {
    if let Some(r) = rounds {
        if reading[1] > r {
            return Some(format!("{} deaths in {r} rounds", reading[1]));
        }
        if reading[0] > 5 * r {
            return Some(format!("{} kills in {r} rounds", reading[0]));
        }
    }
    if let Some(prev) = s.base.get(&seat) {
        for (i, what) in ["kills", "deaths", "assists"].iter().enumerate() {
            if reading[i] < prev[i] {
                return Some(format!("{what} down from {} to {}", prev[i], reading[i]));
            }
        }
    }
    None
}

fn add(s: &mut KdaInner, seat: Seat, i: usize, at: Option<f64>) {
    s.extra.entry(seat).or_insert([0; 3])[i] += 1;
    s.events.entry(seat).or_default().push((at.unwrap_or_else(scc_core::util::now), i));
}

fn death(s: &mut KdaInner, seat: Seat, at: Option<f64>) -> bool {
    let life = s.life.get(&seat).copied().unwrap_or(0);
    if s.died.get(&seat) == Some(&life) {
        return false;
    }
    s.died.insert(seat, life);
    add(s, seat, 1, at);
    true
}

/// A bar's signature for the reader's cache (`_kill_bars`): the bar, its
/// grey picture shrunk to 24x4 in eighths.
pub fn bar_signature(frame: &Frame, bar: &Bar) -> Vec<u8> {
    let crop = frame.crop(bar.x0, bar.y0, bar.x1, bar.y1);
    let small: Image = crop.convert(crate::pil::Mode::L).resize(24, 4, crate::pil::Filter::Bicubic);
    small.data.iter().map(|v| v / 32).collect()
}
