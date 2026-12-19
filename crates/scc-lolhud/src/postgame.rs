//! Port of apps/lolhud/lolhud/postgame.py: the end-of-game stats: each
//! player's damage to champions and exact gold.
//!
//! Riot's live game API (what the HUD reads during the game) doesn't report
//! damage, or any gold but your own. The League client on this PC shows the
//! end-of-game screen once the game is over, and its own API ("the LCU") has
//! what that screen shows: GET /lol-end-of-game/v1/eog-stats-block. They're
//! read here and sent to GFX Engine with the last game's stats, so the
//! post-game graphics (Team stats, Player stats) have damage and gold.

use crate::draft::{find_client, sleep_unless, ExtraPaths, LcuClient};
use crate::py::{self, fnum};
use parking_lot::Mutex;
use scc_core::log::Log;
use scc_core::pyjson::{py_str, truthy};
use scc_core::util::now;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const POLL_EVERY: f64 = 4.0;

fn name(n: Option<&Value>) -> String {
    py::s(n).split('#').next().unwrap_or("").trim().to_lowercase()
}

/// `parse(block)`: the eog-stats-block -> {"game_id", "players": {name:
/// {"dmg", "gold", "kills", "deaths", "assists", "cs", "vision"}}}, or None
/// when it has no players.
pub fn parse(block: Option<&Value>) -> Option<Value> {
    let block = block.filter(|b| truthy(b));
    let mut players = Map::new();
    let teams = block.and_then(|b| b.get("teams")).filter(|t| truthy(t)).and_then(Value::as_array);
    for team in teams.into_iter().flatten() {
        for p in team.get("players").filter(|t| truthy(t)).and_then(Value::as_array).into_iter().flatten() {
            let empty = json!({});
            let s = p.get("stats").filter(|t| truthy(t)).unwrap_or(&empty);
            let i = |k: &str| py::int(s.get(k));
            let entry = json!({"dmg": i("TOTAL_DAMAGE_DEALT_TO_CHAMPIONS"), "gold": i("GOLD_EARNED"),
                               "kills": i("CHAMPIONS_KILLED"), "deaths": i("NUM_DEATHS"), "assists": i("ASSISTS"),
                               "cs": i("MINIONS_KILLED") + i("NEUTRAL_MINIONS_KILLED"), "vision": i("VISION_SCORE")});
            for key in ["riotIdGameName", "summonerName", "riotId", "gameName"] {
                if p.get(key).map(truthy).unwrap_or(false) {
                    players.insert(name(p.get(key)), entry.clone());
                }
            }
        }
    }
    if players.is_empty() {
        return None;
    }
    Some(json!({"game_id": block.and_then(|b| b.get("gameId")).cloned().unwrap_or(Value::Null), "players": players}))
}

/// `apply(fields, game, gold_text)`: puts the end-of-game numbers on the last
/// game's player fields (P1 NAME...) where the names match. Returns how many
/// players matched.
pub fn apply(fields: &mut Map<String, Value>, game: &Value, gold_text: &dyn Fn(f64) -> String) -> usize {
    let mut matched = 0;
    for n in 1..=10 {
        let key = name(fields.get(&format!("P{} NAME", n)));
        let Some(p) = game["players"].get(&key).filter(|p| truthy(p)) else { continue };
        matched += 1;
        fields.insert(format!("P{} DMG", n), p["dmg"].clone());
        fields.insert(format!("P{} GOLD RAW", n), p["gold"].clone());
        fields.insert(format!("P{} GOLD", n), json!(gold_text(py::float(p.get("gold")))));
        fields.insert(format!("P{} KDA", n), json!(format!("{}/{}/{}", py_str(&p["kills"]), py_str(&p["deaths"]), py_str(&p["assists"]))));
        fields.insert(format!("P{} CS", n), p["cs"].clone());
        fields.insert(format!("P{} VISION", n), p["vision"].clone());
    }
    matched
}

/// `PostGameReader`: reads the end-of-game stats from this PC's League
/// client, in the background.
pub struct PostGameReader {
    /// the latest parse(), with "at": when it was read
    pub game: Mutex<Option<Value>>,
    stop: Arc<AtomicBool>,
}

impl PostGameReader {
    pub fn new(extra_paths: ExtraPaths, log: Arc<Log>) -> Arc<PostGameReader> {
        let me = Arc::new(PostGameReader { game: Mutex::new(None), stop: Arc::new(AtomicBool::new(false)) });
        let w = Arc::downgrade(&me);
        let stop = me.stop.clone();
        std::thread::Builder::new()
            .name("lol-postgame".into())
            .spawn(move || {
                let mut wait = POLL_EVERY;
                let mut client: Option<LcuClient> = None;
                let mut seen: Option<Value> = None;
                while !sleep_unless(&stop, wait) {
                    wait = POLL_EVERY;
                    let Some(me) = w.upgrade() else { return };
                    if client.is_none() {
                        match find_client(&extra_paths()) {
                            Some((port, pw)) => client = Some(LcuClient::new(port, &pw)),
                            None => {
                                wait = 30.0; // (looking for the client starts a process: not every few seconds)
                                continue;
                            }
                        }
                    }
                    match client.as_ref().unwrap().get("/lol-end-of-game/v1/eog-stats-block") {
                        Ok(block) => {
                            if let Some(mut game) = parse(block.as_ref()) {
                                if game["game_id"] != *seen.as_ref().unwrap_or(&Value::Null) {
                                    seen = Some(game["game_id"].clone());
                                    let n = game["players"].as_object().map(|o| o.len()).unwrap_or(0);
                                    game["at"] = fnum(now());
                                    *me.game.lock() = Some(game);
                                    log.info(format!("End-of-game stats read for {} players (damage, gold)", n));
                                }
                            }
                        }
                        Err(_) => client = None, // (the client closed or restarted: found again later)
                    }
                }
            })
            .expect("thread");
        me
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}
