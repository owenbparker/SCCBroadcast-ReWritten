//! Port of apps/valhud/valhud/teamsides.py: which of the HUD's teams is
//! which in agent select and in the Riot Client's roster.
//!
//! Both only say DEFENDERS / ATTACKERS (Blue / Red): which HUD team that is
//! comes from "who attacks first" in the control panel. Set wrong, every
//! name and agent lands under the other team. So the players' names seen on
//! each team are kept by team name (an agent select whose names belong to
//! the other team says the sides are the other way round), the top bar says
//! which team attacks in rounds 1-12, and the Riot Client's roster is
//! checked against the agents on the top bar.

use crate::game::SIDES;
use scc_core::util::{get, s};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub fn flip(side: &str) -> Option<&'static str> {
    match side {
        "left" => Some("right"),
        "right" => Some("left"),
        _ => None,
    }
}

/// `norm(name)`.
pub fn norm(name: &str) -> String {
    crate::game::norm(name)
}

pub fn norm_v(v: &Value) -> String {
    crate::game::norm_v(v)
}

/// `_close(a, b)`: names that are the same player (text recognition cuts or
/// slips a letter; the Riot ID has no team tag).
pub fn close(a: &str, b: &str) -> bool {
    let (la, lb) = (a.chars().count(), b.chars().count());
    if la < 3 || lb < 3 {
        return a == b;
    }
    a == b || (la.min(lb) >= 4 && (a.contains(b) || b.contains(a))) || scc_valreader::difflib::ratio(a, b) >= 0.8
}

/// `_ign(name)`: a name to compare, the Riot ID's tag left off.
pub fn ign(name: &str) -> String {
    norm(name.split('#').next().unwrap_or(""))
}

pub fn ign_v(v: &Value) -> String {
    ign(&s(v))
}

/// Player names seen on each team, by team name.
#[derive(Default, Debug, Clone)]
pub struct Rosters {
    /// team name (normalised) -> player names (normalised)
    pub names: BTreeMap<String, BTreeSet<String>>,
}

impl Rosters {
    pub fn new() -> Rosters {
        Rosters::default()
    }

    pub fn learn(&mut self, state: &Value, cfg: &Value) {
        for p in get(state, "players").as_array().into_iter().flatten() {
            let team = team_name(cfg, get(p, "team"));
            if !team.is_empty() && norm_v(get(p, "name")).chars().count() >= 3 {
                self.names.entry(norm(&team)).or_default().insert(norm_v(get(p, "name")));
            }
        }
        for side in SIDES {
            let team = s(get(get(cfg, side), "name"));
            for typed in get(get(cfg, "player_names"), side).as_array().into_iter().flatten() {
                if !team.is_empty() && norm_v(typed).chars().count() >= 3 {
                    self.names.entry(norm(&team)).or_default().insert(norm_v(typed));
                }
            }
        }
    }

    fn hits(&self, names: &[String], team: &str) -> usize {
        let empty = BTreeSet::new();
        let known = self.names.get(&norm(team)).unwrap_or(&empty);
        names.iter().filter(|n| known.iter().any(|k| close(&norm(n), k))).count()
    }

    /// True when an agent select reading's names are the other team's
    /// players; False when they're this team's; None when it can't be told.
    pub fn flipped(&self, reading: &Value, cfg: &Value) -> Option<bool> {
        let by_side = |side: &str| -> Vec<String> {
            get(reading, "players")
                .as_array()
                .into_iter()
                .flatten()
                .filter(|p| get(p, "team") == side && norm_v(get(p, "name")).chars().count() >= 3)
                .map(|p| s(get(p, "name")))
                .collect()
        };
        let teams: Vec<String> = SIDES.iter().map(|sd| s(get(get(cfg, sd), "name"))).collect();
        if teams.iter().any(String::is_empty) || norm(&teams[0]) == norm(&teams[1]) {
            return None;
        }
        let (l, r) = (by_side("left"), by_side("right"));
        let same = self.hits(&l, &teams[0]) + self.hits(&r, &teams[1]);
        let other = self.hits(&l, &teams[1]) + self.hits(&r, &teams[0]);
        if other >= 2 && other >= same + 2 {
            return Some(true);
        }
        if same >= 2 && same >= other + 2 {
            return Some(false);
        }
        None
    }
}

/// `(cfg.get(team) or {}).get("name")` as text.
fn team_name(cfg: &Value, team: &Value) -> String {
    match team.as_str() {
        Some(t) => s(get(get(cfg, t), "name")),
        None => String::new(),
    }
}

/// `swap_reading(reading)`: an agent select reading with its teams the other way round.
pub fn swap_reading(reading: &Value) -> Value {
    let mut out = reading.clone();
    let players: Vec<Value> = get(reading, "players")
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            let mut q = p.clone();
            if let Some(f) = get(p, "team").as_str().and_then(flip) {
                q["team"] = json!(f);
            } else if q.is_object() {
                q["team"] = get(p, "team").clone();
            }
            q
        })
        .collect();
    if out.is_object() {
        out["players"] = Value::Array(players);
    }
    out
}

/// `roster_flipped(roster, state)`: the Riot Client's roster has the teams
/// the other way round from the agents on the top bar.
pub fn roster_flipped(roster: &Value, state: &Value) -> bool {
    let have = |side: &str| -> HashSet<String> {
        get(state, "players")
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| get(p, "team") == side && scc_core::pyjson::truthy(get(p, "agent")))
            .map(|p| s(get(p, "agent")))
            .collect()
    };
    let riot = |side: &str| -> HashSet<String> {
        get(roster, side)
            .as_array()
            .into_iter()
            .flatten()
            .filter(|q| scc_core::pyjson::truthy(get(q, "agent")))
            .map(|q| s(get(q, "agent")))
            .collect()
    };
    let (hl, hr, rl, rr) = (have("left"), have("right"), riot("left"), riot("right"));
    let same = hl.intersection(&rl).count() + hr.intersection(&rr).count();
    let other = hl.intersection(&rr).count() + hr.intersection(&rl).count();
    other >= 3 && other > same
}

/// `{"left": roster["right"] or [], "right": roster["left"] or []}`.
pub fn swap_roster(roster: &Value) -> Value {
    let or_list = |v: &Value| if scc_core::pyjson::truthy(v) { v.clone() } else { json!([]) };
    json!({"left": or_list(get(roster, "right")), "right": or_list(get(roster, "left"))})
}

/// Who attacked first, from the top bar.
#[derive(Default, Debug, Clone)]
pub struct AttackFirst {
    pub side: Option<String>,
    pub count: u32,
}

impl AttackFirst {
    pub const NEEDED: u32 = 6;

    pub fn new() -> AttackFirst {
        AttackFirst::default()
    }

    pub fn seen(&mut self, attackers: &Value, round_no: &Value) -> Option<String> {
        let a = attackers.as_str().filter(|a| SIDES.contains(a))?;
        let r = match round_no {
            Value::Number(n) if n.is_i64() || n.is_u64() => n.as_i64()?,
            Value::Bool(b) => *b as i64,
            _ => return None,
        };
        if !(1..=12).contains(&r) {
            return None;
        }
        if self.side.as_deref() == Some(a) {
            self.count += 1;
        } else {
            self.side = Some(a.to_string());
            self.count = 1;
        }
        if self.count >= Self::NEEDED {
            self.side.clone()
        } else {
            None
        }
    }
}

/// Puts the teams on their sides by themselves: one player's in-game name a
/// team (typed on the Teams page, kept by team name) and the in-game IDs of
/// the team's roster in the GFX Engine's Teams tab.
#[derive(Debug, Clone)]
pub struct AutoSides {
    /// team name (normalised) -> the GFX Engine roster's in-game IDs
    pub global_igns: BTreeMap<String, Vec<String>>,
    pub wrong: u32,
    pub swapped_at: f64,
    /// what it last did, for the control panel
    pub status: String,
}

impl Default for AutoSides {
    fn default() -> Self {
        AutoSides { global_igns: BTreeMap::new(), wrong: 0, swapped_at: f64::NEG_INFINITY, status: String::new() }
    }
}

impl AutoSides {
    pub const NEEDED: u32 = 3;
    pub const HOLD: f64 = 15.0;

    pub fn new() -> AutoSides {
        AutoSides::default()
    }

    pub fn set_roster(&mut self, team_name: &str, players: &[Value]) {
        let team = norm(team_name);
        if !team.is_empty() {
            let igns = players
                .iter()
                .filter(|p| p.is_object())
                .map(|p| or_text(get(p, "ign")).trim().to_string())
                .filter(|i| !i.is_empty())
                .collect();
            self.global_igns.insert(team, igns);
        }
    }

    /// `typed(cfg, side)`: the in-game name typed for the team on `side`.
    pub fn typed(cfg: &Value, side: &str) -> String {
        let team = norm_v(get(get(cfg, side), "name"));
        if team.is_empty() {
            return String::new();
        }
        or_text(get(get(cfg, "team_igns"), &team)).trim().to_string()
    }

    /// {"left": names, "right": names}, or None when nothing's known.
    pub fn known(&self, cfg: &Value) -> Option<[HashSet<String>; 2]> {
        let teams: Vec<String> = SIDES.iter().map(|sd| norm_v(get(get(cfg, sd), "name"))).collect();
        if teams.iter().any(String::is_empty) || teams[0] == teams[1] {
            return None;
        }
        let mut out: [HashSet<String>; 2] = Default::default();
        for (i, side) in SIDES.iter().enumerate() {
            let mut names: HashSet<String> = HashSet::new();
            names.insert(ign(&Self::typed(cfg, side)));
            for n in self.global_igns.get(&teams[i]).into_iter().flatten() {
                names.insert(ign(n));
            }
            out[i] = names.into_iter().filter(|n| n.chars().count() >= 3).collect();
        }
        let both: HashSet<String> = out[0].intersection(&out[1]).cloned().collect();
        for o in out.iter_mut() {
            o.retain(|n| !both.contains(n));
        }
        if out[0].is_empty() && out[1].is_empty() {
            None
        } else {
            Some(out)
        }
    }

    /// by_side: the names seen on each side. "same", "swapped" or None.
    pub fn verdict(&self, left: &[String], right: &[String], cfg: &Value) -> Option<&'static str> {
        let known = self.known(cfg)?;
        let hits = |names: &[String], keys: &HashSet<String>| -> usize {
            names.iter().filter(|n| ign(n).chars().count() >= 3 && keys.iter().any(|k| close(&ign(n), k))).count()
        };
        let same = hits(left, &known[0]) + hits(right, &known[1]);
        let other = hits(left, &known[1]) + hits(right, &known[0]);
        if (other > 0 && same == 0) || other >= same + 2 {
            return Some("swapped");
        }
        if (same > 0 && other == 0) || same >= other + 2 {
            return Some("same");
        }
        None
    }

    /// `in_match(by_side, cfg, now)`: True when the teams should swap sides now.
    pub fn in_match(&mut self, left: &[String], right: &[String], cfg: &Value, now: f64) -> bool {
        let v = self.verdict(left, right, cfg);
        if v == Some("same") {
            self.wrong = 0;
            return false;
        }
        if v != Some("swapped") || now - self.swapped_at < Self::HOLD {
            return false;
        }
        self.wrong += 1;
        if self.wrong < Self::NEEDED {
            return false;
        }
        self.wrong = 0;
        self.swapped_at = now;
        true
    }
}

/// `str(x or "")`.
pub fn or_text(v: &Value) -> String {
    s(v)
}

/// The names of a list of values (`[p.get("name") for p in ...]` as text,
/// None as "").
pub fn names_of(v: &[Value]) -> Vec<String> {
    v.iter().map(s).collect()
}
