//! Port of apps/valhud/valhud/riotclient.py: agent select and the roster
//! from the Riot Client's local API, on the PC that runs VALORANT
//! (unofficial: the same calls the game's menus and community tools like
//! rank checkers make).
//!
//! What it gives, sent through the screen reader's path to the HUD:
//!   agent select: every player's Riot ID, agent, locked or not, the map and
//!       the timer -> {"source": "riot", "agent_select": {...}}
//!   in the match: each player's Riot ID by team and agent, and the map
//!       -> {"source": "riot", "riot_roster": {"left": [{"name", "agent"}], ...},
//!           "match": {"map": ...}}
//! It has nothing live from the round (alive, health, kills, credits): those
//! stay with the screen reader.
//!
//! How: the Riot Client's lockfile gives a local port and password; the local
//! API gives the account (PUUID), its tokens and the region; the game servers
//! (glz-<region>-1.<shard>.a.pvp.net) give the pregame and in-game match; the
//! name service turns PUUIDs into Riot IDs. Agent ids come from
//! valorant-api.com. Red is the team that attacks first.

use crate::game;
use crate::net::{self, NetErr};
use base64::Engine;
use parking_lot::Mutex;
use scc_core::log::Log;
use scc_core::pyjson::{py_str, truthy};
use scc_core::store::JsonStore;
use scc_core::util::now;
use scc_valreader::screenreader::SendFn;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Internal map names (MapID's last part) -> ours.
pub const MAP_IDS: [(&str, &str); 19] = [
    ("Infinity", "Abyss"),
    ("Triad", "Haven"),
    ("Duality", "Bind"),
    ("Bonsai", "Split"),
    ("Ascent", "Ascent"),
    ("Port", "Icebox"),
    ("Foxtrot", "Breeze"),
    ("Canyon", "Fracture"),
    ("Pitt", "Pearl"),
    ("Jam", "Lotus"),
    ("Juliett", "Sunset"),
    ("Rook", "Corrode"),
    ("Plummet", "Summit"),
    ("Range", "Range"),
    ("HURM_Alley", "District"),
    ("HURM_Yard", "Piazza"),
    ("HURM_Bowl", "Kasbah"),
    ("HURM_Helix", "Drift"),
    ("HURM_HighTide", "Glitch"),
];

pub fn platform() -> String {
    let p = scc_core::pyjson::dumps(&json!({
        "platformType": "PC", "platformOS": "Windows", "platformOSVersion": "10.0.19042.1.256.64bit",
        "platformChipset": "Unknown"}));
    base64::engine::general_purpose::STANDARD.encode(p)
}

pub fn lockfile_path() -> PathBuf {
    PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default()).join("Riot Games").join("Riot Client").join("Config").join("lockfile")
}

/// (port, password) from the Riot Client's lockfile, or None.
pub fn read_lockfile(path: Option<&Path>) -> Option<(i64, String)> {
    let text = std::fs::read_to_string(path.map(Path::to_path_buf).unwrap_or_else(lockfile_path)).ok()?;
    let parts: Vec<&str> = text.trim().split(':').collect();
    let port: i64 = parts.get(2)?.trim().parse().ok()?;
    Some((port, parts.get(3)?.to_string()))
}

/// Maps added to the game after this list: their codes from valorant-api.com
/// (`RiotClient::load_maps`), by the map's name.
fn more_map_ids() -> &'static Mutex<HashMap<String, String>> {
    static M: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `_load_maps`' reading of valorant-api.com's map list: the codes of maps
/// the HUD has art for that MAP_IDS doesn't have yet.
pub fn learn_maps(v: &Value) {
    let Some(data) = v.get("data") else { return };
    for m in data.as_array().cloned().unwrap_or_default() {
        let url = m.get("mapUrl").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        let code = url.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
        let dn = m.get("displayName").filter(|v| truthy(v)).map(py_str).unwrap_or_default().to_lowercase();
        let name = crate::mapbans::ALL_MAPS.iter().find(|n| n.to_lowercase() == dn);
        if let Some(name) = name {
            if !code.is_empty() && !MAP_IDS.iter().any(|(k, _)| *k == code) {
                more_map_ids().lock().insert(code, name.to_string());
            }
        }
    }
}

/// "/Game/Maps/Ascent/Ascent" -> "Ascent"; "/Game/Maps/Triad/Triad" -> "Haven".
pub fn map_from_id(map_id: &Value) -> String {
    let s = if truthy(map_id) { py_str(map_id) } else { String::new() };
    let code = s.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
    MAP_IDS
        .iter()
        .find(|(k, _)| *k == code)
        .map(|(_, v)| v.to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| more_map_ids().lock().get(&code).cloned().unwrap_or_default())
}

/// (region, shard) from the game's launch arguments (product-session).
pub fn region_of(sessions: &Value) -> Option<(String, String)> {
    for s in sessions.as_object().map(|o| o.values().collect::<Vec<_>>()).unwrap_or_default() {
        if !s.is_object() || s.get("productId") != Some(&json!("valorant")) {
            continue;
        }
        let args = s.get("launchConfiguration").filter(|v| truthy(v)).and_then(|l| l.get("arguments")).and_then(Value::as_array).cloned().unwrap_or_default();
        let (mut region, mut shard): (Option<String>, Option<String>) = (None, None);
        for a in args.iter().filter_map(Value::as_str) {
            if let Some(r) = a.strip_prefix("-ares-deployment=") {
                region = Some(r.to_string());
            } else if let Some(e) = a.strip_prefix("-config-endpoint=") {
                let host = e.split_once("://").map(|x| x.1).unwrap_or(e);
                let parts: Vec<&str> = host.split('.').collect();
                if parts.len() > 2 && parts[0] == "shared" {
                    shard = Some(parts[1].to_string());
                }
            }
        }
        if let Some(r) = region.filter(|r| !r.is_empty()) {
            let shard = shard.filter(|s| !s.is_empty()).unwrap_or_else(|| match r.as_str() {
                "latam" | "br" => "na".into(),
                _ => r.clone(),
            });
            return Some((r, shard));
        }
    }
    None
}

/// The Riot Client's own region (/riotclient/region-locale) -> (glz region,
/// shard), for when the game's launch arguments don't say.
pub fn region_from_locale(info: &Value) -> Option<(String, String)> {
    let r = if info.is_object() { info.get("region").filter(|v| truthy(v)).map(py_str).unwrap_or_default().to_lowercase() } else { String::new() };
    let r = match r.as_str() {
        "euw" | "eune" | "tr" | "ru" | "me" => "eu",
        "oc1" | "oce" | "jp" | "sea" | "tw" => "ap",
        "lan" | "las" => "latam",
        "kr1" => "kr",
        x => x,
    };
    let (a, b) = match r {
        "na" => ("na", "na"),
        "latam" => ("latam", "na"),
        "br" => ("br", "na"),
        "eu" => ("eu", "eu"),
        "ap" => ("ap", "ap"),
        "kr" => ("kr", "kr"),
        "pbe" => ("pbe", "pbe"),
        _ => return None,
    };
    Some((a.into(), b.into()))
}

fn b64_loose(raw: &str) -> Option<Vec<u8>> {
    // (Python's b64decode drops characters outside the alphabet by default)
    let clean: String = raw.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '/').collect();
    base64::engine::general_purpose::STANDARD_NO_PAD.decode(clean.as_bytes()).ok()
}

/// This account's VALORANT presence, decoded: {"state": "MENUS" / "PREGAME"
/// / "INGAME", "flow", "map", "ally", "enemy"} (the score as the party
/// owner's team sees it), or None. Old and new presence layouts both.
pub fn presence_of(presences: &Value, puuid: &str) -> Option<Value> {
    let list = presences.get("presences").filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default();
    for p in list {
        if !p.is_object() || p.get("puuid") != Some(&json!(puuid)) || p.get("product") != Some(&json!("valorant")) {
            continue;
        }
        let raw = p.get("private").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        let data: Value = b64_loose(&raw).map(|b| String::from_utf8_lossy(&b).into_owned()).and_then(|t| serde_json::from_str(&t).ok())?;
        if !data.is_object() {
            return None;
        }
        let m = data.get("matchPresenceData").filter(|v| v.is_object()).unwrap_or(&data);
        let party = data.get("partyPresenceData").filter(|v| v.is_object()).unwrap_or(&data);
        let num = |v: Option<&Value>| -> Value {
            match v {
                Some(Value::Number(n)) => n.as_i64().map(|i| json!(i)).or_else(|| n.as_f64().map(|f| json!(f.trunc() as i64))).unwrap_or(Value::Null),
                Some(Value::Bool(b)) => json!(*b as i64),
                Some(Value::String(s)) => s.trim().parse::<i64>().map(|i| json!(i)).unwrap_or(Value::Null),
                _ => Value::Null,
            }
        };
        let or_s = |v: Option<&Value>| v.filter(|x| truthy(x)).map(py_str).unwrap_or_default();
        let flow = {
            let a = or_s(m.get("provisioningFlow"));
            if a.is_empty() {
                or_s(data.get("provisioningFlow"))
            } else {
                a
            }
        };
        let map = if truthy(m.get("matchMap").unwrap_or(&Value::Null)) { map_from_id(&m["matchMap"]) } else { String::new() };
        return Some(json!({"state": or_s(m.get("sessionLoopState")), "flow": flow, "map": map,
                           "ally": num(party.get("partyOwnerMatchScoreAllyTeam")),
                           "enemy": num(party.get("partyOwnerMatchScoreEnemyTeam"))}));
    }
    None
}

/// Red attacks first: it's the side set to attack first.
fn side(team_id: &Value, attack_first: &str) -> Option<String> {
    let other = if attack_first == "left" { "right" } else { "left" };
    let t = py_str(team_id).to_lowercase();
    match t.as_str() {
        "red" => Some(attack_first.to_string()),
        "blue" => Some(other.to_string()),
        _ => None,
    }
}

pub type Agents = Map<String, Value>;

fn agent_of(agents: &Agents, p: &Value) -> Value {
    let id = p.get("CharacterID").filter(|v| truthy(v)).map(py_str).unwrap_or_default().to_lowercase();
    agents.get(&id).cloned().unwrap_or(json!(""))
}

fn is_observer(p: &Value) -> bool {
    p.get("PlayerIdentity").filter(|v| truthy(v)).and_then(|i| i.get("IsObserver")).map(truthy).unwrap_or(false)
}

/// A pregame match -> an agent select reading for AgentSelect.apply.
pub fn select_reading(m: &Value, agents: &Agents, names: &HashMap<String, String>, attack_first: &str) -> Value {
    let mut players = Vec::new();
    let mut slots: HashMap<String, i64> = HashMap::new();
    let mut teams = m.get("Teams").filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default();
    if teams.is_empty() {
        if let Some(a) = m.get("AllyTeam").filter(|v| v.is_object()) {
            teams = vec![a.clone()];
        }
    }
    for team in &teams {
        let Some(sd) = side(team.get("TeamID").unwrap_or(&Value::Null), attack_first) else { continue };
        for p in team.get("Players").filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default() {
            if is_observer(&p) {
                continue; // (an observer listed with a team takes no card)
            }
            let n = slots.entry(sd.clone()).or_insert(0);
            *n += 1;
            if *n > 5 {
                break;
            }
            let agent = agent_of(agents, &p);
            let state = p.get("CharacterSelectionState").filter(|v| truthy(v)).map(py_str).unwrap_or_default().to_lowercase();
            let mut q = json!({"team": sd, "slot": *n, "agent": agent, "locked": state == "locked" && truthy(&agent)});
            if let Some(name) = p.get("Subject").and_then(Value::as_str).and_then(|s| names.get(s)).filter(|n| !n.is_empty()) {
                q["name"] = json!(name);
            }
            players.push(q);
        }
    }
    // (who attacked first when this was read: the app turns the reading round
    // if that's changed since)
    let mut reading = json!({"active": true, "players": players, "attack_first": attack_first});
    let map = map_from_id(m.get("MapID").unwrap_or(&Value::Null));
    if !map.is_empty() {
        reading["map"] = json!(map);
    }
    if let Some(ns) = m.get("PhaseTimeRemainingNS").and_then(Value::as_f64) {
        if ns > 0.0 && !m["PhaseTimeRemainingNS"].is_boolean() {
            reading["timer"] = json!(ns / 1e9);
        }
    }
    reading
}

/// An in-game match -> {"left": [{"name", "agent"}], "right": [...]}.
pub fn roster(m: &Value, agents: &Agents, names: &HashMap<String, String>, attack_first: &str) -> Value {
    let mut out = json!({"left": [], "right": []});
    for p in m.get("Players").filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default() {
        let Some(sd) = side(p.get("TeamID").unwrap_or(&Value::Null), attack_first) else { continue };
        if is_observer(&p) {
            continue;
        }
        let name = p.get("Subject").and_then(Value::as_str).and_then(|s| names.get(s)).cloned().unwrap_or_default();
        if let Some(a) = out[&sd].as_array_mut() {
            a.push(json!({"name": name, "agent": agent_of(agents, &p),
                          // (who it is and their real team, for the new reader: tracker)
                          "puuid": p.get("Subject").cloned().unwrap_or(Value::Null),
                          "team_id": p.get("TeamID").cloned().unwrap_or(Value::Null)}));
        }
    }
    out
}

pub type JsonHook = Arc<dyn Fn(&str, Option<&str>, &Value) -> anyhow::Result<()> + Send + Sync>;
pub type EventHook = Arc<dyn Fn(&str, &Value) + Send + Sync>;

/// What the loop keeps between looks.
#[derive(Default)]
struct Inner {
    local: Option<(i64, String)>,
    /// (access token, entitlement, puuid, got at)
    auth: Option<(String, String, String, f64)>,
    region: Option<(String, String)>,
    version: Option<String>,
    agents: Option<Agents>,
    names: HashMap<String, String>,
    /// "pregame" / "ingame" / ""
    was: String,
    ingame_at: f64,
    core_id: Option<String>,
    /// finished match id -> times to ask for its details
    details_due: Vec<(String, Vec<f64>)>,
    kept: HashSet<(String, String)>,
    presence_sent: Option<Option<Value>>,
}

#[derive(Debug)]
pub enum RiotErr {
    Http(u16),
    Other(String),
}

impl std::fmt::Display for RiotErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RiotErr::Http(c) => write!(f, "HTTP Error {}: {}", c, net::reason_of(*c)),
            RiotErr::Other(s) => write!(f, "{}", s),
        }
    }
}

impl From<NetErr> for RiotErr {
    fn from(e: NetErr) -> Self {
        match e {
            NetErr::Http { code, .. } => RiotErr::Http(code),
            other => RiotErr::Other(other.to_string()),
        }
    }
}

fn key_err(k: &str) -> RiotErr {
    RiotErr::Other(format!("KeyError('{}')", k))
}

/// Polls the Riot Client and hands each reading to `send`.
pub struct RiotClient {
    send: SendFn,
    config: Arc<JsonStore>,
    cache_dir: PathBuf,
    log: Arc<Log>,
    pub status: Mutex<String>,
    pub sent_at: Mutex<f64>,
    /// presence_of(): VALORANT's own state and score
    pub presence: Mutex<Option<Value>>,
    inner: Mutex<Inner>,
    stop: AtomicBool,
    wake: (Mutex<()>, parking_lot::Condvar),
    running: AtomicBool,
    /// (kind, match id, data): pregame / core-game / match-details, for the recorder
    pub on_json: Mutex<Option<JsonHook>>,
    /// (kind, data): kept with the match recording (presence, status changes)
    pub on_event: Mutex<Option<EventHook>>,
}

pub const EVERY: f64 = 1.0;
pub const INGAME_EVERY: f64 = 5.0;
/// Seconds after a match ends to ask for its details.
pub const DETAILS_AFTER: [f64; 5] = [20.0, 60.0, 180.0, 420.0, 900.0];

impl RiotClient {
    pub fn new(send: SendFn, config: Arc<JsonStore>, cache_dir: PathBuf, log: Arc<Log>) -> Arc<RiotClient> {
        Arc::new(RiotClient {
            send,
            config,
            cache_dir,
            log,
            status: Mutex::new("off".into()),
            sent_at: Mutex::new(0.0),
            presence: Mutex::new(None),
            inner: Mutex::new(Inner::default()),
            stop: AtomicBool::new(false),
            wake: (Mutex::new(()), parking_lot::Condvar::new()),
            running: AtomicBool::new(false),
            on_json: Mutex::new(None),
            on_event: Mutex::new(None),
        })
    }

    pub fn start(self: &Arc<Self>) {
        if !cfg!(windows) {
            *self.status.lock() = "Only on Windows".into();
            return;
        }
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        self.stop.store(false, Ordering::SeqCst);
        let w = Arc::downgrade(self);
        let _ = std::thread::Builder::new().name("val-riotclient".into()).spawn(move || {
            scc_core::guard::keep("val-riotclient", |m| scc_core::log::get("valhud").error(m), || RiotClient::run(w.clone()));
            if let Some(me) = w.upgrade() {
                me.running.store(false, Ordering::SeqCst);
            }
        });
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let _g = self.wake.0.lock();
        self.wake.1.notify_all();
    }

    fn wait(&self, secs: f64) -> bool {
        let mut g = self.wake.0.lock();
        if !self.stop.load(Ordering::SeqCst) {
            self.wake.1.wait_for(&mut g, Duration::from_secs_f64(secs));
        }
        self.stop.load(Ordering::SeqCst)
    }

    pub fn info(&self) -> Value {
        let sent = *self.sent_at.lock();
        let age = if sent != 0.0 { json!(((now() - sent) * 10.0).round() / 10.0) } else { Value::Null };
        json!({"status": *self.status.lock(), "age": age, "presence": *self.presence.lock()})
    }

    fn log_at(&self, msg: String, level: &str) {
        self.log.log(msg, level);
    }

    // --- requests -------------------------------------------------------------

    fn get(&self, url: &str, headers: &[(String, String)], local: bool, method: &str, body: Option<&Value>, timeout: f64) -> Result<Value, RiotErr> {
        let mut hs: Vec<(String, String)> = headers.to_vec();
        let data = body.map(|b| scc_core::pyjson::dumps(b).into_bytes());
        if data.is_some() {
            hs.push(("Content-Type".into(), "application/json".into()));
        }
        let reply = net::request(net::direct(local), method, url, &hs, data.as_deref(), timeout)?;
        if reply.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&reply).map_err(|e| RiotErr::Other(format!("JSONDecodeError('{}')", e)))
    }

    fn local_get(&self, local: &(i64, String), path: &str) -> Result<Value, RiotErr> {
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("riot:{}", local.1));
        self.get(&format!("https://127.0.0.1:{}{}", local.0, path), &[("Authorization".into(), format!("Basic {}", auth))], true, "GET", None, 4.0)
    }

    fn headers(inner: &Inner) -> Vec<(String, String)> {
        let (token, ent, _, _) = inner.auth.clone().unwrap_or_default();
        vec![
            ("Authorization".into(), format!("Bearer {}", token)),
            ("X-Riot-Entitlements-JWT".into(), ent),
            ("X-Riot-ClientPlatform".into(), platform()),
            ("X-Riot-ClientVersion".into(), inner.version.clone().unwrap_or_default()),
        ]
    }

    fn glz(&self, inner: &Inner, path: &str) -> Result<Value, RiotErr> {
        let (region, shard) = inner.region.clone().unwrap_or_default();
        self.get(&format!("https://glz-{}-1.{}.a.pvp.net{}", region, shard, path), &Self::headers(inner), false, "GET", None, 4.0)
    }

    // --- what's needed once -------------------------------------------------------

    /// Agent uuid -> our name (valorant-api.com, kept in a file for next time).
    fn load_agents(&self) -> Option<Agents> {
        let path = self.cache_dir.join("riot-agents.json");
        let got = self.get("https://valorant-api.com/v1/agents?isPlayableCharacter=true", &[], false, "GET", None, 8.0).and_then(|v| {
            let data = v.get("data").cloned().ok_or_else(|| key_err("data"))?;
            let mut agents = Map::new();
            for a in data.as_array().cloned().unwrap_or_default() {
                let uuid = a.get("uuid").and_then(Value::as_str).ok_or_else(|| key_err("uuid"))?;
                let dn = a.get("displayName").ok_or_else(|| key_err("displayName"))?;
                agents.insert(uuid.to_lowercase(), json!(game::agent_name_v(dn)));
            }
            Ok(agents)
        });
        match got {
            Ok(agents) => {
                let _ = std::fs::create_dir_all(&self.cache_dir);
                let _ = std::fs::write(&path, scc_core::pyjson::dumps(&Value::Object(agents.clone())));
                Some(agents)
            }
            Err(_) => std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.as_object().cloned()),
        }
    }

    /// Map codes the list above doesn't have yet (a map added to the game
    /// later), from valorant-api.com: only maps the HUD has art for.
    fn load_maps(&self) {
        let Ok(v) = self.get("https://valorant-api.com/v1/maps", &[], false, "GET", None, 8.0) else { return };
        learn_maps(&v);
    }

    fn load_version(&self) -> Option<String> {
        let v = self.get("https://valorant-api.com/v1/version", &[], false, "GET", None, 8.0).ok()?;
        v.get("data")?.get("riotClientVersion").map(py_str)
    }

    /// Everything needed to ask the game servers, or the reason it isn't there.
    fn ready(&self, inner: &mut Inner) -> Result<Option<String>, RiotErr> {
        let Some(local) = read_lockfile(None) else {
            inner.local = None;
            inner.auth = None;
            inner.region = None;
            return Ok(Some("Riot Client not running".into()));
        };
        if Some(&local) != inner.local.as_ref() {
            inner.local = Some(local.clone());
            inner.auth = None;
            inner.region = None;
        }
        if inner.auth.as_ref().map(|a| now() - a.3 > 240.0).unwrap_or(true) {
            let t = self.local_get(&local, "/entitlements/v1/token")?;
            let g = |k: &str| t.get(k).map(py_str).ok_or_else(|| key_err(k));
            inner.auth = Some((g("accessToken")?, g("token")?, g("subject")?, now()));
        }
        if inner.region.is_none() {
            let sessions = self.local_get(&local, "/product-session/v1/external-sessions")?;
            inner.region = region_of(&sessions);
            let valorant = sessions.as_object().map(|o| o.values().any(|v| v.is_object() && v.get("productId") == Some(&json!("valorant")))).unwrap_or(false);
            if inner.region.is_none() && valorant {
                // (VALORANT's running but its launch arguments don't name the
                // region: the Riot Client's own region instead)
                inner.region = self.local_get(&local, "/riotclient/region-locale").ok().and_then(|i| region_from_locale(&i));
                if inner.region.is_none() {
                    return Ok(Some("VALORANT is running but its region couldn't be told".into()));
                }
            }
            if inner.region.is_none() {
                return Ok(Some("VALORANT not running".into()));
            }
        }
        if inner.agents.is_none() {
            inner.agents = self.load_agents();
            if inner.agents.is_none() {
                return Ok(Some("Couldn't get the agent list (valorant-api.com)".into()));
            }
        }
        if inner.version.as_deref().map(str::is_empty).unwrap_or(true) {
            inner.version = self.load_version();
            self.load_maps();
        }
        Ok(None)
    }

    fn name_all(&self, inner: &mut Inner, subjects: &[Value]) {
        let mut missing: Vec<Value> = Vec::new();
        for s in subjects {
            if truthy(s) && !inner.names.contains_key(&py_str(s)) {
                missing.push(s.clone());
            }
        }
        if missing.is_empty() {
            return;
        }
        let shard = inner.region.clone().unwrap_or_default().1;
        if let Ok(rows) = self.get(&format!("https://pd.{}.a.pvp.net/name-service/v2/players", shard), &Self::headers(inner), false, "PUT", Some(&json!(missing)), 4.0) {
            for r in rows.as_array().cloned().unwrap_or_default() {
                if truthy(r.get("GameName").unwrap_or(&Value::Null)) {
                    if let Some(sub) = r.get("Subject") {
                        inner.names.insert(py_str(sub), py_str(&r["GameName"])); // (no tag: the HUD shows names without)
                    }
                }
            }
        }
    }

    /// The first answer for each match, saved with the reader's problem
    /// frames (frames/auto, in the Problem report).
    fn keep(&self, inner: &mut Inner, match_id: &str, kind: &str, m: &Value) {
        if !inner.kept.insert((match_id.to_string(), kind.to_string())) {
            return;
        }
        let hook = self.on_json.lock().clone();
        if let Some(h) = hook {
            if let Err(e) = h(kind, Some(match_id), m) {
                self.log_at(format!("Couldn't keep the Riot Client's {} with the recording: {}", kind, e), "warn");
            }
        }
        let folder = self.cache_dir.join("frames").join("auto");
        if std::fs::create_dir_all(&folder).is_ok() {
            let name = format!("{}-riot-{}.json", scc_core::util::strftime("%Y%m%d-%H%M%S"), kind);
            let _ = std::fs::write(folder.join(name), scc_core::pyjson::dumps_indent(m, 1));
        }
    }

    // --- the loop -------------------------------------------------------------------

    fn match_id(&self, inner: &Inner, kind: &str) -> Result<Option<String>, RiotErr> {
        let puuid = inner.auth.as_ref().map(|a| a.2.clone()).unwrap_or_default();
        match self.glz(inner, &format!("/{}/v1/players/{}", kind, puuid)) {
            Ok(v) => Ok(v.get("MatchID").filter(|x| truthy(x)).map(py_str)),
            Err(RiotErr::Http(400 | 404)) => Ok(None), // (not in one)
            Err(e) => Err(e),
        }
    }

    /// VALORANT's own say on where this account is and the score it shows,
    /// from the Riot Client's chat presence.
    fn check_presence(&self, inner: &mut Inner) -> Option<Value> {
        let puuid = inner.auth.as_ref().map(|a| a.2.clone()).unwrap_or_default();
        let pres = inner.local.clone().and_then(|l| self.local_get(&l, "/chat/v4/presences").ok()).and_then(|p| presence_of(&p, &puuid));
        *self.presence.lock() = pres.clone();
        if inner.presence_sent.as_ref() != Some(&pres) {
            inner.presence_sent = Some(pres.clone());
            if let Some(p) = &pres {
                if let Some(h) = self.on_event.lock().clone() {
                    h("riot-presence", p);
                }
            }
        }
        pres
    }

    fn send(&self, v: Value) -> Result<(), RiotErr> {
        (self.send)(v).map(|_| ()).map_err(|e| RiotErr::Other(e.to_string()))
    }

    fn step(&self, inner: &mut Inner) -> Result<String, RiotErr> {
        if let Some(why) = self.ready(inner)? {
            if inner.was == "pregame" {
                self.send(json!({"source": "riot", "agent_select": {"active": false}}))?;
            }
            inner.was.clear();
            return Ok(why);
        }
        let af = self.config.key("attack_first");
        let attack_first = if truthy(&af) { py_str(&af) } else { "left".into() };
        let pres = self.check_presence(inner);
        if let Some(pre) = self.match_id(inner, "pregame")? {
            let m = self.glz(inner, &format!("/pregame/v1/matches/{}", pre))?;
            let teams: Vec<Value> = match m.get("Teams").filter(|v| truthy(v)).and_then(Value::as_array) {
                Some(t) => t.clone(),
                None => vec![m.get("AllyTeam").filter(|v| truthy(v)).cloned().unwrap_or(json!({}))],
            };
            let subjects: Vec<Value> = teams
                .iter()
                .flat_map(|t| t.get("Players").filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default())
                .map(|p| p.get("Subject").cloned().unwrap_or(Value::Null))
                .collect();
            self.name_all(inner, &subjects);
            self.keep(inner, &pre, "pregame", &m);
            let agents = inner.agents.clone().unwrap_or_default();
            self.send(json!({"source": "riot", "agent_select": select_reading(&m, &agents, &inner.names, &attack_first)}))?;
            if inner.was != "pregame" {
                self.log_at("Riot Client: agent select".into(), "info");
            }
            inner.was = "pregame".into();
            *self.sent_at.lock() = now();
            return Ok("Agent select".into());
        }
        if inner.was == "pregame" {
            self.send(json!({"source": "riot", "agent_select": {"active": false}}))?;
        }
        if now() - inner.ingame_at < INGAME_EVERY && inner.was == "ingame" {
            return Ok("In a match".into());
        }
        inner.ingame_at = now();
        let core = self.match_id(inner, "core-game")?;
        if core.is_none() && pres.as_ref().map(|p| p.get("state") == Some(&json!("INGAME"))).unwrap_or(false) {
            // (the game says it's in a match, but the game servers have no
            // match for this account: an observer's account may not get one)
            inner.was.clear();
            return Ok("In a match, but the game servers give this account no match (observer?)".into());
        }
        let Some(core) = core else {
            if let Some(id) = inner.core_id.take() {
                // The match just ended: its details come a little later.
                let t = now();
                let times: Vec<f64> = DETAILS_AFTER.iter().map(|d| t + d).collect();
                match inner.details_due.iter_mut().find(|(k, _)| *k == id) {
                    Some(e) => e.1 = times,
                    None => inner.details_due.push((id, times)),
                }
            }
            inner.was.clear();
            return Ok("Not in a match".into());
        };
        inner.core_id = Some(core.clone());
        let m = self.glz(inner, &format!("/core-game/v1/matches/{}", core))?;
        self.keep(inner, &core, "core-game", &m);
        let subjects: Vec<Value> = m.get("Players").filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default().iter().map(|p| p.get("Subject").cloned().unwrap_or(Value::Null)).collect();
        self.name_all(inner, &subjects);
        let agents = inner.agents.clone().unwrap_or_default();
        let mut update = json!({"source": "riot", "riot_roster": roster(&m, &agents, &inner.names, &attack_first),
                                "attack_first": attack_first}); // (an observer PC's own setting: the GFX PC turns it round to its own)
        let map = map_from_id(m.get("MapID").unwrap_or(&Value::Null));
        if !map.is_empty() && map != "Range" {
            update["match"] = json!({"map": map});
        }
        self.send(update)?;
        if inner.was != "ingame" {
            self.log_at("Riot Client: in a match, roster read".into(), "info");
        }
        inner.was = "ingame".into();
        *self.sent_at.lock() = now();
        Ok("In a match".into())
    }

    /// The finished match from Riot's servers (unofficial, like the rest):
    /// rounds, kills with killer / victim / time, every player's stats.
    fn match_details(&self, inner: &Inner, match_id: &str) -> Result<Value, RiotErr> {
        let shard = inner.region.clone().unwrap_or_default().1;
        self.get(&format!("https://pd.{}.a.pvp.net/match-details/v1/matches/{}", shard, match_id), &Self::headers(inner), false, "GET", None, 10.0)
    }

    fn fetch_due_details(&self, inner: &mut Inner) {
        let t = now();
        let ids: Vec<String> = inner.details_due.iter().map(|(k, _)| k.clone()).collect();
        for id in ids {
            let Some(pos) = inner.details_due.iter().position(|(k, _)| *k == id) else { continue };
            if inner.details_due[pos].1.is_empty() {
                inner.details_due.remove(pos);
                continue;
            }
            if t < inner.details_due[pos].1[0] {
                continue;
            }
            inner.details_due[pos].1.remove(0);
            let left = inner.details_due[pos].1.len();
            let got = match self.ready(inner) {
                Ok(Some(_)) => continue,
                Ok(None) => self.match_details(inner, &id),
                Err(e) => Err(e),
            };
            let details = match got {
                Ok(d) => d,
                Err(RiotErr::Http(code)) => {
                    if left == 0 {
                        self.log_at(format!("Riot servers wouldn't give the finished match's details ({}): the replay can't check this match automatically", code), "warn");
                    }
                    continue;
                }
                Err(e) => {
                    if left == 0 {
                        self.log_at(format!("Couldn't get the finished match's details: {}", e), "warn");
                    }
                    continue;
                }
            };
            if details.is_object() && details.get("roundResults").map(|r| !r.is_null()).unwrap_or(false) {
                if let Some(e) = inner.details_due.iter_mut().find(|(k, _)| *k == id) {
                    e.1.clear();
                }
                let n = details["roundResults"].as_array().map(Vec::len).unwrap_or(0);
                self.log_at(format!("Got the finished match's details ({} rounds)", n), "info");
                self.keep(inner, &id, "match-details", &details);
            }
        }
    }

    fn run(w: std::sync::Weak<RiotClient>) {
        let mut last: Option<String> = None;
        loop {
            let Some(me) = w.upgrade() else { return };
            if me.stop.load(Ordering::SeqCst) {
                return;
            }
            let pregame;
            {
                let mut inner = me.inner.lock();
                me.fetch_due_details(&mut inner);
                let status = match me.step(&mut inner) {
                    Ok(s) => s,
                    Err(RiotErr::Http(code)) => {
                        if matches!(code, 400 | 401 | 403) {
                            inner.auth = None; // (a stale token or client version: get them again)
                            inner.version = None;
                        }
                        format!("Riot servers answered {}", code)
                    }
                    Err(RiotErr::Other(e)) => format!("Riot Client read failed: {}", e).chars().take(200).collect(),
                };
                *me.status.lock() = status.clone();
                if Some(&status) != last.as_ref() {
                    if last.is_some() && (status.contains("failed") || status.contains("answered")) {
                        me.log_at(status.clone(), "warn");
                    } else {
                        me.log_at(format!("Riot Client: {}", status), "info");
                    }
                    if let Some(h) = me.on_event.lock().clone() {
                        h("riot-status", &json!({"status": status}));
                    }
                    last = Some(status);
                }
                pregame = inner.was == "pregame";
            }
            if me.wait(if pregame { EVERY } else { 2.0 }) {
                return;
            }
        }
    }
}
