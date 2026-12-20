//! Port of apps/valhud/valhud/agentselect.py: agent select: the map and each
//! player's agent, hovered or locked in, for the agent select overlay
//! (/agent-select).
//!
//! It comes from the observer's agent select screen (the screen reader
//! sends {"agent_select": {...}} to /api/ingest), the Riot Client, the demo
//! or the control panel. A reading looks like
//! `{"active", "map", "timer", "players": [{"team", "slot", "agent", "locked", "name"}]}`
//! and is merged into what's known (a partial reading only changes what it has).

use crate::game::{agent_name_v, AGENTS, SIDES};
use crate::mapbans::ALL_MAPS;
use parking_lot::Mutex;
use rand::seq::{IndexedRandom, SliceRandom};
use rand::{Rng, SeedableRng};
use scc_core::pyjson::truthy;
use scc_core::util::{get, now, s};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// A screen reading counts for this long (it's sent every second or so).
pub const STALE_AFTER: f64 = 10.0;

/// `map_name(text)`: "ASCENT", "Map - Ascent" -> "Ascent"; "" when it isn't a map.
pub fn map_name(text: &str) -> String {
    let low = text.to_lowercase();
    let words: Vec<&str> = low.split(|c: char| !c.is_ascii_lowercase()).filter(|w| !w.is_empty()).collect();
    for m in ALL_MAPS {
        if words.contains(&m.to_lowercase().as_str()) {
            return m.to_string();
        }
    }
    String::new()
}

fn empty_players() -> Value {
    let five = || Value::Array((0..5).map(|_| json!({"agent": "", "locked": false, "name": ""})).collect());
    json!({"left": five(), "right": five()})
}

pub fn empty() -> Value {
    json!({"active": false, "map": "", "timer": 0, "timer_at": 0.0, "players": empty_players()})
}

pub struct SelectInner {
    pub state: Value,
    pub source: String,
    pub updated_at: f64,
}

pub struct AgentSelect {
    pub inner: Mutex<SelectInner>,
}

impl Default for AgentSelect {
    fn default() -> Self {
        Self::new()
    }
}

fn slot_of(p: &Value) -> Option<usize> {
    match get(p, "slot") {
        Value::Bool(b) => Some(*b as usize),
        Value::Number(n) if n.is_i64() || n.is_u64() => n.as_i64().map(|x| x as usize),
        _ => None,
    }
    .filter(|s| (1..=5).contains(s))
}

impl AgentSelect {
    pub fn new() -> AgentSelect {
        AgentSelect { inner: Mutex::new(SelectInner { state: empty(), source: String::new(), updated_at: 0.0 }) }
    }

    pub fn active(&self) -> bool {
        truthy(&self.inner.lock().state["active"])
    }

    pub fn source(&self) -> String {
        self.inner.lock().source.clone()
    }

    /// `apply(reading, source)`: merges a reading. Returns the map read, if
    /// it's a new one ("" otherwise).
    pub fn apply(&self, reading: &Value, source: &str) -> Result<String, String> {
        if !reading.is_object() {
            return Err("Expected an object".into());
        }
        let mut new_map = String::new();
        let mut g = self.inner.lock();
        let st = &mut g.state;
        if let Some(a) = reading.get("active") {
            if truthy(a) && !truthy(&st["active"]) {
                // A new agent select: start from empty slots (and no map until it's read).
                st["players"] = empty_players();
                st["map"] = json!("");
                st["timer"] = json!(0);
                st["timer_at"] = json!(0);
            }
            st["active"] = json!(truthy(a));
        }
        if let Some(rm) = reading.get("map").filter(|m| !m.is_null()) {
            let m = map_name(&s(rm));
            if !m.is_empty() && st["map"] != m.as_str() {
                new_map = m.clone();
            }
            st["map"] = if truthy(rm) {
                if m.is_empty() {
                    st["map"].clone()
                } else {
                    json!(m)
                }
            } else {
                json!("")
            };
        }
        if let Some(t) = reading.get("timer").filter(|t| !t.is_null()) {
            let f = scc_core::util::float(t, 0.0);
            st["timer"] = json!(f.max(0.0));
            st["timer_at"] = json!(now());
        }
        for p in get(reading, "players").as_array().into_iter().flatten() {
            let team = get(p, "team").as_str().unwrap_or("");
            if !SIDES.contains(&team) {
                continue;
            }
            let Some(slot) = slot_of(p) else { continue };
            let target = &mut st["players"][team][slot - 1];
            let a = match p.get("agent") {
                Some(v) => {
                    if truthy(v) {
                        agent_name_v(v)
                    } else {
                        String::new()
                    }
                }
                None => s(&target["agent"]),
            };
            let a = if AGENTS.contains(&a.as_str()) { a } else { String::new() };
            let locked_now = truthy(&target["locked"]) && truthy(&target["agent"]);
            if locked_now && !(truthy(get(p, "locked")) && !a.is_empty()) && source != "control panel" {
                // A locked pick is final.
            } else {
                if p.get("agent").is_some() {
                    target["agent"] = json!(a);
                }
                if let Some(l) = p.get("locked") {
                    target["locked"] = json!(truthy(l) && truthy(&target["agent"]));
                }
            }
            if truthy(get(p, "name")) {
                target["name"] = json!(s(get(p, "name")).chars().take(32).collect::<String>());
            }
        }
        if !source.is_empty() {
            g.source = source.to_string();
        }
        g.updated_at = now();
        Ok(new_map)
    }

    /// Makes the last reading `secs` older (the tests' `updated_at -= ...`).
    pub fn age(&self, secs: f64) {
        self.inner.lock().updated_at -= secs;
    }

    pub fn clear(&self) {
        let mut g = self.inner.lock();
        g.state = empty();
        g.updated_at = now();
    }

    /// Runs `f` on the cards ({"left": [5], "right": [5]}) under the lock.
    pub fn with_players<R>(&self, f: impl FnOnce(&mut Value) -> R) -> R {
        f(&mut self.inner.lock().state["players"])
    }

    /// `view(players)`: what the overlay draws: the state with each player's
    /// name, and the timer counted down to now.
    pub fn view(&self, players: &[Value]) -> Value {
        let (mut sview, timer, at, source) = {
            let g = self.inner.lock();
            let mut active = truthy(&g.state["active"]);
            if (g.source == "screen" || g.source == "riot") && now() - g.updated_at > STALE_AFTER {
                active = false;
            }
            (
                json!({"active": active, "map": g.state["map"], "players": g.state["players"]}),
                scc_core::util::float(&g.state["timer"], 0.0),
                scc_core::util::float(&g.state["timer_at"], 0.0),
                g.source.clone(),
            )
        };
        let t = if at != 0.0 { ((timer - (now() - at) + 0.999).trunc() as i64).max(0) } else { 0 };
        sview["timer"] = json!(t);
        for side in SIDES {
            for p in sview["players"][side].as_array_mut().into_iter().flatten() {
                if !truthy(get(p, "name")) && truthy(get(p, "agent")) {
                    let same: Vec<&Value> = players
                        .iter()
                        .filter(|q| get(q, "team") == side && get(q, "agent") == get(p, "agent") && truthy(get(q, "name")))
                        .map(|q| get(q, "name"))
                        .collect();
                    p["name"] = if same.len() == 1 { same[0].clone() } else { json!("") };
                }
            }
        }
        sview["source"] = json!(source);
        sview
    }
}

/// A made-up agent select: players hover an agent or two, then lock in,
/// over about a minute.
pub struct AgentSelectDemo {
    stop: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    wake: Arc<(parking_lot::Mutex<()>, parking_lot::Condvar)>,
}

impl AgentSelectDemo {
    pub fn start(select: Arc<AgentSelect>, map: String, speed: f64, seed: Option<u64>) -> AgentSelectDemo {
        let stop = Arc::new(AtomicBool::new(false));
        let running = Arc::new(AtomicBool::new(true));
        let wake = Arc::new((parking_lot::Mutex::new(()), parking_lot::Condvar::new()));
        let (s2, r2, w2) = (stop.clone(), running.clone(), wake.clone());
        let _ = std::thread::Builder::new().name("val-select-demo".into()).spawn(move || {
            run(&select, &map, speed, seed, &s2, &w2);
            r2.store(false, Ordering::SeqCst);
        });
        AgentSelectDemo { stop, running, wake }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let _g = self.wake.0.lock();
        self.wake.1.notify_all();
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

fn run(sel: &AgentSelect, map: &str, speed: f64, seed: Option<u64>, stop: &AtomicBool, wake: &(parking_lot::Mutex<()>, parking_lot::Condvar)) {
    let mut rng = match seed {
        Some(s) => rand::rngs::StdRng::seed_from_u64(s),
        None => rand::rngs::StdRng::from_os_rng(),
    };
    // `_wait(seconds)`: True when stopped.
    let wait = |secs: f64| -> bool {
        let mut g = wake.0.lock();
        if !stop.load(Ordering::SeqCst) {
            wake.1.wait_for(&mut g, std::time::Duration::from_secs_f64((secs / speed).max(0.0)));
        }
        stop.load(Ordering::SeqCst)
    };
    let total = 75.0;
    let _ = sel.apply(&json!({"active": true, "map": map, "timer": total}), "demo");
    let start = now();
    let mut order: Vec<(&str, i64)> = SIDES.iter().flat_map(|s| (1..=5).map(move |n| (*s, n))).collect();
    order.shuffle(&mut rng);
    let mut taken: [Vec<&str>; 2] = [vec![], vec![]];
    for (side, slot) in order {
        let si = if side == "left" { 0 } else { 1 };
        let pool: Vec<&str> = AGENTS.iter().copied().filter(|a| !taken[si].contains(a)).collect();
        for _ in 0..rng.random_range(1..=3) {
            let a = pool.choose(&mut rng).copied().unwrap_or("Jett");
            let _ = sel.apply(
                &json!({"players": [{"team": side, "slot": slot, "agent": a, "locked": false}],
                        "timer": total - (now() - start) * speed}),
                "demo",
            );
            if wait(rng.random_range(1.2..2.5)) {
                return;
            }
        }
        let pick = pool.choose(&mut rng).copied().unwrap_or("Jett");
        taken[si].push(pick);
        let _ = sel.apply(&json!({"players": [{"team": side, "slot": slot, "agent": pick, "locked": true}]}), "demo");
        if wait(rng.random_range(0.8..2.0)) {
            return;
        }
    }
    let _ = sel.apply(&json!({"timer": 8}), "demo");
    if wait(8.0) {
        return;
    }
    let _ = sel.apply(&json!({"active": false}), "demo");
}
