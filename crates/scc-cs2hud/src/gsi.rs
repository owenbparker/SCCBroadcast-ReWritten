//! Counter-Strike 2's Game State Integration data, made into one clean game
//! state the HUD's pages and the GFX Engine read.
//!
//! CS2 POSTs its whole state (JSON) to `/gsi` whenever something changes
//! (and every few seconds when nothing does). The observer gets every
//! player (`allplayers`, positions, grenades, the bomb) only as a
//! spectator, a CSTV/Playcast viewer or in a demo: a player in the match
//! gets only their own data.
//!
//! The game state ([`Tracker::model`]):
//!
//! ```text
//! status        "waiting" (no data yet) | "player" (no allplayers: not spectating) | "live" | "lost" (no data for 15 s)
//! map           {name, mode, phase, round}            round = rounds played so far
//! round         {number, phase, bomb, win_team, phase_name, ends_in}
//! teams         {ct: {name, score, timeouts, loss_streak, series_won, flag}, t: {...}}
//! round_wins    [{round, side, how}]                  how = elimination | bomb | defuse | time
//! players       [{steamid, name, slot, side, alive, health, armor, helmet, kit, money,
//!                 equip_value, flashed, smoked, burning, round_kills, round_hs, round_dmg,
//!                 kills, assists, deaths, mvps, score, adr, hs_pct, weapons, grenades,
//!                 active, has_bomb, position, forward}]   by observer slot (1-0 keys)
//! observed      the spectated player's steamid ("" in free camera)
//! bomb          {state, position, carrier, countdown}
//! grenades      [{id, type, owner, position, lifetime, effecttime, flames}]
//! ```

use scc_core::util::{float, get, int, s};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};

/// No data for this long: the game (or its data) is gone.
pub const LOST_AFTER: f64 = 15.0;

/// "x, y, z" -> [x, y, z].
pub fn vec3(v: &Value) -> Value {
    let parts: Vec<f64> = s(v).split(',').filter_map(|p| p.trim().parse::<f64>().ok()).collect();
    if parts.len() == 3 {
        json!(parts)
    } else {
        Value::Null
    }
}

fn num(v: &Value) -> i64 {
    int(v, 0)
}

fn flag(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().unwrap_or(0.0) != 0.0,
        Value::String(x) => !x.is_empty() && x != "0" && x != "false",
        _ => false,
    }
}

/// "ct_win_elimination" -> ("ct", "elimination").
pub fn round_win(how: &str) -> (String, String) {
    let side = if how.starts_with("ct") { "ct" } else if how.starts_with('t') { "t" } else { "" };
    let what = if how.contains("elimination") {
        "elimination"
    } else if how.contains("defuse") {
        "defuse"
    } else if how.contains("bomb") {
        "bomb"
    } else if how.contains("time") {
        "time"
    } else {
        how
    };
    (side.into(), what.into())
}

fn team(t: &Value, side: &str) -> Value {
    json!({
        "name": s(get(t, "name")),
        "side": side,
        "score": num(get(t, "score")),
        "timeouts": num(get(t, "timeouts_remaining")),
        "loss_streak": num(get(t, "consecutive_round_losses")),
        "series_won": num(get(t, "matches_won_this_series")),
        "flag": s(get(t, "flag")),
    })
}

/// A player's weapons in slot order: [{name, type, ammo, ammo_max, reserve, active}],
/// and their grenades by name (a second flashbang counted twice).
fn weapons(w: &Value) -> (Vec<Value>, Vec<String>, String) {
    let mut list: Vec<(i64, &Value)> = w
        .as_object()
        .map(|m| m.iter().map(|(k, v)| (k.trim_start_matches("weapon_").parse::<i64>().unwrap_or(99), v)).collect())
        .unwrap_or_default();
    list.sort_by_key(|(i, _)| *i);
    let mut out = Vec::new();
    let mut nades = Vec::new();
    let mut active = String::new();
    for (_, v) in list {
        let name = s(get(v, "name")).trim_start_matches("weapon_").to_string();
        let kind = s(get(v, "type"));
        let is_active = s(get(v, "state")) == "active";
        if is_active {
            active = name.clone();
        }
        if kind == "Grenade" {
            let n = num(get(v, "ammo_reserve")).max(1);
            for _ in 0..n {
                nades.push(name.clone());
            }
        }
        out.push(json!({
            "name": name, "type": kind,
            "ammo": num(get(v, "ammo_clip")), "ammo_max": num(get(v, "ammo_clip_max")),
            "reserve": num(get(v, "ammo_reserve")), "active": is_active,
        }));
    }
    (out, nades, active)
}

/// One update per second over the last few seconds.
fn rate(times: &VecDeque<f64>, now: f64) -> f64 {
    let recent: Vec<&f64> = times.iter().filter(|t| now - **t <= 3.0).collect();
    if recent.len() < 2 {
        return recent.len() as f64 / 3.0;
    }
    (recent.len() as f64 / 3.0 * 10.0).round() / 10.0
}

/// What an update changed that the app acts on.
#[derive(Default, Debug)]
pub struct Fed {
    /// A new map loaded (the observer cfg is run again).
    pub new_map: Option<String>,
    /// Players seen for the first time: (steamid, name).
    pub new_players: Vec<(String, String)>,
}

/// The game state, kept up to date from every GSI update.
#[derive(Default)]
pub struct Tracker {
    pub raw: Value,
    last: Option<f64>,
    times: VecDeque<f64>,
    map_name: String,
    /// steamid -> {rounds played (map.round when seen) -> that round's damage}
    dmg: HashMap<String, BTreeMap<i64, i64>>,
    seen: HashMap<String, String>,
    pub updates: u64,
}

impl Tracker {
    pub fn new() -> Tracker {
        Tracker::default()
    }

    /// Takes one GSI update (already checked: right token) at `t` (monotonic seconds).
    pub fn feed(&mut self, body: &Value, t: f64) -> Fed {
        let mut fed = Fed::default();
        self.last = Some(t);
        self.times.push_back(t);
        while self.times.len() > 200 || self.times.front().map(|f| t - f > 5.0).unwrap_or(false) {
            self.times.pop_front();
        }
        self.updates += 1;
        let map = get(body, "map");
        let name = s(get(map, "name"));
        if !name.is_empty() && name != self.map_name {
            fed.new_map = Some(name.clone());
            self.map_name = name;
            self.dmg.clear();
        }
        // (round damage, kept per round so the average holds after the round ends)
        let played = num(get(map, "round"));
        if let Some(all) = get(body, "allplayers").as_object() {
            for (id, p) in all {
                let st = get(p, "state");
                if !st.is_null() {
                    self.dmg.entry(id.clone()).or_default().insert(played, num(get(st, "round_totaldmg")));
                }
                let pname = s(get(p, "name"));
                if !id.is_empty() && self.seen.get(id) != Some(&pname) {
                    if !self.seen.contains_key(id) {
                        fed.new_players.push((id.clone(), pname.clone()));
                    }
                    self.seen.insert(id.clone(), pname);
                }
            }
        }
        self.raw = body.clone();
        fed
    }

    /// Updates a second, now.
    pub fn rate(&self, now: f64) -> f64 {
        rate(&self.times, now)
    }

    pub fn status(&self, now: f64) -> &'static str {
        match self.last {
            None => "waiting",
            Some(l) if now - l > LOST_AFTER => "lost",
            _ if get(&self.raw, "allplayers").as_object().map(|m| m.is_empty()).unwrap_or(true) => "player",
            _ => "live",
        }
    }

    /// Seconds since the last update (None before the first).
    pub fn age(&self, now: f64) -> Option<f64> {
        self.last.map(|l| ((now - l) * 10.0).round() / 10.0)
    }

    fn adr(&self, id: &str, rounds_done: i64) -> f64 {
        let Some(by) = self.dmg.get(id) else { return 0.0 };
        let total: i64 = by.values().sum();
        let rounds = rounds_done.max(1);
        ((total as f64 / rounds as f64) * 10.0).round() / 10.0
    }

    /// The clean game state (see the top of this file).
    pub fn model(&self, now: f64) -> Value {
        let b = &self.raw;
        let map = get(b, "map");
        let round = get(b, "round");
        let pc = get(b, "phase_countdowns");
        let played = num(get(map, "round"));
        let round_over = s(get(round, "phase")) == "over";
        let rounds_done = played + i64::from(round_over);
        let bomb = get(b, "bomb");
        let carrier = s(get(bomb, "player"));
        let mut players = Vec::new();
        if let Some(all) = get(b, "allplayers").as_object() {
            for (id, p) in all {
                let st = get(p, "state");
                let ms = get(p, "match_stats");
                let (ws, nades, active) = weapons(get(p, "weapons"));
                let health = num(get(st, "health"));
                let kills = num(get(ms, "kills"));
                players.push(json!({
                    "steamid": id,
                    "name": s(get(p, "name")),
                    "slot": num(get(p, "observer_slot")),
                    "side": s(get(p, "team")).to_lowercase(),
                    "alive": health > 0,
                    "health": health,
                    "armor": num(get(st, "armor")),
                    "helmet": flag(get(st, "helmet")),
                    "kit": flag(get(st, "defusekit")),
                    "money": num(get(st, "money")),
                    "equip_value": num(get(st, "equip_value")),
                    "flashed": num(get(st, "flashed")),
                    "smoked": num(get(st, "smoked")),
                    "burning": num(get(st, "burning")),
                    "round_kills": num(get(st, "round_kills")),
                    "round_hs": num(get(st, "round_killhs")),
                    "round_dmg": num(get(st, "round_totaldmg")),
                    "kills": kills,
                    "assists": num(get(ms, "assists")),
                    "deaths": num(get(ms, "deaths")),
                    "mvps": num(get(ms, "mvps")),
                    "score": num(get(ms, "score")),
                    "adr": self.adr(id, rounds_done),
                    "weapons": ws,
                    "grenades": nades,
                    "active": active,
                    "has_bomb": carrier == *id || get(p, "weapons").as_object().map(|w| w.values().any(|x| s(get(x, "name")) == "weapon_c4")).unwrap_or(false),
                    "position": vec3(get(p, "position")),
                    "forward": vec3(get(p, "forward")),
                }));
            }
        }
        // (observer slots 1-9 then 0, as the number keys)
        players.sort_by_key(|p| {
            let n = p["slot"].as_i64().unwrap_or(99);
            if n == 0 {
                10
            } else {
                n
            }
        });
        let mut wins: Vec<(i64, String)> = get(map, "round_wins")
            .as_object()
            .map(|m| m.iter().filter_map(|(k, v)| k.parse::<i64>().ok().map(|n| (n, s(v)))).collect())
            .unwrap_or_default();
        wins.sort_by_key(|(n, _)| *n);
        let round_wins: Vec<Value> = wins
            .into_iter()
            .map(|(n, how)| {
                let (side, what) = round_win(&how);
                json!({"round": n, "side": side, "how": what})
            })
            .collect();
        let mut grenades: Vec<Value> = get(b, "grenades")
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(id, g)| {
                        json!({"id": id, "type": s(get(g, "type")), "owner": s(get(g, "owner")),
                               "position": vec3(get(g, "position")), "lifetime": float(get(g, "lifetime"), 0.0),
                               "effecttime": float(get(g, "effecttime"), 0.0),
                               "flames": get(g, "flames").as_object().map(|f| f.len()).unwrap_or(0)})
                    })
                    .collect()
            })
            .unwrap_or_default();
        grenades.sort_by(|a, b| s(&a["id"]).cmp(&s(&b["id"])));
        let provider = s(get(get(b, "provider"), "steamid"));
        let me = s(get(get(b, "player"), "steamid"));
        let observed = if !me.is_empty() && me != provider { me } else { String::new() };
        let mut out = Map::new();
        out.insert("status".into(), json!(self.status(now)));
        out.insert("age".into(), json!(self.age(now)));
        out.insert("rate".into(), json!(self.rate(now)));
        out.insert("updates".into(), json!(self.updates));
        out.insert(
            "map".into(),
            json!({"name": s(get(map, "name")), "mode": s(get(map, "mode")), "phase": s(get(map, "phase")), "round": played}),
        );
        out.insert(
            "round".into(),
            json!({"number": played + i64::from(!round_over), "phase": s(get(round, "phase")), "bomb": s(get(round, "bomb")),
                   "win_team": s(get(round, "win_team")).to_lowercase(), "phase_name": s(get(pc, "phase")),
                   "ends_in": float(get(pc, "phase_ends_in"), 0.0)}),
        );
        out.insert("teams".into(), json!({"ct": team(get(map, "team_ct"), "ct"), "t": team(get(map, "team_t"), "t")}));
        out.insert("round_wins".into(), Value::Array(round_wins));
        out.insert("players".into(), Value::Array(players));
        out.insert("observed".into(), json!(observed));
        out.insert(
            "bomb".into(),
            json!({"state": s(get(bomb, "state")), "position": vec3(get(bomb, "position")), "carrier": carrier,
                   "countdown": float(get(bomb, "countdown"), 0.0)}),
        );
        out.insert("grenades".into(), Value::Array(grenades));
        Value::Object(out)
    }

    /// Every player seen since the app started: steamid -> name.
    pub fn seen(&self) -> &HashMap<String, String> {
        &self.seen
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A spectator's GSI update, mid-round on Mirage (the shape CS2 sends).
    pub fn sample() -> Value {
        json!({
            "provider": {"name": "Counter-Strike 2", "appid": 730, "version": 14000, "steamid": "76561198000000000", "timestamp": 1766330000},
            "map": {"mode": "competitive", "name": "de_mirage", "phase": "live", "round": 7,
                    "team_ct": {"score": 4, "consecutive_round_losses": 0, "timeouts_remaining": 1, "matches_won_this_series": 0, "name": "SAINTS"},
                    "team_t": {"score": 3, "consecutive_round_losses": 1, "timeouts_remaining": 1, "matches_won_this_series": 1, "name": "FUEL"},
                    "num_matches_to_win_series": 2,
                    "round_wins": {"1": "ct_win_elimination", "2": "t_win_bomb", "3": "ct_win_defuse", "4": "ct_win_time"}},
            "round": {"phase": "live", "bomb": "planted"},
            "phase_countdowns": {"phase": "bomb", "phase_ends_in": "31.4"},
            "player": {"steamid": "76561198000000002", "name": "alpha", "observer_slot": 2, "team": "CT", "activity": "playing"},
            "bomb": {"state": "planted", "position": "-300.0, -2100.5, -170.0", "countdown": "31.4"},
            "allplayers": {
                "76561198000000002": {"name": "alpha", "observer_slot": 2, "team": "CT",
                    "state": {"health": 64, "armor": 90, "helmet": true, "flashed": 0, "smoked": 0, "burning": 0, "money": 2350,
                              "round_kills": 2, "round_killhs": 1, "round_totaldmg": 180, "equip_value": 5200, "defusekit": true},
                    "match_stats": {"kills": 11, "assists": 2, "deaths": 4, "mvps": 3, "score": 27},
                    "weapons": {"weapon_0": {"name": "weapon_knife", "type": "Knife", "state": "holstered"},
                                "weapon_1": {"name": "weapon_usp_silencer", "type": "Pistol", "ammo_clip": 12, "ammo_clip_max": 12, "ammo_reserve": 24, "state": "holstered"},
                                "weapon_2": {"name": "weapon_m4a1_silencer", "type": "Rifle", "ammo_clip": 14, "ammo_clip_max": 20, "ammo_reserve": 40, "state": "active"},
                                "weapon_3": {"name": "weapon_flashbang", "type": "Grenade", "ammo_reserve": 2, "state": "holstered"},
                                "weapon_4": {"name": "weapon_smokegrenade", "type": "Grenade", "ammo_reserve": 1, "state": "holstered"}},
                    "position": "-500.25, -1800.00, -160.03", "forward": "0.71, -0.70, 0.00"},
                "76561198000000010": {"name": "zulu", "observer_slot": 0, "team": "T",
                    "state": {"health": 0, "armor": 0, "helmet": false, "flashed": 0, "smoked": 0, "burning": 0, "money": 400,
                              "round_kills": 0, "round_killhs": 0, "round_totaldmg": 24, "equip_value": 0},
                    "match_stats": {"kills": 3, "assists": 1, "deaths": 7, "mvps": 0, "score": 9},
                    "weapons": {}, "position": "-1000.0, 100.0, -160.0", "forward": "1.0, 0.0, 0.0"},
                "76561198000000006": {"name": "foxtrot", "observer_slot": 6, "team": "T",
                    "state": {"health": 100, "armor": 100, "helmet": true, "flashed": 120, "smoked": 0, "burning": 0, "money": 700,
                              "round_kills": 0, "round_killhs": 0, "round_totaldmg": 0, "equip_value": 4700},
                    "match_stats": {"kills": 6, "assists": 3, "deaths": 5, "mvps": 1, "score": 15},
                    "weapons": {"weapon_0": {"name": "weapon_knife_t", "type": "Knife", "state": "active"},
                                "weapon_1": {"name": "weapon_c4", "type": "C4", "state": "holstered"}},
                    "position": "100.0, 200.0, -160.0", "forward": "0.0, 1.0, 0.0"}
            },
            "grenades": {"412": {"owner": "76561198000000002", "position": "-400.0, -1900.0, -150.0", "velocity": "0.0, 0.0, 0.0",
                                 "lifetime": "4.2", "type": "smoke", "effecttime": "2.0"},
                         "415": {"owner": "76561198000000006", "lifetime": "1.0", "type": "inferno",
                                 "flames": {"flame_0": "1.0, 2.0, 3.0", "flame_1": "4.0, 5.0, 6.0"}}},
            "auth": {"token": "secret"}
        })
    }

    #[test]
    fn clean_model() {
        let mut t = Tracker::new();
        let fed = t.feed(&sample(), 10.0);
        assert_eq!(fed.new_map.as_deref(), Some("de_mirage"));
        assert_eq!(fed.new_players.len(), 3);
        let m = t.model(10.5);
        assert_eq!(m["status"], "live");
        assert_eq!(m["map"]["name"], "de_mirage");
        assert_eq!(m["round"]["number"], 8);
        assert_eq!(m["round"]["ends_in"], 31.4);
        assert_eq!(m["teams"]["ct"]["name"], "SAINTS");
        assert_eq!(m["teams"]["t"]["series_won"], 1);
        assert_eq!(m["round_wins"][1], json!({"round": 2, "side": "t", "how": "bomb"}));
        assert_eq!(m["round_wins"][3]["how"], "time");
        // (slot order: 2, 6, then 0 last)
        let names: Vec<String> = m["players"].as_array().unwrap().iter().map(|p| s(&p["name"])).collect();
        assert_eq!(names, ["alpha", "foxtrot", "zulu"]);
        let a = &m["players"][0];
        assert_eq!(a["side"], "ct");
        assert_eq!(a["kit"], true);
        assert_eq!(a["active"], "m4a1_silencer");
        assert_eq!(a["grenades"], json!(["flashbang", "flashbang", "smokegrenade"]));
        assert_eq!(a["position"], json!([-500.25, -1800.0, -160.03]));
        assert_eq!(a["adr"], 25.7);
        assert_eq!(m["players"][1]["has_bomb"], true);
        assert_eq!(m["players"][2]["alive"], false);
        assert_eq!(m["observed"], "76561198000000002");
        assert_eq!(m["bomb"]["state"], "planted");
        assert_eq!(m["grenades"][1]["flames"], 2);
    }

    #[test]
    fn statuses() {
        let mut t = Tracker::new();
        assert_eq!(t.status(0.0), "waiting");
        t.feed(&json!({"provider": {"steamid": "1"}, "map": {"name": "de_nuke"}, "player": {"steamid": "1"}}), 1.0);
        assert_eq!(t.status(2.0), "player");
        t.feed(&sample(), 3.0);
        assert_eq!(t.status(4.0), "live");
        assert_eq!(t.status(3.0 + LOST_AFTER + 1.0), "lost");
    }

    #[test]
    fn adr_keeps_past_rounds() {
        let mut t = Tracker::new();
        let mut b = sample();
        b["map"]["round"] = json!(0);
        b["allplayers"]["76561198000000002"]["state"]["round_totaldmg"] = json!(100);
        t.feed(&b, 1.0);
        b["map"]["round"] = json!(1);
        b["allplayers"]["76561198000000002"]["state"]["round_totaldmg"] = json!(50);
        t.feed(&b, 2.0);
        // (round 2 live: 150 damage over 1 round played... the live round isn't counted yet)
        assert_eq!(t.model(2.0)["players"][0]["adr"], 150.0);
        b["round"]["phase"] = json!("over");
        t.feed(&b, 3.0);
        assert_eq!(t.model(3.0)["players"][0]["adr"], 75.0);
    }
}
