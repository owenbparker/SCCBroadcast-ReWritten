//! Port of apps/lolhud/lolhud/source.py: where game data comes from: the
//! real game client, or a simulated game.
//!
//! Both return the same JSON shape as Riot's Live Client Data API (GET
//! https://127.0.0.1:2999/liveclientdata/allgamedata), so everything
//! downstream works the same in demo mode and in a real game.

use crate::net::{self, NetErr};
use crate::py::fnum;
use rand::rngs::StdRng;
use rand::seq::{IndexedRandom, SliceRandom};
use rand::{Rng, SeedableRng};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Instant;

/// What the app reads the game from.
pub trait Source: Send {
    /// The game's allgamedata, or None (with `last_error` saying why).
    fn fetch(&mut self) -> Option<Value>;
    fn last_error(&self) -> Option<String>;
    /// The demo's speed (game seconds per real second), else None.
    fn speed(&self) -> Option<f64> {
        None
    }
}

/// `LiveClientSource`: reads Riot's Live Client Data API.
///
/// The API is served by the game client itself while you play or spectate,
/// on localhost only, with a self-signed certificate. Certificate checks are
/// skipped for that reason, and only for a localhost URL.
pub struct LiveClientSource {
    pub url: String,
    pub last_error: Option<String>,
    local: bool,
}

impl LiveClientSource {
    pub fn new(url: &str) -> LiveClientSource {
        LiveClientSource { url: url.to_string(), last_error: None, local: url.contains("127.0.0.1") || url.contains("localhost") }
    }
}

impl Source for LiveClientSource {
    fn fetch(&mut self) -> Option<Value> {
        let agent = if self.local { net::env_agent_unverified() } else { net::web_agent() };
        match net::get(agent, &self.url, &[], 2.0) {
            Ok(body) => match std::str::from_utf8(&body) {
                Ok(text) => match scc_core::pyjson::loads(text) {
                    Ok(v) => {
                        self.last_error = None;
                        return Some(v);
                    }
                    Err(e) => {
                        let msg = scc_core::pyjson::loads_error(text).unwrap_or_else(|| e.to_string());
                        self.last_error = Some(format!("Bad data from game client: {}", msg));
                    }
                },
                Err(e) => {
                    self.last_error = Some(format!(
                        "Bad data from game client: 'utf-8' codec can't decode byte 0x{:02x} in position {}: invalid start byte",
                        body[e.valid_up_to()],
                        e.valid_up_to()
                    ))
                }
            },
            // 404 while the game is still loading.
            Err(NetErr::Http { code, .. }) => self.last_error = Some(format!("Game client answered {} (game still loading?)", code)),
            Err(e) => self.last_error = Some(format!("No game found at {} ({})", self.url, e.reason())),
        }
        None
    }
    fn last_error(&self) -> Option<String> {
        self.last_error.clone()
    }
}

/// `FileSource`: replays a saved allgamedata JSON file (handy for testing graphics).
pub struct FileSource {
    pub path: PathBuf,
}

impl Source for FileSource {
    fn fetch(&mut self) -> Option<Value> {
        std::fs::read_to_string(&self.path).ok().and_then(|t| scc_core::pyjson::loads(t.trim_start_matches('\u{feff}')).ok())
    }
    fn last_error(&self) -> Option<String> {
        None
    }
}

// ---------------------------------------------------------------------------
// Demo mode: a simulated game so the overlay and CSV can be built and tested
// without League running.

const CHAMPS: [(&str, &str); 10] = [
    ("Gnar", "TOP"),
    ("Vi", "JUNGLE"),
    ("Ahri", "MIDDLE"),
    ("Jinx", "BOTTOM"),
    ("Nautilus", "UTILITY"),
    ("KSante", "TOP"),
    ("LeeSin", "JUNGLE"),
    ("Azir", "MIDDLE"),
    ("Kaisa", "BOTTOM"),
    ("Rakan", "UTILITY"),
];
const NAMES: [&str; 10] = ["Atlas", "Wren", "Solace", "Ember", "Quill", "Obstinatus", "Aelune", "Brightvale", "Cinder", "Moth"];
/// (itemID, displayName, total cost)
const ITEMS: [(i64, &str, i64); 12] = [
    (3006, "Berserker's Greaves", 1100),
    (3020, "Sorcerer's Shoes", 1100),
    (3047, "Plated Steelcaps", 1200),
    (3031, "Infinity Edge", 3450),
    (3089, "Rabadon's Deathcap", 3600),
    (3157, "Zhonya's Hourglass", 3250),
    (3071, "Black Cleaver", 3000),
    (3068, "Sunfire Aegis", 2700),
    (6672, "Kraken Slayer", 3100),
    (3036, "Lord Dominik's Regards", 3000),
    (3135, "Void Staff", 3000),
    (3075, "Thornmail", 2450),
];
const DRAGONS: [&str; 6] = ["Fire", "Water", "Earth", "Air", "Hextech", "Chemtech"];
const ITEM_ORDER: [[usize; 6]; 4] = [[0, 8, 3, 9, 10, 6], [1, 4, 5, 10, 6, 11], [2, 7, 6, 11, 5, 9], [2, 11, 7, 5, 6, 3]];

/// By role: summoner spells (second one), keystone rune.
fn role_kit(pos: &str) -> (&'static str, i64) {
    match pos {
        "TOP" => ("SummonerTeleport", 8010),
        "JUNGLE" => ("SummonerSmite", 8112),
        "MIDDLE" => ("SummonerTeleport", 8214),
        "BOTTOM" => ("SummonerHeal", 8008),
        _ => ("SummonerExhaust", 8439),
    }
}

struct DemoItem {
    id: i64,
    name: &'static str,
    price: i64,
    slot: i64,
    can_use: bool,
}

struct DemoPlayer {
    champ: &'static str,
    pos: &'static str,
    team: &'static str,
    tag: String,
    dead: bool,
    respawn: f64,
    level: i64,
    kills: i64,
    deaths: i64,
    assists: i64,
    cs: i64,
    ward: f64,
    items: Vec<DemoItem>,
}

/// `DemoSource`: a rough, fast-forwardable simulation of a pro game.
pub struct DemoSource {
    pub speed: f64,
    pub start_at: f64,
    rng: StdRng,
    wall_start: Instant,
    t: f64,
    events: Vec<Value>,
    players: Vec<DemoPlayer>,
    gold: Vec<f64>,
    turrets: [Vec<String>; 2],
    dragon_alive_at: f64,
    baron_alive_at: f64,
    grubs_left: i64,
    next_id: i64,
    pub true_gold: (i64, i64),
}

fn turret_names(t: &str) -> Vec<String> {
    let mut names = Vec::new();
    for lane in ["L", "C", "R"] {
        for n in ["05", "04", "03"] {
            names.push(format!("Turret_{}_{}_{}_A", t, lane, n));
        }
    }
    names.push(format!("Turret_{}_C_01_A", t));
    names.push(format!("Turret_{}_C_02_A", t));
    names
}

fn round3(x: f64) -> f64 {
    crate::py::round_n(x, 3)
}

impl DemoSource {
    pub fn new(speed: f64, start_at: f64, seed: Option<u64>) -> DemoSource {
        let rng = match seed {
            Some(s) => StdRng::seed_from_u64(s),
            None => StdRng::from_os_rng(),
        };
        let mut players = Vec::new();
        for (i, (champ, pos)) in CHAMPS.iter().enumerate() {
            let team = if i < 5 { "ORDER" } else { "CHAOS" };
            let tag = format!("{}{}", if team == "ORDER" { "DSG " } else { "MU " }, NAMES[i]);
            // Everyone starts with a ward trinket (supports swap to a sweeper later).
            players.push(DemoPlayer {
                champ,
                pos,
                team,
                tag,
                dead: false,
                respawn: 0.0,
                level: 1,
                kills: 0,
                deaths: 0,
                assists: 0,
                cs: 0,
                ward: 0.0,
                items: vec![DemoItem { id: 3340, name: "Stealth Ward", price: 0, slot: 6, can_use: true }],
            });
        }
        DemoSource {
            speed,
            start_at,
            rng,
            wall_start: Instant::now(),
            t: 0.0,
            events: vec![json!({"EventID": 0, "EventName": "GameStart", "EventTime": 0.0})],
            players,
            gold: vec![500.0; 10],
            turrets: [turret_names("T1"), turret_names("T2")],
            dragon_alive_at: 300.0,
            baron_alive_at: 1200.0,
            grubs_left: 6,
            next_id: 1,
            true_gold: (0, 0),
        }
    }

    fn event(&mut self, name: &str, fields: Value) {
        let mut e = json!({"EventID": self.next_id, "EventName": name, "EventTime": round3(self.t)});
        if let (Some(o), Some(f)) = (e.as_object_mut(), fields.as_object()) {
            for (k, v) in f {
                o.insert(k.clone(), v.clone());
            }
        }
        self.events.push(e);
        self.next_id += 1;
    }

    fn team(&self, team: &str) -> Vec<usize> {
        (0..self.players.len()).filter(|i| self.players[*i].team == team).collect()
    }

    fn alive(&self, team: &str) -> Vec<usize> {
        self.team(team).into_iter().filter(|i| !self.players[*i].dead).collect()
    }

    fn give_team(&mut self, team: &str, amount: f64) {
        for i in self.team(team) {
            self.gold[i] += amount;
        }
    }

    fn pick_team(&mut self, p: f64) -> &'static str {
        if self.rng.random::<f64>() < p {
            "ORDER"
        } else {
            "CHAOS"
        }
    }

    fn random_member(&mut self, team: &str) -> String {
        let members = self.team(team);
        let i = *members.choose(&mut self.rng).unwrap();
        self.players[i].tag.clone()
    }

    /// `_step()`: advance the simulation by one second of game time.
    fn step(&mut self) {
        self.t += 1.0;
        let t = self.t;
        for i in 0..self.players.len() {
            if t > 30.0 {
                self.gold[i] += 2.04;
            }
            if self.players[i].dead {
                let p = &mut self.players[i];
                p.respawn = (p.respawn - 1.0).max(0.0);
                if p.respawn == 0.0 {
                    p.dead = false;
                }
                continue;
            }
            let chance = if self.players[i].pos != "UTILITY" { 0.13 } else { 0.02 };
            if t > 90.0 && self.rng.random::<f64>() < chance {
                self.players[i].cs += 1;
                self.gold[i] += 20.0;
            }
            let p = &mut self.players[i];
            p.level = 18.min(1 + ((t / 60.0).powf(0.9) * 0.9) as i64);
            p.ward += 0.02;
            self.buy(i);
        }

        if t > 180.0 && self.rng.random::<f64>() < 0.012 {
            let killer_team = self.pick_team(0.55);
            let victim_team = if killer_team == "ORDER" { "CHAOS" } else { "ORDER" };
            let (killers, victims) = (self.alive(killer_team), self.alive(victim_team));
            if !killers.is_empty() && !victims.is_empty() {
                let k = *killers.choose(&mut self.rng).unwrap();
                let v = *victims.choose(&mut self.rng).unwrap();
                let mut others: Vec<usize> = killers.iter().copied().filter(|i| *i != k).collect();
                let n = (killers.len() - 1).min(self.rng.random_range(0..=3));
                others.shuffle(&mut self.rng);
                let assisters: Vec<usize> = others.into_iter().take(n).collect();
                self.players[k].kills += 1;
                self.gold[k] += 300.0;
                for a in &assisters {
                    self.players[*a].assists += 1;
                    self.gold[*a] += 150.0 / assisters.len().max(1) as f64;
                }
                let vp = &mut self.players[v];
                vp.deaths += 1;
                vp.dead = true;
                vp.respawn = 6.0 + t / 60.0 * 1.2;
                let fields = json!({"KillerName": self.players[k].tag, "VictimName": self.players[v].tag,
                                    "Assisters": assisters.iter().map(|a| self.players[*a].tag.clone()).collect::<Vec<_>>()});
                self.event("ChampionKill", fields);
            }
        }

        if t >= self.dragon_alive_at && self.rng.random::<f64>() < 0.02 {
            let team = self.pick_team(0.5);
            let killer = self.random_member(team);
            let kind = *DRAGONS.choose(&mut self.rng).unwrap();
            self.event("DragonKill", json!({"DragonType": kind, "Stolen": "False", "KillerName": killer}));
            self.dragon_alive_at = t + 300.0;
        }

        if (480.0..1200.0).contains(&t) && self.grubs_left > 0 && self.rng.random::<f64>() < 0.01 {
            let team = self.pick_team(0.5);
            for _ in 0..self.grubs_left.min(3) {
                let killer = self.random_member(team);
                self.event("HordeKill", json!({"KillerName": killer, "Stolen": "False"}));
                self.grubs_left -= 1;
            }
        }

        if t >= self.baron_alive_at && self.rng.random::<f64>() < 0.006 {
            let team = self.pick_team(0.5);
            let killer = self.random_member(team);
            self.event("BaronKill", json!({"KillerName": killer, "Stolen": "False"}));
            self.give_team(team, 300.0);
            self.baron_alive_at = t + 360.0;
        }

        if t > 600.0 && self.rng.random::<f64>() < 0.006 {
            let team = self.pick_team(0.55);
            let enemy = if team == "ORDER" { 1 } else { 0 };
            if !self.turrets[enemy].is_empty() {
                let name = self.turrets[enemy].remove(0);
                let killer = self.random_member(team);
                self.event("TurretKilled", json!({"TurretKilled": name, "KillerName": killer}));
                self.give_team(team, 250.0);
            }
        }
    }

    fn buy(&mut self, i: usize) {
        let p = &mut self.players[i];
        let spent: i64 = p.items.iter().map(|it| it.price).sum();
        let owned = p.items.iter().filter(|it| it.slot != 6).count();
        if owned >= 6 {
            return;
        }
        let (id, name, cost) = ITEMS[ITEM_ORDER[i % 4][owned % 6]];
        if self.gold[i] - spent as f64 >= cost as f64 {
            p.items.push(DemoItem { id, name, price: cost, slot: owned as i64, can_use: false });
        }
    }

    fn player_json(&self, p: &DemoPlayer) -> Value {
        let items: Vec<Value> = p
            .items
            .iter()
            .map(|it| {
                json!({"itemID": it.id, "displayName": it.name, "price": it.price, "count": 1, "slot": it.slot,
                       "canUse": it.can_use, "consumable": false})
            })
            .collect();
        let (spell2, rune) = role_kit(p.pos);
        json!({
            "championName": p.champ, "rawChampionName": format!("game_character_displayname_{}", p.champ),
            "isBot": false, "isDead": p.dead, "respawnTimer": fnum(p.respawn), "level": p.level, "position": p.pos,
            "items": items, "riotId": format!("{}#DEMO", p.tag), "riotIdGameName": p.tag, "summonerName": p.tag,
            "team": p.team, "skinID": 0,
            "scores": {"kills": p.kills, "deaths": p.deaths, "assists": p.assists, "creepScore": p.cs, "wardScore": fnum(p.ward)},
            "summonerSpells": {
                "summonerSpellOne": {"rawDisplayName": "GeneratedTip_SummonerSpell_SummonerFlash_DisplayName"},
                "summonerSpellTwo": {"rawDisplayName": format!("GeneratedTip_SummonerSpell_{}_DisplayName", spell2)}},
            "runes": {"keystone": {"id": rune}},
        })
    }
}

impl Source for DemoSource {
    fn fetch(&mut self) -> Option<Value> {
        let target = self.start_at + self.wall_start.elapsed().as_secs_f64() * self.speed;
        while self.t < target {
            self.step();
        }
        let sum = |team: &str| -> i64 { crate::py::round0(self.team(team).iter().map(|i| self.gold[*i]).sum::<f64>()) };
        self.true_gold = (sum("ORDER"), sum("CHAOS"));
        Some(json!({
            "activePlayer": {"error": "Spectator mode"},
            "allPlayers": self.players.iter().map(|p| self.player_json(p)).collect::<Vec<_>>(),
            "events": {"Events": self.events},
            "gameData": {"gameMode": "CLASSIC", "gameTime": fnum(self.t), "mapName": "Map11",
                         "mapNumber": 11, "mapTerrain": "Default"},
        }))
    }
    fn last_error(&self) -> Option<String> {
        None
    }
    fn speed(&self) -> Option<f64> {
        Some(self.speed)
    }
}
