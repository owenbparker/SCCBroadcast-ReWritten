//! Port of apps/valhud/valhud/app.py (`HudApp`): the running app: keeps the
//! latest game state (from the live feed or the demo game), merges what the
//! screen reader, the Riot Client and the control panel say, and makes what
//! the pages, vMix and the GFX Engine are given. The web server (`make_handler`,
//! `Server`, `start`) is in [`crate::server`].
//!
//! Locks (to keep clear of deadlocks): `core` (everything the Python kept as
//! the app's own attributes, the series and the demo match) is taken first;
//! the feed, agent select, the shown state and the settings are leaves under
//! it. Nothing calls into the screen reader while holding `core` (the reader
//! calls `ingest` from its own threads while holding its locks).

use crate::agentselect::{AgentSelect, AgentSelectDemo};
use crate::cams::{cam_links, Hub};
use crate::config::{self, Dirs};
use crate::demo::DemoGame;
use crate::game;
use crate::mapbans::{self, MapArt};
use crate::outputs::FileWriter;
use crate::overlay_window::OverlayWindow;
use crate::riotclient::{self, RiotClient};
use crate::series::{self, Series};
use crate::source::{self, LiveFeed};
use crate::teamsides::{self, norm, roster_flipped, swap_reading, AttackFirst, AutoSides, Rosters};
use parking_lot::Mutex;
use scc_core::log::Log;
use scc_core::pyjson::{dumps, py_str, truthy};
use scc_core::signal::Signal;
use scc_core::store::JsonStore;
use scc_core::util::{get, int, monotonic, now, s};
use scc_hudbuilder::app::HudBuilderApp;
use scc_shared::enginelink::{self, EngineLink, Options};
use scc_shared::remoteaccess::{self, WatchStop};
use scc_shared::updater::Updater;
use scc_shared::perf;
use scc_valreader::difflib;
use scc_valreader::recorder::MatchRecorder;
use scc_valreader::screenreader::{ScreenReader, SendFn};
use scc_valreader::steady::ObservedKeeper;
use scc_valreader::timeouts::TimeoutWatch;
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

pub const SOURCE: &str = "VALORANT HUD";

/// Seconds a source's reading of a team counts for (`SELECT_FRESH`).
pub const SELECT_FRESH: f64 = 5.0;
/// A number on the end-of-match summary is only taken when it's this close
/// to the live reading.
pub const SUMMARY_CLOSE: i64 = 3;
/// The observer PC's timeout readings count over this PC's reader's for this
/// long after the last one.
pub const OBSERVER_TIMEOUTS_FOR: f64 = 10.0;
/// Seconds a spectating reading counts for.
pub const SPECTATING_FOR: f64 = 3.0;
/// The state is made at most once in this long for all the pages.
pub const STATE_EVERY: f64 = 0.1;
/// At most four states a second to a page.
pub const STREAM_GAP: f64 = 0.25;
/// The same state is sent again this often.
pub const STREAM_AGAIN: f64 = 5.0;

type Src = &'static str; // "screen" / "riot"
type Lent = Vec<(String, String, bool)>;

/// Which source each team's agent select cards come from (`_sel`).
#[derive(Default, Clone, Debug)]
pub struct Sel {
    /// side -> source, in the order first seen
    pub owner: Vec<(String, Src)>,
    pub count: HashMap<(Src, String), (i64, f64)>,
    pub ahead: HashMap<(Src, String), i64>,
    pub lent: HashMap<(Src, String), Lent>,
}

impl Sel {
    fn owner_of(&self, side: &str) -> Option<Src> {
        self.owner.iter().find(|(s, _)| s == side).map(|(_, o)| *o)
    }
    fn set_owner(&mut self, side: &str, src: Src) {
        match self.owner.iter_mut().find(|(s, _)| s == side) {
            Some(e) => e.1 = src,
            None => self.owner.push((side.to_string(), src)),
        }
    }
}

/// The spectating reading: (text, time, agent, "attackers"/"defenders" or None).
pub type Spectating = (String, f64, Option<String>, Option<String>);

/// Everything the Python app kept as its own attributes.
pub struct Core {
    pub series: Series,
    pub demo: Option<DemoGame>,
    pub was_connected: Option<bool>,
    pub last_round: Value,
    pub spectating: Spectating,
    pub observed: ObservedKeeper,
    pub riot_roster: Option<Value>,
    pub riot_at: f64,
    pub riot_select_at: f64,
    /// team name (normalised) -> {name (normalised): the name as written}, in order
    pub known_names: BTreeMap<String, Vec<(String, String)>>,
    pub sel: Sel,
    pub rosters: Rosters,
    pub autosides: AutoSides,
    pub attack_first: AttackFirst,
    pub timeouts: TimeoutWatch,
    pub auto_tech: bool,
    pub tech_seen_at: f64,
    pub auto_timeout: String,
    pub observer_timeout_at: f64,
    pub typed_warned: HashMap<(String, i64), String>,
    pub tlogo_url: Option<String>,
    pub photo_files: HashMap<String, String>,
    pub last_scan: Value,
}

/// What the pages show (`self.state`, `self.fields`, `self.updated_at`).
pub struct Shown {
    pub state: Value,
    pub fields: Map<String, Value>,
    pub updated_at: f64,
}

pub struct Modes {
    pub mode: String,
    pub role: Option<String>,
    pub demo_speed: f64,
}

/// `(made at, (updated_at, role, mode), text, says)`.
type StateCache = (f64, (u64, Option<String>, String), Arc<Vec<u8>>, StateSays);
/// What a state says: (sha1 of it, role, mode).
pub type StateSays = (Vec<u8>, Option<String>, String);

pub struct HudApp {
    pub config: Arc<JsonStore>,
    pub dirs: Dirs,
    pub log: Arc<Log>,
    pub feed: LiveFeed,
    pub writer: FileWriter,
    pub shown: Mutex<Shown>,
    pub modes: Mutex<Modes>,
    pub core: Mutex<Core>,
    pub updater: Updater,
    pub reader: Arc<ScreenReader>,
    pub recorder: Arc<MatchRecorder>,
    pub overlay_window: Mutex<Option<Arc<OverlayWindow>>>,
    pub engine: Arc<EngineLink>,
    pub cams: Hub,
    pub agent_select: Arc<AgentSelect>,
    pub select_demo: Mutex<Option<AgentSelectDemo>>,
    pub riot: Arc<RiotClient>,
    pub map_art: Arc<MapArt>,
    pub builder: Mutex<Option<Arc<HudBuilderApp>>>,
    pub server: Mutex<Option<crate::server::Servers>>,
    pub browser_watch: Mutex<Option<WatchStop>>,
    pub(crate) stopped: AtomicBool,
    stop_wake: (Mutex<()>, parking_lot::Condvar),
    /// The pages following the state wait on this (`_changed`, `_change_n`).
    pub changes: Signal,
    state_cache: Mutex<Option<StateCache>>,
}

fn obj(v: &mut Value) -> &mut Map<String, Value> {
    if !v.is_object() {
        *v = Value::Object(Map::new());
    }
    v.as_object_mut().unwrap()
}

fn flip(side: &str) -> Option<&'static str> {
    teamsides::flip(side)
}

/// `cfg[side]["name"] or default`.
fn team_name_or(cfg: &Value, side: &str, default: &str) -> String {
    let n = get(get(cfg, side), "name");
    if truthy(n) {
        py_str(n)
    } else {
        default.to_string()
    }
}

/// `int(x or 0)` where x is any JSON value (floats truncate).
fn int0(v: &Value) -> i64 {
    game::int0(v)
}

fn players_of(state: &Value) -> &[Value] {
    state.get("players").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

fn seat(p: &Value) -> (String, i64) {
    (s(get(p, "team")), get(p, "slot").as_i64().unwrap_or(0))
}

/// `str(name or "").split("#")[0].strip()`.
fn bare(v: &Value) -> String {
    s(v).split('#').next().unwrap_or("").trim().to_string()
}

/// The roster's two sides turned round.
fn roster_swapped(r: &Value) -> Value {
    json!({"left": r.get("right").filter(|v| truthy(v)).cloned().unwrap_or(json!([])),
           "right": r.get("left").filter(|v| truthy(v)).cloned().unwrap_or(json!([]))})
}

impl HudApp {
    /// `HudApp(config, source, mode)`: `demo` is the demo match to run
    /// instead of the live feed.
    pub fn new(config: JsonStore, dirs: Dirs, demo: Option<DemoGame>) -> Arc<HudApp> {
        let config = Arc::new(config);
        let log = scc_core::log::get(config::FOLDER);
        scc_valreader::times(); // (made when the Python imports reader.py: listed in /api/perf from the start)
        let mode = if demo.is_some() { "demo" } else { "live" };
        let demo_speed = demo.as_ref().map(|d| d.speed).unwrap_or(4.0);
        let app = Arc::new_cyclic(|me: &Weak<HudApp>| {
            let w_send = me.clone();
            let send: SendFn = Arc::new(move |update: Value| match w_send.upgrade() {
                Some(a) => a.reader_update(update),
                None => Ok(json!({})),
            });
            let reader = ScreenReader::new(send.clone(), &dirs.data);
            let (r2, c2) = (reader.clone(), config.clone());
            let recorder = MatchRecorder::new(
                dirs.data.join("recordings"),
                Box::new(move || r2.enabled() && c2.key("record_matches") != json!(false)),
                scc_core::VERSION,
            );
            *reader.recorder.lock() = Some(recorder.clone());
            let updater = Updater::new(dirs.data.clone(), Some(log.clone()));
            let r3 = reader.clone();
            // No updating or going back while a match is being read off the screen.
            updater.set_busy(move || {
                Ok(if r3.enabled() && now() - r3.read_at() < 20.0 { Some("A match is being read off the screen".into()) } else { None })
            });
            let (w_snap, w_apply, w_swap) = (me.clone(), me.clone(), me.clone());
            let (c_load, c_save) = (config.clone(), config.clone());
            let opts = Options {
                source: SOURCE.into(),
                game: "valorant".into(),
                snapshot: Box::new(move || match w_snap.upgrade() {
                    Some(a) => Ok(a.engine_snapshot()),
                    None => Err("the HUD stopped".into()),
                }),
                apply_global: Box::new(move |g, fetch| match w_apply.upgrade() {
                    Some(a) => a.engine_apply_global(g, fetch),
                    None => Err("the HUD stopped".into()),
                }),
                load: Box::new(move || c_load.key("gfx_engine")),
                save: Box::new(move |d| {
                    let _ = c_save.update(&json!({"gfx_engine": d}));
                }),
                log: None,
                follow: true,
                swap: Some(Box::new(move || {
                    if let Some(a) = w_swap.upgrade() {
                        a.swap_sides(false);
                    }
                })),
            }
            .log_to(log.clone());
            let riot = RiotClient::new(send, config.clone(), dirs.data.clone(), log.clone());
            let series = Series::new(config.clone(), log.clone());
            let cfg = config.get();
            HudApp {
                feed: LiveFeed::new(),
                writer: FileWriter::new(config::output_dir(&cfg, &dirs.data)),
                shown: Mutex::new(Shown { state: game::empty_state(), fields: game::fields(&game::empty_state(), &cfg), updated_at: 0.0 }),
                modes: Mutex::new(Modes { mode: mode.into(), role: None, demo_speed }),
                core: Mutex::new(Core {
                    series,
                    demo,
                    was_connected: None,
                    last_round: Value::Null,
                    spectating: (String::new(), 0.0, None, None),
                    observed: ObservedKeeper::new(),
                    riot_roster: None,
                    riot_at: 0.0,
                    riot_select_at: 0.0,
                    known_names: BTreeMap::new(),
                    sel: Sel::default(),
                    rosters: Rosters::new(),
                    autosides: AutoSides::new(),
                    attack_first: AttackFirst::new(),
                    timeouts: TimeoutWatch::new(),
                    auto_tech: false,
                    tech_seen_at: 0.0,
                    auto_timeout: String::new(),
                    observer_timeout_at: 0.0,
                    typed_warned: HashMap::new(),
                    tlogo_url: None,
                    photo_files: HashMap::new(),
                    last_scan: Value::Null,
                }),
                updater,
                reader,
                recorder,
                overlay_window: Mutex::new(None),
                engine: EngineLink::start(opts),
                cams: Hub::new(log.clone()),
                agent_select: Arc::new(AgentSelect::new()),
                select_demo: Mutex::new(None),
                riot,
                map_art: MapArt::new(&dirs.web, &dirs.data, log.clone()),
                builder: Mutex::new(None),
                server: Mutex::new(None),
                browser_watch: Mutex::new(None),
                stopped: AtomicBool::new(false),
                stop_wake: (Mutex::new(()), parking_lot::Condvar::new()),
                changes: Signal::new(),
                state_cache: Mutex::new(None),
                config,
                dirs: dirs.clone(),
                log: log.clone(),
            }
        });
        scc_valreader::capture::set_pick(&app.config.key("capture")); // Control > Live data > Game window
        let w = Arc::downgrade(&app);
        *app.riot.on_json.lock() = Some(Arc::new(move |kind: &str, match_id: Option<&str>, data: &Value| {
            if let Some(a) = w.upgrade() {
                a.riot_json(kind, match_id, data);
            }
            Ok(())
        }));
        let rec = app.recorder.clone();
        *app.riot.on_event.lock() = Some(Arc::new(move |kind: &str, data: &Value| rec.event(kind, data)));
        app.riot.start();
        app
    }

    pub fn cfg(&self) -> Value {
        self.config.get()
    }

    pub fn mode(&self) -> String {
        self.modes.lock().mode.clone()
    }

    pub fn role(&self) -> Option<String> {
        self.modes.lock().role.clone()
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// `self._stop.wait(secs)`: true once stopped.
    pub fn stop_wait(&self, secs: f64) -> bool {
        let mut g = self.stop_wake.0.lock();
        if !self.is_stopped() && secs > 0.0 {
            self.stop_wake.1.wait_for(&mut g, Duration::from_secs_f64(secs));
        }
        self.is_stopped()
    }

    /// What the Riot Client gave for a match (pregame, core-game, and the
    /// finished match's details): kept with the match recording.
    fn riot_json(&self, kind: &str, match_id: Option<&str>, data: &Value) {
        if kind == "match-details" {
            self.recorder.attach("match-details.json", data, match_id);
        } else {
            if data.is_object() && kind == "core-game" {
                let m = riotclient::map_from_id(data.get("MapID").unwrap_or(&Value::Null));
                if !m.is_empty() {
                    self.recorder.seen("match", &m);
                }
            }
            self.recorder.attach(&format!("riot-{}.json", kind), data, None);
        }
    }

    // --- agent select -------------------------------------------------------

    /// A reading of agent select (screen, demo or control panel). A map read
    /// off the screen becomes the map being played.
    pub fn agent_select_update(&self, reading: &Value, source: &str) -> Result<(), String> {
        let mut core = self.core.lock();
        self.agent_select_update_in(&mut core, reading, source)
    }

    fn agent_select_update_in(&self, core: &mut Core, reading: &Value, source: &str) -> Result<(), String> {
        let was_active = self.agent_select.active();
        let new_map = self.agent_select.apply(reading, source)?;
        if source != "demo" && source != "control panel" && truthy(get(reading, "active")) && !was_active {
            // The next map: it's the current one, and the last one's data goes.
            core.series.agent_select_started();
            let _ = self.feed.apply(&json!({"source": "agent select", "reset": true}));
            if truthy(&self.config.key("scanned_names")) {
                self.update(json!({"scanned_names": []})); // (last map's, by agent)
            }
        }
        if !new_map.is_empty() && source != "demo" {
            let cfg = self.cfg();
            let mut maps: Vec<Value> = get(&cfg, "maps").as_array().cloned().unwrap_or_default();
            let i = int0(get(&cfg, "current_map"));
            let n = maps.len() as i64;
            let name_at = |maps: &[Value], j: i64| get(&maps[j as usize], "name").clone();
            let later = ((i + 1).max(0)..n).find(|&j| name_at(&maps, j) == new_map.as_str());
            let in_range = 0 <= i && i < n;
            let next = later.filter(|_| {
                in_range && name_at(&maps, i) != new_map.as_str() && !((i + 1).max(0)..n).any(|j| truthy(get(&maps[j as usize], "winner")))
            });
            if let Some(later) = next {
                // The series' next map (the last one's win wasn't seen).
                self.update(json!({"current_map": later}));
                self.log.info(format!("Agent select: the map is {}, map {} of the series, now the current map", new_map, later + 1));
            } else if in_range && name_at(&maps, i) != new_map.as_str() && truthy(get(&maps[i as usize], "manual")) {
                let nm = name_at(&maps, i);
                self.log.warn(format!(
                    "Agent select: the map is {}, but map {} was set by hand ({}): left as it is",
                    new_map,
                    i + 1,
                    if truthy(&nm) { py_str(&nm) } else { "?".into() }
                ));
            } else if in_range && name_at(&maps, i) != new_map.as_str() {
                obj(&mut maps[i as usize]).insert("name".into(), json!(new_map));
                self.update(json!({"maps": maps}));
                self.log.info(format!("Agent select: the map is {} (map {} of the series)", new_map, i + 1));
            }
            let src = if source.is_empty() { "agent select" } else { source };
            let _ = self.feed.apply(&json!({"source": src, "match": {"map": new_map}}));
        }
        Ok(())
    }

    /// An agent select reading whose names are plainly the other team's
    /// players: turned round, and who attacks first put right.
    fn select_flip(&self, core: &mut Core, reading: Value) -> Value {
        let cfg = self.cfg();
        let by_side = |side: &str| -> Vec<String> {
            players_of(&reading).iter().filter(|p| get(p, "team") == side).map(|p| s(get(p, "name"))).collect()
        };
        let (l, r) = (by_side("left"), by_side("right"));
        let verdict = if get(&cfg, "auto_sides") != &json!(false) && cfg.get("auto_sides").map(truthy).unwrap_or(true) {
            core.autosides.verdict(&l, &r, &cfg)
        } else {
            None
        };
        if verdict == Some("same") || (verdict.is_none() && core.rosters.flipped(&reading, &cfg) != Some(true)) {
            return reading;
        }
        if verdict == Some("swapped") {
            core.autosides.status =
                "Agent select: each team's in-game names were on the other side, so who attacks first was turned round".into();
        }
        let now_side = flip(get(&cfg, "attack_first").as_str().unwrap_or("")).unwrap_or("right");
        self.update(json!({"attack_first": now_side}));
        let fl = |side: &str| flip(side).map(str::to_string).unwrap_or_else(|| side.to_string());
        let sel = &mut core.sel;
        sel.owner = sel.owner.iter().map(|(side, v)| (fl(side), *v)).collect();
        sel.count = sel.count.iter().map(|((src, side), v)| ((*src, fl(side)), *v)).collect();
        sel.ahead = sel.ahead.iter().map(|((src, side), v)| ((*src, fl(side)), *v)).collect();
        sel.lent = sel.lent.iter().map(|((src, side), v)| ((*src, fl(side)), v.clone())).collect();
        self.log.warn(format!(
            "Agent select: the names on each side are the other team's players, so {} attacks first (set in Series & maps)",
            team_name_or(&cfg, now_side, now_side)
        ));
        // (what's been read so far is turned round too)
        self.agent_select.with_players(|ps| {
            let l = ps["left"].take();
            let r = ps["right"].take();
            ps["left"] = r;
            ps["right"] = l;
        });
        swap_reading(&reading)
    }

    /// A reading from `src` cut down to the teams it owns, the other source's
    /// lent names and agents added.
    fn select_merge(&self, core: &mut Core, reading: Value, src: Src) -> Value {
        let t = now();
        if truthy(get(&reading, "active")) && !self.agent_select.active() {
            core.sel = Sel::default(); // (a new agent select)
        }
        if reading.get("active") == Some(&json!(false)) {
            // (one source ending it while the other still has it going: not yet)
            let sel = &core.sel;
            let others: Vec<&String> = sel
                .owner
                .iter()
                .filter(|(side, owner)| *owner != src && t - sel.count.get(&(*owner, side.clone())).map(|c| c.1).unwrap_or(0.0) < SELECT_FRESH)
                .map(|(s, _)| s)
                .collect();
            if !others.is_empty() && !sel.owner.iter().any(|(_, o)| *o == src) {
                return json!({});
            }
            return reading;
        }
        if reading.get("players").is_none() {
            return reading;
        }
        let mut keep: Vec<Value> = Vec::new();
        for side in game::SIDES {
            let mut mine: Vec<Value> = players_of(&reading).iter().filter(|p| get(p, "team") == side).cloned().collect();
            if mine.is_empty() {
                continue;
            }
            let n = mine.iter().filter(|p| truthy(get(p, "agent"))).count() as i64;
            let key = (src, side.to_string());
            core.sel.count.insert(key.clone(), (n, t));
            core.sel.lent.insert(
                key.clone(),
                mine.iter().map(|p| (s(get(p, "name")), s(get(p, "agent")), truthy(get(p, "locked")))).collect(),
            );
            let owner = match core.sel.owner_of(side) {
                Some(o) => o,
                None => {
                    core.sel.set_owner(side, src);
                    src
                }
            };
            if owner != src {
                let (on, ot) = core.sel.count.get(&(owner, side.to_string())).copied().unwrap_or((0, 0.0));
                let ahead = if n > on { core.sel.ahead.get(&key).copied().unwrap_or(0) + 1 } else { 0 };
                core.sel.ahead.insert(key.clone(), ahead);
                if n > on && (ahead >= 2 || t - ot >= SELECT_FRESH) {
                    self.log.warn(format!(
                        "Agent select: the {} team's cards now come from the {} (it sees {} agents, the other {})",
                        side,
                        if src == "riot" { "Riot Client" } else { "screen" },
                        n,
                        on
                    ));
                    core.sel.set_owner(side, src);
                    self.agent_select.with_players(|ps| {
                        ps[side] = json!((0..5).map(|_| json!({"agent": "", "locked": false, "name": ""})).collect::<Vec<_>>());
                    });
                } else {
                    self.select_lend(core, side, src);
                    continue;
                }
            }
            // The other source's names and agents for these players.
            let other: Src = if src == "riot" { "screen" } else { "riot" };
            let okey = (other, side.to_string());
            let fresh = t - core.sel.count.get(&okey).map(|c| c.1).unwrap_or(0.0) < 120.0;
            let lent: Lent = if fresh { core.sel.lent.get(&okey).cloned().unwrap_or_default() } else { vec![] };
            for p in mine.iter_mut() {
                for (name, agent, locked) in &lent {
                    let same_agent = !agent.is_empty() && get(p, "agent") == agent.as_str();
                    let pname = s(get(p, "name"));
                    let same_name = !name.is_empty() && !pname.is_empty() && teamsides::close(&teamsides::ign(name), &teamsides::ign(&pname));
                    if !(same_agent || same_name) {
                        continue;
                    }
                    if !name.is_empty() && (other == "riot" || pname.is_empty()) {
                        obj(p).insert("name".into(), json!(name)); // (the Riot ID, exact)
                    }
                    if !agent.is_empty() && !truthy(get(p, "agent")) && same_name {
                        obj(p).insert("agent".into(), json!(agent));
                        obj(p).insert("locked".into(), json!(locked));
                    }
                    break;
                }
                if src == "screen" && truthy(get(p, "name")) {
                    let known = self.known_name(core, side, &s(get(p, "name")));
                    obj(p).insert("name".into(), json!(known));
                }
            }
            keep.extend(mine);
        }
        let mut out = reading;
        if !keep.is_empty() {
            obj(&mut out).insert("players".into(), Value::Array(keep));
        } else {
            obj(&mut out).shift_remove("players");
        }
        out
    }

    /// A name read off the agent select screen, as one of the team's players
    /// is known to write it, when it's plainly theirs.
    fn known_name(&self, core: &Core, side: &str, read: &str) -> String {
        let cfg = self.cfg();
        let team = norm(&s(get(get(&cfg, side), "name")));
        let mut known: Vec<(String, String)> = core.known_names.get(&team).cloned().unwrap_or_default();
        let mut extra: Vec<String> = core.autosides.global_igns.get(&team).cloned().unwrap_or_default();
        extra.push(AutoSides::typed(&cfg, side));
        for n in extra {
            if !n.is_empty() {
                let k = teamsides::ign(&n);
                if !known.iter().any(|(x, _)| *x == k) {
                    known.push((k, n.split('#').next().unwrap_or("").to_string()));
                }
            }
        }
        let r = teamsides::ign(read);
        let get_k = |k: &str| known.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone());
        if r.chars().count() < 2 || known.is_empty() || get_k(&r).is_some() {
            return get_k(&r).unwrap_or_else(|| read.to_string());
        }
        let mut scores: Vec<(f64, String)> = known
            .iter()
            .map(|(k, shown)| {
                let score = if r.chars().count() >= 3 && k.starts_with(&r) && k.chars().count() > r.chars().count() {
                    0.9 // (cut short)
                } else {
                    difflib::ratio(&r, k)
                };
                (score, shown.clone())
            })
            .collect();
        scores.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
        let best = &scores[0];
        if best.0 >= 0.8 && (scores.len() == 1 || best.0 - scores[1].0 >= 0.15) {
            return best.1.clone();
        }
        read.to_string()
    }

    /// Every name the two teams' players are known by.
    pub fn select_known_names(&self) -> Vec<String> {
        let core = self.core.lock();
        self.select_known_names_in(&core)
    }

    fn select_known_names_in(&self, core: &Core) -> Vec<String> {
        let cfg = self.cfg();
        let mut out: Vec<String> = Vec::new();
        for side in game::SIDES {
            let team = norm(&s(get(get(&cfg, side), "name")));
            out.extend(core.known_names.get(&team).into_iter().flatten().map(|(_, v)| v.clone()));
            out.extend(core.autosides.global_igns.get(&team).cloned().unwrap_or_default());
            out.push(AutoSides::typed(&cfg, side));
            out.extend(get(get(&cfg, "player_names"), side).as_array().into_iter().flatten().filter_map(|n| n.as_str().map(str::to_string)));
        }
        if let Some(r) = core.riot_roster.as_ref().filter(|_| now() - core.riot_at < 600.0) {
            for side in game::SIDES {
                for q in r.get(side).and_then(Value::as_array).into_iter().flatten() {
                    out.push(s(get(q, "name")));
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        let mut names = Vec::new();
        for n in out {
            let n = n.split('#').next().unwrap_or("").trim().to_string();
            let k = norm(&n);
            if k.chars().count() >= 2 && seen.insert(k) {
                names.push(n);
            }
        }
        names.truncate(80);
        names
    }

    /// Each team's players' names as seen in the match (by team name).
    fn learn_names(core: &mut Core, state: &Value, cfg: &Value) {
        for p in players_of(state) {
            let team = match get(p, "team").as_str() {
                Some(t) => norm(&s(get(get(cfg, t), "name"))),
                None => String::new(),
            };
            let name = bare(get(p, "name"));
            if !team.is_empty() && norm(&name).chars().count() >= 3 {
                let book = core.known_names.entry(team).or_default();
                if book.len() < 40 {
                    let k = norm(&name);
                    match book.iter_mut().find(|(x, _)| *x == k) {
                        Some(e) => e.1 = name,
                        None => book.push((k, name)),
                    }
                }
            }
        }
    }

    /// `src` doesn't own `side`: what it has goes into the owner's cards now.
    fn select_lend(&self, core: &Core, side: &str, src: Src) {
        let lent = core.sel.lent.get(&(src, side.to_string())).cloned().unwrap_or_default();
        self.agent_select.with_players(|ps| {
            for card in ps[side].as_array_mut().into_iter().flatten() {
                for (name, agent, locked) in &lent {
                    let same_agent = !agent.is_empty() && card["agent"] == agent.as_str();
                    let cname = s(&card["name"]);
                    let same_name = !name.is_empty() && !cname.is_empty() && teamsides::close(&teamsides::ign(name), &teamsides::ign(&cname));
                    if !(same_agent || same_name) {
                        continue;
                    }
                    if !name.is_empty() && (src == "riot" || cname.is_empty()) {
                        card["name"] = json!(name.chars().take(32).collect::<String>());
                    }
                    if !agent.is_empty() && !truthy(&card["agent"]) && same_name {
                        card["agent"] = json!(agent);
                        card["locked"] = json!(locked);
                    }
                    break;
                }
            }
        });
    }

    /// The agent select screen shows DEFENDERS left and ATTACKERS right:
    /// which of our teams those are comes from who attacks first.
    fn select_sides(&self, reading: &Value) -> Value {
        let af = self.config.key("attack_first");
        let attackers = if truthy(&af) { py_str(&af) } else { "left".into() };
        let defenders = if attackers == "left" { "right" } else { "left" };
        if reading.get("players").is_none() {
            return reading.clone();
        }
        let mut out = reading.clone();
        let players: Vec<Value> = players_of(reading)
            .iter()
            .map(|p| {
                let mut p = p.clone();
                let team = match get(&p, "team").as_str() {
                    Some("attackers") => json!(attackers),
                    Some("defenders") => json!(defenders),
                    _ => get(&p, "team").clone(),
                };
                if p.is_object() {
                    obj(&mut p).insert("team".into(), team);
                }
                p
            })
            .collect();
        obj(&mut out).insert("players".into(), Value::Array(players));
        out
    }

    fn current_map_name(cfg: &Value) -> String {
        let maps = get(cfg, "maps").as_array().cloned().filter(|m| !m.is_empty()).unwrap_or_else(|| vec![json!({})]);
        let i = int0(get(cfg, "current_map")).min(maps.len() as i64 - 1);
        let i = if i < 0 { (maps.len() as i64 + i).max(0) } else { i } as usize;
        let n = get(&maps[i], "name");
        if truthy(n) {
            py_str(n)
        } else {
            "Ascent".into()
        }
    }

    pub fn agent_select_demo(&self, on: bool) {
        if let Some(d) = self.select_demo.lock().take() {
            d.stop();
        }
        if on {
            let current = Self::current_map_name(&self.cfg());
            self.agent_select.clear();
            *self.select_demo.lock() = Some(AgentSelectDemo::start(self.agent_select.clone(), current.clone(), 1.0, None));
            self.log.info(format!("Agent select demo started ({})", current));
        } else {
            let _ = self.agent_select.apply(&json!({"active": false}), "demo");
        }
    }

    /// Switch between the live feed ("live") and a simulated match ("demo").
    pub fn set_mode(&self, mode: &str, speed: Option<&Value>) -> Result<(), String> {
        if let Some(sp) = speed.filter(|v| truthy(v)) {
            let f = match sp {
                Value::Number(n) => n.as_f64().unwrap_or(0.0),
                Value::String(t) => t.trim().parse::<f64>().map_err(|_| format!("could not convert string to float: '{}'", t))?,
                Value::Bool(b) => *b as i64 as f64,
                _ => return Err("float() argument must be a string or a real number".into()),
            };
            self.modes.lock().demo_speed = f;
        }
        let cfg = self.cfg();
        {
            let mut core = self.core.lock();
            match mode {
                "demo" => {
                    let current = Self::current_map_name(&cfg);
                    let speed = self.modes.lock().demo_speed;
                    let af = cfg.get("attack_first").map(py_str).unwrap_or_else(|| "left".into());
                    core.demo = Some(DemoGame::new(speed, None, &af, &current, int(get(&cfg, "team_size"), 5)));
                    self.log.info(format!("Demo match started ({}x speed)", crate::py::fmt_g(speed)));
                }
                "live" => {
                    core.demo = None;
                    self.log.info("Using the live feed");
                }
                _ => return Err(format!("Unknown mode {}", crate::py::repr_str(mode))),
            }
            core.was_connected = None;
        }
        self.modes.lock().mode = mode.to_string();
        self.refresh(true);
        Ok(())
    }

    /// The screen reader's reading (or the Riot Client's): used here, or
    /// sent to the GFX PC when this is an observer client.
    pub fn reader_update(&self, update: Value) -> anyhow::Result<Value> {
        self.recorder.event("reading", &update);
        if let Some(rr) = update.get("riot_roster").filter(|v| v.is_object()) {
            // (the new reader, in shadow mode, goes by the Riot Client's players)
            let mut ps = Vec::new();
            for side in game::SIDES {
                for q in rr.get(side).and_then(Value::as_array).into_iter().flatten() {
                    ps.push(json!({"puuid": q.get("puuid"), "name": q.get("name"), "team": q.get("team_id"), "agent": q.get("agent")}));
                }
            }
            self.reader.tracker.lock().riot_roster(&ps);
        }
        if self.role().as_deref() == Some("observer") {
            let url = self.config.key("observer_url");
            if !truthy(&url) {
                return Ok(Value::Null);
            }
            let base = crate::overlay_window::gfx_base_url(&py_str(&url)).map_err(|e| anyhow::anyhow!(e))?;
            let body = dumps(&update).into_bytes();
            let reply = crate::net::request(
                crate::net::direct(false),
                "POST",
                &format!("{}/api/ingest", base),
                &[("Content-Type".into(), "application/json".into())],
                Some(&body),
                3.0,
            )
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
            if reply.is_empty() {
                return Ok(json!({}));
            }
            return Ok(serde_json::from_slice(&reply)?);
        }
        self.ingest(update).map_err(|e| anyhow::anyhow!(e))
    }

    pub fn set_reader(self: &Arc<Self>, enabled: &Value) -> Result<(), String> {
        let on = truthy(enabled);
        self.update(json!({"screen_reader": on}));
        if on && !self.reader.available {
            return Err(self.reader.reason.clone());
        }
        self.reader.set_enabled(on);
        if !on {
            self.log.info("Stopped reading the screen");
        }
        Ok(())
    }

    /// Live data from a feed (screen reader, Riot Client, another tool).
    pub fn ingest(&self, update: Value) -> Result<Value, String> {
        let mut core = self.core.lock();
        self.ingest_in(&mut core, update)
    }

    fn ingest_in(&self, core: &mut Core, mut update: Value) -> Result<Value, String> {
        let live = self.mode() == "live";
        if update.get("riot_roster").map(Value::is_object).unwrap_or(false) {
            let m = obj(&mut update);
            let mut roster = m.shift_remove("riot_roster").unwrap();
            let used = m.shift_remove("attack_first");
            let af = self.config.key("attack_first");
            let mine = if truthy(&af) { py_str(&af) } else { "left".into() };
            if let Some(u) = used.as_ref().and_then(Value::as_str).filter(|u| *u == "left" || *u == "right") {
                if u != mine {
                    // (sides from another PC's "who attacks first": turned round to this one's)
                    roster = roster_swapped(&roster);
                }
            }
            core.riot_roster = Some(roster);
            core.riot_at = now();
            if !truthy(get(&update, "match")) && !truthy(get(&update, "players")) {
                if live {
                    self.refresh_in(core, true);
                }
                return Ok(json!({"ok": true}));
            }
        }
        if update.get("summary").map(Value::is_array).unwrap_or(false) {
            // The client's end-of-match SUMMARY scoreboard.
            let rows = update["summary"].as_array().cloned().unwrap_or_default();
            self.summary_reading_in(core, &rows);
            return Ok(json!({"ok": true}));
        }
        if update.get("agent_select").map(Value::is_object).unwrap_or(false) {
            let source = {
                let v = get(&update, "source");
                if truthy(v) {
                    py_str(v)
                } else {
                    "screen".into()
                }
            };
            let raw = obj(&mut update).shift_remove("agent_select").unwrap();
            let mut reading = self.select_sides(&raw);
            let used = if source == "riot" { obj(&mut reading).shift_remove("attack_first") } else { None };
            let af = self.config.key("attack_first");
            let mine = if truthy(&af) { py_str(&af) } else { "left".into() };
            if let Some(u) = used.as_ref().and_then(Value::as_str).filter(|u| *u == "left" || *u == "right") {
                if u != mine {
                    reading = swap_reading(&reading); // (read before who attacks first changed)
                }
            }
            if source == "riot" {
                core.riot_select_at = now();
            }
            if truthy(get(&reading, "players")) {
                reading = self.select_flip(core, reading);
            }
            let src: Src = if source == "riot" { "riot" } else { "screen" };
            let reading = self.select_merge(core, reading, src);
            if truthy(&reading) {
                let _ = self.agent_select_update_in(core, &reading, src);
            }
            if !truthy(get(&update, "match")) && !truthy(get(&update, "players")) && update.get("spectating").is_none() {
                if live {
                    self.refresh_in(core, true); // (a map read off the screen)
                }
                return Ok(if source != "riot" {
                    json!({"ok": true, "known_names": self.select_known_names_in(core)})
                } else {
                    json!({"ok": true})
                });
            }
        }
        if get(&update, "source") == "observer" && update.get("timeout").is_some() {
            // The observer PC's timeout readings (its spectate loop).
            let to = obj(&mut update).shift_remove("timeout").unwrap();
            core.observer_timeout_at = now();
            let (reading, attackers) = if to.is_object() {
                let mut r = to.clone();
                let att = obj(&mut r).shift_remove("attackers");
                (Some(r), att)
            } else {
                (None, None)
            };
            self.timeout_reading(core, reading.as_ref(), attackers.as_ref().and_then(Value::as_str));
            if let Some(tp) = obj(&mut update).shift_remove("tech_pause") {
                self.tech_pause_reading(core, &tp, None);
            }
            if !truthy(get(&update, "match")) && !truthy(get(&update, "players")) && update.get("spectating").is_none() {
                return Ok(json!({"ok": true}));
            }
        }
        if update.get("spectating").map(Value::is_object).unwrap_or(false) {
            let sp = obj(&mut update).shift_remove("spectating").unwrap();
            let opt = |k: &str| sp.get(k).filter(|v| !v.is_null()).map(py_str);
            core.spectating = (s(get(&sp, "text")), now(), opt("agent"), opt("side"));
            if !truthy(get(&update, "match")) && !truthy(get(&update, "players")) {
                self.refresh_in(core, false);
                return Ok(self.observed_name());
            }
        }
        if get(&update, "source") == "screen" && get(&update, "match").get("timeout").is_some() && update["match"].is_object() {
            let m = obj(&mut update["match"]);
            let reading = m.shift_remove("timeout").unwrap();
            let paused = m.shift_remove("tech_pause");
            if now() - core.observer_timeout_at > OBSERVER_TIMEOUTS_FOR {
                let attackers = update["match"].get("attackers").and_then(Value::as_str).map(str::to_string);
                let r = if reading.is_null() { None } else { Some(&reading) };
                self.timeout_reading(core, r, attackers.as_deref());
                if let Some(p) = paused.filter(|p| !p.is_null()) {
                    self.tech_pause_reading(core, &p, None);
                }
            }
        }
        if get(&update, "source") == "screen" {
            if int(&self.config.key("team_size"), 5) == 2 && self.config.key("team_size") == json!(2) {
                update = game::two_a_side(&update);
            }
            let st = self.feed.state();
            update = game::round_won(&st, &update);
        }
        self.feed.apply(&update)?;
        self.check_attack_first(core, &update);
        if live {
            self.refresh_in(core, true);
        }
        Ok(self.observed_name())
    }

    /// The client's end-of-match SUMMARY scoreboard: the game's own final
    /// numbers replace the live reading's for the map's stats, each row going
    /// to the seat whose player has that name, a number only taken when it's
    /// close to the live one. Returns the seats changed.
    pub fn summary_reading(&self, rows: &[Value]) -> Vec<(String, i64)> {
        let mut core = self.core.lock();
        self.summary_reading_in(&mut core, rows)
    }

    fn summary_reading_in(&self, core: &mut Core, rows: &[Value]) -> Vec<(String, i64)> {
        if self.mode() != "live" {
            return vec![];
        }
        let raw = self.feed.state();
        let shown = self.shown.lock().state.clone();
        let mut names: Vec<((String, i64), std::collections::BTreeSet<String>)> = Vec::new();
        for st in [&shown, &raw] {
            for p in players_of(st) {
                if truthy(get(p, "name")) {
                    let k = seat(p);
                    let n = norm(&s(get(p, "name")));
                    match names.iter_mut().find(|(x, _)| *x == k) {
                        Some(e) => {
                            e.1.insert(n);
                        }
                        None => names.push((k, [n].into_iter().collect())),
                    }
                }
            }
        }
        let live: HashMap<(String, i64), Value> = players_of(&raw).iter().map(|p| (seat(p), p.clone())).collect();
        let mut changed = Vec::new();
        let mut patch: Vec<Value> = Vec::new();
        let mut used: std::collections::HashSet<(String, i64)> = std::collections::HashSet::new();
        for row in rows {
            if !row.is_object() || norm(&s(get(row, "name"))).is_empty() {
                continue;
            }
            let want = norm(&s(get(row, "name")));
            let close = |n: &str| -> f64 {
                // (a team tag left on one of them: "flyjazzy" is "jazzy")
                if n.chars().count().min(want.chars().count()) >= 4 && (want.contains(n) || n.contains(&want)) {
                    return 0.95;
                }
                difflib::ratio(&want, n)
            };
            let mut ranked: Vec<((String, i64), f64)> = names
                .iter()
                .filter(|(k, _)| !used.contains(k))
                .map(|(k, ns)| (k.clone(), ns.iter().map(|n| close(n)).fold(f64::NEG_INFINITY, f64::max)))
                .collect();
            // (sorted by score, highest first; ties keep their order)
            ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            if ranked.is_empty() || ranked[0].1 < 0.75 || (ranked.len() > 1 && ranked[1].1 >= ranked[0].1 - 0.1) {
                continue;
            }
            let st = ranked[0].0.clone();
            used.insert(st.clone());
            let p = live.get(&st).cloned().unwrap_or(json!({}));
            let mut fix: Vec<(&str, i64)> = Vec::new();
            for key in ["kills", "deaths", "assists"] {
                let (value, have) = (row.get(key), p.get(key));
                if let (Some(Value::Number(v)), Some(Value::Number(h))) = (value, have) {
                    if let (Some(v), Some(h)) = (v.as_i64(), h.as_i64()) {
                        if v != h && (v - h).abs() <= SUMMARY_CLOSE {
                            fix.push((key, v));
                        }
                    }
                }
            }
            let had = core.series.first_kills.get(&st).copied().unwrap_or(0);
            if let Some(fb) = row.get("first_bloods").and_then(|v| if v.is_i64() || v.is_u64() { v.as_i64() } else { None }) {
                if fb != had && (fb - had).abs() <= 2 {
                    core.series.first_kills.insert(st.clone(), fb);
                    fix.push(("first_kills", fb));
                }
            }
            if fix.is_empty() {
                continue;
            }
            changed.push(st.clone());
            let parts: Vec<String> = fix
                .iter()
                .map(|(k, v)| {
                    let before = match p.get(*k) {
                        Some(x) => py_str(x),
                        None if *k == "first_kills" => had.to_string(),
                        None => "?".into(),
                    };
                    format!("{} {} -> {}", k, before, v)
                })
                .collect();
            self.log.info(format!(
                "End-of-match summary: {} player {} ({}) {}",
                st.0,
                st.1,
                py_str(&row["name"]),
                parts.join(", ")
            ));
            let mut q = Map::new();
            for (k, v) in &fix {
                if *k != "first_kills" {
                    q.insert(k.to_string(), json!(v));
                }
            }
            q.insert("team".into(), json!(st.0));
            q.insert("slot".into(), json!(st.1));
            patch.push(Value::Object(q));
            if let Some(stats) = core.series.stats.as_mut() {
                let key = format!("{} P{}", st.0.to_uppercase(), st.1);
                for (field, short) in [("kills", "K"), ("deaths", "D"), ("assists", "A"), ("first_kills", "FK")] {
                    if let Some((_, v)) = fix.iter().find(|(k, _)| *k == field) {
                        stats.insert(format!("{} {}", key, short), json!(v));
                    }
                }
            }
        }
        if !patch.is_empty() {
            let ps: Vec<Value> = patch.into_iter().filter(|q| q.as_object().map(|o| o.len() > 2).unwrap_or(false)).collect();
            let _ = self.feed.apply(&json!({"source": "summary", "players": ps}));
            self.refresh_in(core, true);
        }
        changed
    }

    /// A full read's timeout banner (None: not on that frame).
    fn timeout_reading(&self, core: &mut Core, reading: Option<&Value>, attackers: Option<&str>) {
        if self.mode() != "live" {
            return;
        }
        let ev = core.timeouts.step(reading, attackers, None);
        self.timeout_event(core, ev);
    }

    /// The reader's "the game's clock has stopped": the Technical pause
    /// banner goes up and comes down with it.
    pub fn tech_pause_reading(&self, core: &mut Core, paused: &Value, at: Option<f64>) {
        if self.mode() != "live" {
            return;
        }
        let t = at.unwrap_or_else(now);
        core.tech_seen_at = t;
        let cfg = self.cfg();
        let mine = core.auto_tech;
        if truthy(paused) && !mine && !truthy(get(&cfg, "tech_pause")) {
            if !cfg.get("auto_tech_pause").map(truthy).unwrap_or(true) || truthy(get(&cfg, "timeout_call")) || !core.timeouts.team.is_empty() {
                return;
            }
            self.update(json!({"tech_pause": true}));
            core.auto_tech = true;
            self.log.warn("Technical pause: the game's clock has stopped for 5 seconds (read off the screen)");
        } else if !truthy(paused) && mine {
            self.end_auto_tech(core, "the game's clock is running again");
        }
    }

    fn end_auto_tech(&self, core: &mut Core, why: &str) {
        core.auto_tech = false;
        if truthy(&self.config.key("tech_pause")) {
            self.update(json!({"tech_pause": false}));
            self.log.info(format!("Technical pause over: {}", why));
        }
    }

    fn timeout_event(&self, core: &mut Core, event: Option<(&'static str, String)>) {
        let Some((kind, team)) = event else { return };
        let cfg = self.cfg();
        let name = team_name_or(&cfg, &team, &format!("{} team", team));
        if !cfg.get("auto_timeouts").map(truthy).unwrap_or(true) {
            self.log.info(format!(
                "Timeout {} {} (read off the screen; not put on the HUD: reading timeouts is off in Broadcast)",
                if kind == "start" { "called by" } else { "over for" },
                name
            ));
            return;
        }
        if kind == "start" {
            core.auto_tech = false;
            let mut change = json!({"timeout_call": team, "tech_pause": false});
            if get(&cfg, "timeout_call") != team.as_str() {
                // (not already put up by hand)
                let left = int0(get(get(&cfg, "timeouts"), &team));
                if left > 0 {
                    let mut t = Map::new();
                    t.insert(team.clone(), json!(left - 1));
                    change["timeouts"] = Value::Object(t);
                }
            }
            self.update(change);
            core.auto_timeout = team.clone();
            let left = int0(get(&self.config.key("timeouts"), &team));
            self.log.warn(format!(
                "Timeout called by {} (read off the screen): {} timeout{} left",
                name,
                if left != 0 { left.to_string() } else { "no".into() },
                if left == 1 { "" } else { "s" }
            ));
        } else {
            if get(&cfg, "timeout_call") == team.as_str() && core.auto_timeout == team {
                self.update(json!({"timeout_call": ""})); // (one put up by hand stays until it's taken off)
            }
            core.auto_timeout.clear();
            self.log.info(format!("Timeout over for {}", name));
        }
    }

    /// Who attacks first, put right from the top bar.
    fn check_attack_first(&self, core: &mut Core, update: &Value) {
        let cfg = self.cfg();
        if get(update, "source") != "screen" {
            return;
        }
        let m = get(update, "match");
        if !truthy(m) || !truthy(get(m, "attackers")) || get(&cfg, "team_size") == &json!(2) || self.mode() != "live" {
            return;
        }
        let round = self.feed.with_state(|st| st["match"].get("round").cloned().unwrap_or(Value::Null));
        let side = core.attack_first.seen(get(m, "attackers"), &round);
        if let Some(side) = side {
            if get(&cfg, "attack_first") != side.as_str() {
                self.update(json!({"attack_first": side}));
                self.log.warn(format!(
                    "Who attacks first set to {} (the top bar shows them attacking in round {})",
                    team_name_or(&cfg, &side, &side),
                    py_str(&round)
                ));
            }
        }
    }

    /// {"ok": true, "observed": name of the player the observer is spectating, or None}.
    pub fn observed_name(&self) -> Value {
        let sh = self.shown.lock();
        let o = sh.state["match"].get("observed").cloned().unwrap_or(Value::Null);
        let p = if truthy(&o) {
            players_of(&sh.state).iter().find(|p| p["team"] == o["team"] && p["slot"] == o["slot"]).cloned()
        } else {
            None
        };
        json!({"ok": true, "observed": p.map(|p| p["name"].clone())})
    }

    /// `refresh(fetch)`: the state made again from the source and the settings.
    pub fn refresh(&self, fetch: bool) -> Value {
        let mut core = self.core.lock();
        self.refresh_in(&mut core, fetch)
    }

    pub(crate) fn refresh_in(&self, core: &mut Core, fetch: bool) -> Value {
        let mut cfg = self.cfg();
        scc_valreader::capture::set_pick(get(&cfg, "capture"));
        let live = self.mode() == "live";
        let timeout = source::live_timeout(&cfg);
        let raw = match (&mut core.demo, fetch) {
            (Some(d), true) => d.fetch(),
            (Some(d), false) => d.state.clone(),
            (None, true) => self.feed.fetch(timeout),
            (None, false) => self.feed.state(),
        };
        let mut state = game::with_overrides(&raw, &cfg);
        // Names not typed or scanned: the ones read in agent select, by agent.
        let picks = self.agent_select.view(&[])["players"].clone();
        let mut roster = if now() - core.riot_at < 30.0 { core.riot_roster.clone() } else { None };
        if self.auto_sides(core, &raw, roster.as_ref(), &state, &cfg, fetch) {
            cfg = self.cfg();
            state = game::with_overrides(&raw, &cfg);
        }
        if let Some(r) = &roster {
            if roster_flipped(r, &state) {
                roster = Some(roster_swapped(r));
            }
        }
        let typed = get(&cfg, "player_names").clone();
        let scanned = get(&cfg, "scanned_names").as_array().cloned().unwrap_or_default();
        let raw_players = players_of(&raw).to_vec();
        for p in state["players"].as_array_mut().into_iter().flatten() {
            let (team, slot) = seat(p);
            let mut own: Vec<Value> = get(&typed, &team).as_array().cloned().filter(|o| !o.is_empty()).unwrap_or_else(|| vec![json!(""); 5]);
            let su = slot as usize;
            let typed_at = |own: &[Value]| if su >= 1 && su <= own.len() { py_str(&own[su - 1]).trim().to_string() } else { String::new() };
            let mine = typed_at(&own);
            let agent = p.get("agent").cloned().unwrap_or(Value::Null);
            if let Some(r) = roster.as_ref().filter(|_| !mine.is_empty() && truthy(&agent)) {
                // A typed name that's another seat's player (by the Riot Client).
                let others: std::collections::HashSet<String> = get(r, &team)
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|q| q.get("agent") != Some(&agent))
                    .map(|q| norm(&s(get(q, "name"))))
                    .collect();
                if others.contains(&norm(&mine)) {
                    own[su - 1] = json!("");
                    let raw_p = raw_players.iter().find(|q| seat(q) == (team.clone(), slot)).cloned().unwrap_or(json!({}));
                    p["name"] = if truthy(get(&raw_p, "name")) { raw_p["name"].clone() } else { json!("") }; // (the feed's, not the typed one)
                    let key = (team.clone(), slot);
                    if core.typed_warned.get(&key) != Some(&mine) {
                        core.typed_warned.insert(key, mine.clone());
                        self.log.warn(format!(
                            "The name typed for {} player {} ({}) is another player's in this match: that seat shows its own player (retype the names in Players & Teams)",
                            team, slot, mine
                        ));
                    }
                }
            }
            let typed_now = !typed_at(&own).is_empty();
            if let Some(r) = roster.as_ref().filter(|_| truthy(&agent) && !typed_now) {
                // The Riot Client's roster: the Riot ID of the player on that agent.
                let m: Vec<Value> = get(r, &team)
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|q| q.get("agent") == Some(&agent) && truthy(get(q, "name")))
                    .map(|q| q["name"].clone())
                    .collect();
                if m.len() == 1 {
                    p["name"] = m[0].clone();
                    continue;
                }
            }
            let scan = scanned
                .iter()
                .find(|q| q.is_object() && get(q, "team") == team.as_str() && q.get("agent").unwrap_or(&Value::Null) == p.get("agent").unwrap_or(&Value::Null))
                .map(|q| q.get("name").cloned().unwrap_or(Value::Null));
            if let Some(sc) = scan.filter(truthy) {
                if !typed_now {
                    p["name"] = sc; // (Scan names, read carefully off the Tab scoreboard)
                }
            }
            if !truthy(get(p, "name")) && truthy(&agent) {
                let m: Vec<Value> = get(&picks, &team)
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|q| q.get("agent") == Some(&agent) && truthy(get(q, "name")))
                    .map(|q| q["name"].clone())
                    .collect();
                if m.len() == 1 {
                    p["name"] = m[0].clone();
                }
            }
        }
        if live && fetch && truthy(&state["connected"]) {
            core.rosters.learn(&state, &cfg);
            Self::learn_names(core, &state, &cfg);
        }
        let (text, at, agent, side) = core.spectating.clone();
        if now() - at < SPECTATING_FOR {
            // The card's portrait (agent and side) is certain; the name is
            // read text, so it only decides when the agent doesn't.
            let who = game::observed_by_agent(&state, agent.as_deref(), side.as_deref()).or_else(|| game::observed_player(&state, &text));
            let blank = text.is_empty() && agent.is_none();
            let o = core.observed.see(who, blank, at, None, SPECTATING_FOR);
            state["match"]["observed"] = o.unwrap_or(Value::Null);
        } else {
            core.observed.see(None, true, at, None, SPECTATING_FOR);
        }
        core.series.round_kills(&mut state);
        if live && fetch && core.auto_tech && now() - core.tech_seen_at > 15.0 {
            self.end_auto_tech(core, "no clock readings for 15 seconds");
            cfg = self.cfg();
        }
        if live && fetch && !core.timeouts.team.is_empty() {
            let ev = core.timeouts.check(None); // (over when the banner's gone and no reads come)
            self.timeout_event(core, ev);
            cfg = self.cfg();
        }
        state["match"]["timeout"] = core.timeouts.live();
        if fetch {
            // The series' maps follow Map Bans in the demo match too.
            core.series.sync_maps();
        }
        let fields;
        if live && fetch {
            let f = game::fields(&state, &cfg);
            match core.series.watch(&state, &f) {
                Some(shown) => {
                    // cleared after the map
                    fields = game::fields(&shown, &cfg);
                    state = shown;
                }
                None => fields = f,
            }
        } else {
            fields = game::fields(&state, &cfg);
        }
        {
            let mut sh = self.shown.lock();
            sh.state = state.clone();
            sh.fields = fields.clone();
            sh.updated_at = now();
        }
        self.changed();
        self.writer.write(&fields);
        if fetch {
            self.log_changes(core, &state);
        }
        state
    }

    /// In the match: the other team's names on each side of the screen
    /// several reads running -> the teams swap sides. True when they did.
    fn auto_sides(&self, core: &mut Core, raw: &Value, roster: Option<&Value>, state: &Value, cfg: &Value, fetch: bool) -> bool {
        if !(self.mode() == "live"
            && fetch
            && truthy(get(raw, "connected"))
            && cfg.get("auto_sides").map(truthy).unwrap_or(true)
            && self.role().as_deref() != Some("observer"))
        {
            return false;
        }
        let mut seen: [Vec<String>; 2] = [vec![], vec![]];
        for (i, side) in game::SIDES.iter().enumerate() {
            seen[i] = players_of(raw).iter().filter(|p| get(p, "team") == *side && truthy(get(p, "name"))).map(|p| s(get(p, "name"))).collect();
        }
        if let Some(r) = roster {
            // (the Riot Client's names, on the side of the screen their agents are)
            let r = if roster_flipped(r, state) { roster_swapped(r) } else { r.clone() };
            for (i, side) in game::SIDES.iter().enumerate() {
                seen[i].extend(get(&r, side).as_array().into_iter().flatten().filter(|q| truthy(get(q, "name"))).map(|q| s(get(q, "name"))));
            }
        }
        if !core.autosides.in_match(&seen[0], &seen[1], cfg, now()) {
            return false;
        }
        let typed = AutoSides::typed(cfg, "left");
        let who = if typed.is_empty() { format!("{}'s players", team_name_or(cfg, "left", "the left team")) } else { typed };
        core.autosides.status = format!("{} seen on the right side of the game: teams swapped sides", who);
        self.log.warn(format!(
            "Auto sides: {} seen on the right side of the game, so the teams swap sides ({} on the left)",
            who,
            team_name_or(cfg, "right", "right team")
        ));
        self.swap_sides_in(core, true);
        true
    }

    /// One player's in-game name for the team on `side` (kept by team name).
    pub fn set_team_ign(&self, side: &Value, ign: &Value) -> Result<(), String> {
        let cfg = self.cfg();
        let side_s = side.as_str().unwrap_or("");
        let team = match side.as_str() {
            Some(sd) => norm(&s(get(get(&cfg, sd), "name"))),
            None => String::new(),
        };
        if !(side_s == "left" || side_s == "right") || team.is_empty() {
            return Err("Give the team a name first".into());
        }
        let v: String = s(ign).trim().chars().take(40).collect();
        let mut t = Map::new();
        t.insert(team, json!(v));
        self.config.update(&json!({"team_igns": t})).map_err(|e| e.to_string())?;
        self.core.lock().autosides.wrong = 0;
        Ok(())
    }

    fn log_changes(&self, core: &mut Core, state: &Value) {
        let connected = truthy(&state["connected"]);
        if Some(connected) != core.was_connected {
            if connected {
                let map = &state["match"]["map"];
                self.log.info(format!("Match data coming in{}", if truthy(map) { format!(" ({})", py_str(map)) } else { String::new() }));
            } else if core.was_connected.is_some() {
                self.log.info("No match data - waiting for the feed");
            }
            core.was_connected = Some(connected);
        }
        let m = &state["match"];
        if truthy(&m["round_winner"]) && core.last_round != m["round"] {
            core.last_round = m["round"].clone();
            let cfg = self.cfg();
            let w = py_str(&m["round_winner"]);
            self.log.info(format!(
                "Round {}: {} ({}) - {}-{}",
                py_str(&m["round"]),
                py_str(get(get(&cfg, &w), "tricode")),
                if truthy(&m["win_type"]) { py_str(&m["win_type"]) } else { "win".into() },
                py_str(&m["score"]["left"]),
                py_str(&m["score"]["right"])
            ));
        }
    }

    // --- the SCC GFX Engine -----------------------------------------------------

    pub fn port(&self) -> u16 {
        match &*self.server.lock() {
            Some(s) => s.port,
            None => int(&self.config.key("http_port"), 8778) as u16,
        }
    }

    /// What the GFX Engine gets: the HUD's fields and the series.
    pub fn engine_snapshot(&self) -> Value {
        let cfg = self.cfg();
        // (Once the HUD's cleared after a map, the stats are its last.)
        let (stats, end) = {
            let core = self.core.lock();
            (core.series.stats.clone(), core.series.game_end.clone())
        };
        let fields = match stats.filter(|s| !s.is_empty()) {
            Some(s) => s,
            None => self.shown.lock().fields.clone(),
        };
        let mut series = Map::new();
        for side in game::SIDES {
            let t = get(&cfg, side);
            series.insert(
                side.into(),
                json!({"name": get(t, "name"), "short": get(t, "tricode"), "score": int0(get(t, "wins")), "color": get(t, "color")}),
            );
        }
        series.insert("best_of".into(), json!(if truthy(get(&cfg, "best_of")) { int0(get(&cfg, "best_of")) } else { 3 }));
        let port = match &*self.server.lock() {
            Some(s) => json!(s.port),
            None => get(&cfg, "http_port").clone(),
        };
        let hud = json!({"port": port, "network": truthy(get(&cfg, "allow_network")),
            "graphics": [{"id": "agent-select", "name": "Agent select", "path": "/agent-select", "kind": "board"},
                         {"id": "hud", "name": "In-game HUD", "path": "/overlay", "kind": "overlay"},
                         {"id": "scoreboard", "name": "Scoreboard", "path": "/scoreboard", "kind": "overlay"},
                         {"id": "map-bans-bo1", "name": "Map bans Bo1", "path": "/map-bans?bo=1", "kind": "board", "backdrop": true},
                         {"id": "map-bans-bo3", "name": "Map bans Bo3", "path": "/map-bans?bo=3", "kind": "board", "backdrop": true}]});
        let mut map_bans = Map::new();
        for form in ["bo1", "bo3"] {
            map_bans.insert(form.into(), Value::Array(mapbans::steps(&cfg, form)));
        }
        map_bans.insert("team_a".into(), json!(mapbans::settings(&cfg).1));
        let played: Vec<Value> = get(&cfg, "maps")
            .as_array()
            .into_iter()
            .flatten()
            .take(5)
            .filter(|m| m.is_object())
            .map(|m| {
                json!({"name": if truthy(get(m, "name")) { m["name"].clone() } else { json!("") },
                       "winner": if truthy(get(m, "winner")) { m["winner"].clone() } else { json!("") },
                       "score": if get(m, "score").is_object() { m["score"].clone() } else { Value::Null }})
            })
            .collect();
        map_bans.insert("series".into(), Value::Array(played));
        map_bans.insert("current".into(), json!(int0(get(&cfg, "current_map")) + 1));
        let mut out = json!({"fields": fields, "series": series, "hud": hud, "map_bans": map_bans});
        if let Some(end) = end.filter(|_| self.mode() == "live") {
            out["game_end"] = end;
        }
        out
    }

    /// The GFX Engine's teams (names, short names, logos) and sponsors into the HUD.
    pub fn engine_apply_global(&self, g: &Value, fetch: &enginelink::Fetch) -> Result<String, String> {
        let mut changes = Map::new();
        let mut done: Vec<String> = Vec::new();
        let logos = self.dirs.logos();
        for side in game::SIDES {
            let t = g.get(side).filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
            let mut team = Map::new();
            if truthy(get(&t, "name")) {
                team.insert("name".into(), t["name"].clone());
            }
            if truthy(get(&t, "short")) {
                team.insert("tricode".into(), json!(py_str(&t["short"]).chars().take(5).collect::<String>()));
            }
            if truthy(get(&t, "logo_url")) {
                let label = [get(&t, "short"), get(&t, "name")].into_iter().find(|v| truthy(v)).map(py_str).unwrap_or_else(|| side.into());
                let r = fetch(&py_str(&t["logo_url"])).and_then(|blob| {
                    enginelink::save_logo_bytes(&logos, &format!("engine-{}", label), &blob).map_err(|e| enginelink::py_oserror(&e))
                });
                match r {
                    Ok(name) => {
                        team.insert("logo".into(), json!(format!("assets/logos/{}", name)));
                    }
                    Err(e) => self.log.warn(format!("Couldn't fetch the {} logo from the GFX Engine: {}", side, e)),
                }
            }
            let score = t.get("score").map(py_str).unwrap_or_default();
            if !score.is_empty() && score.chars().all(|c| c.is_ascii_digit()) {
                // (the series score: Global's is the one shown)
                if let Ok(n) = score.parse::<i64>() {
                    team.insert("wins".into(), json!(n));
                }
            }
            let players = t.get("players").and_then(Value::as_array);
            if let Some(ps) = players {
                if truthy(get(&t, "name")) {
                    self.core.lock().autosides.set_roster(&py_str(&t["name"]), ps); // (its in-game IDs put the team on its side)
                }
                // (its roster's headshots: the SCC 2027 Ace graphic's photo)
                let photos = self.engine_photos(ps, fetch);
                team.insert("photos".into(), Value::Array(photos));
            }
            if !team.is_empty() {
                let label = [team.get("name"), team.get("tricode")].into_iter().flatten().find(|v| truthy(v)).map(py_str).unwrap_or_else(|| "logo".into());
                done.push(format!("{}: {}", side, label));
                changes.insert(side.into(), Value::Object(team));
            }
        }
        // The series length: Global's is the one shown.
        let bo = match g.get("best_of") {
            Some(v) if truthy(v) => match v {
                Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.trunc() as i64)).unwrap_or(0),
                Value::String(t) => t.trim().parse::<i64>().unwrap_or(0),
                Value::Bool(b) => *b as i64,
                _ => 0,
            },
            _ => 0,
        };
        let cur_bo = {
            let b = self.config.key("best_of");
            if truthy(&b) {
                int0(&b)
            } else {
                3
            }
        };
        if [1, 3, 5, 7].contains(&bo) && bo != cur_bo {
            changes.insert("best_of".into(), json!(bo));
            done.push(format!("best of {}", bo));
        }
        // Its event and stage (the SCC 2027 look's top right strip).
        for key in ["event", "stage"] {
            if let Some(v) = g.get(key).filter(|v| v.is_string()) {
                if *v != self.config.key(key) {
                    changes.insert(key.into(), v.clone());
                }
            }
        }
        // Its tournament logo (the wide one where the engine has it).
        let tkey = if g.get("tournament_logo_wide_url").is_some() { "tournament_logo_wide_url" } else { "tournament_logo_url" };
        if g.get(tkey).is_some() {
            let turl = g.get(tkey).filter(|v| truthy(v)).map(py_str).unwrap_or_default();
            let have = self.config.key("tournament_logo");
            let have_s = if truthy(&have) { py_str(&have) } else { String::new() };
            let mut tlogo = String::new();
            let mut core_url = self.core.lock().tlogo_url.clone();
            if !turl.is_empty() && Some(&turl) == core_url.as_ref() && truthy(&have) {
                tlogo = py_str(&have);
            } else if !turl.is_empty() {
                let tag: String = crate::py::hex(&Sha1::digest(turl.as_bytes())).chars().take(6).collect();
                match fetch(&turl).and_then(|b| enginelink::save_logo_bytes(&logos, &format!("engine-tournament-{}", tag), &b).map_err(|e| enginelink::py_oserror(&e))) {
                    Ok(name) => {
                        tlogo = format!("assets/logos/{}", name);
                        core_url = Some(turl.clone());
                    }
                    Err(e) => {
                        self.log.warn(format!("Couldn't fetch the tournament logo from the GFX Engine: {}", e));
                        tlogo = have_s.clone();
                    }
                }
            }
            self.core.lock().tlogo_url = core_url;
            if tlogo != have_s {
                done.push(if tlogo.is_empty() { "no tournament logo".into() } else { "tournament logo".into() });
                changes.insert("tournament_logo".into(), json!(tlogo));
            }
        }
        // Its sponsors, in the HUD's sponsor rotation.
        let mut colour: Vec<String> = Vec::new();
        let log = self.log.clone();
        let lg = move |m: &str, level: &str| {
            log.log(m, level);
        };
        let (sponsors, secs) = enginelink::save_sponsors(g, fetch, &self.dirs.sponsors(), "sponsors/", Some(&lg), Some(&mut colour));
        if !sponsors.is_empty() {
            let n = sponsors.len();
            changes.insert("sponsors".into(), json!(sponsors));
            changes.insert("sponsor_colour".into(), json!(colour)); // (kept in their colours, not white)
            if truthy(&secs) {
                changes.insert("sponsor_seconds".into(), secs);
            }
            done.push(format!("{} sponsor{}", n, if n != 1 { "s" } else { "" }));
        }
        if changes.is_empty() {
            return Err("The engine's Global configuration has no team names, logos or sponsors yet".into());
        }
        self.config.update(&Value::Object(changes)).map_err(|e| e.to_string())?;
        self.refresh(false);
        Ok(done.join(", "))
    }

    /// [[in-game ID, "photos/<file>"], ...] for the roster players with a
    /// headshot, downloaded from the GFX Engine (each address once).
    pub fn engine_photos(&self, players: &[Value], fetch: &enginelink::Fetch) -> Vec<Value> {
        let photos = self.dirs.photos();
        let mut out = Vec::new();
        for p in players {
            if !p.is_object() {
                continue;
            }
            let ign_v = [p.get("ign"), p.get("name")].into_iter().flatten().find(|v| truthy(v)).cloned().unwrap_or(json!(""));
            let ign = py_str(&ign_v).trim().to_string();
            let src = p.get("photo_url").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
            if ign.is_empty() || src.is_empty() {
                continue;
            }
            let cached = self.core.lock().photo_files.get(&src).cloned();
            let name = match cached.filter(|n| photos.join(n).is_file()) {
                Some(n) => n,
                None => {
                    let tag: String = crate::py::hex(&Sha1::digest(src.as_bytes())).chars().take(6).collect();
                    let first = ign.split('#').next().unwrap_or("");
                    match fetch(&src).and_then(|b| enginelink::save_logo_bytes(&photos, &format!("engine-{}-{}", first, tag), &b).map_err(|e| enginelink::py_oserror(&e))) {
                        Ok(n) => {
                            self.core.lock().photo_files.insert(src.clone(), n.clone());
                            n
                        }
                        Err(e) => {
                            self.log.warn(format!("Couldn't fetch {}'s headshot from the GFX Engine: {}", ign, e));
                            continue;
                        }
                    }
                }
            };
            out.push(json!([ign, format!("photos/{}", name)]));
        }
        out
    }

    pub fn set_role(&self, role: Option<&str>) -> Result<(), String> {
        if !matches!(role, None | Some("gfx") | Some("observer")) {
            return Err(format!("Unknown client: {}", role.unwrap_or("None")));
        }
        let ow = self.overlay_window.lock().clone();
        if role.map(str::to_string) != self.role() {
            if let Some(o) = &ow {
                if o.is_open() {
                    o.close();
                }
            }
        }
        if let Some(o) = &ow {
            *o.url.lock() = None;
        }
        self.modes.lock().role = role.map(str::to_string);
        if let Some(r) = role {
            self.log.info(format!("{} started", if r == "gfx" { "GFX Controller" } else { "Observer Client" }));
        }
        Ok(())
    }

    /// The game poller (`run_poller`): the state made again four times a second.
    pub fn run_poller(self: &Arc<Self>) {
        while !self.is_stopped() {
            if self.role().as_deref() == Some("observer") {
                // the GFX PC has the match data, not this one
                self.stop_wait(1.0);
                continue;
            }
            let me = self.clone();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                me.refresh(true);
            }));
            if let Err(e) = r {
                let msg = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                self.log.error(format!("Update failed: {}", msg));
            }
            self.stop_wait(0.25);
        }
    }

    /// What Custom design reads: what the GFX Engine gets, with the teams' logos.
    pub fn builder_snapshot(&self) -> Value {
        let mut snap = self.engine_snapshot();
        let cfg = self.cfg();
        let mut series = snap.get("series").and_then(Value::as_object).cloned().unwrap_or_default();
        for side in game::SIDES {
            let team = if get(&cfg, side).is_object() {
                get(&cfg, side).clone()
            } else {
                get(get(&cfg, "match"), side).clone()
            };
            let or = |v: &Value, d: Value| if truthy(v) { v.clone() } else { d };
            let mut own = json!({"name": or(get(&team, "name"), json!("")),
                                 "short": or(get(&team, "tricode"), or(get(&team, "short"), json!(""))),
                                 "score": or(get(&team, "wins"), json!(0)), "color": or(get(&team, "color"), json!("")),
                                 "logo": or(get(&team, "logo"), json!(""))});
            if let Some(o) = series.get(side).and_then(Value::as_object) {
                for (k, v) in o {
                    if !(v.is_null() || v == "") {
                        own[k] = v.clone();
                    }
                }
            }
            series.insert(side.into(), own);
        }
        if !series.contains_key("best_of") {
            let b = get(get(&cfg, "match"), "best_of");
            let bo = if truthy(b) {
                b.clone()
            } else if truthy(get(&cfg, "best_of")) {
                cfg["best_of"].clone()
            } else {
                json!(3)
            };
            series.insert("best_of".into(), bo);
        }
        snap["series"] = Value::Object(series);
        for k in ["event", "stage"] {
            if snap.get(k).is_none() {
                snap[k] = if truthy(get(&cfg, k)) { cfg[k].clone() } else { json!("") };
            }
        }
        snap
    }

    pub fn stop(&self) {
        if let Some(w) = self.browser_watch.lock().take() {
            w.set(); // (browser control: stop watching its switch)
        }
        if let Some(b) = self.builder.lock().take() {
            b.stop();
        }
        self.riot.stop();
        if let Some(d) = self.select_demo.lock().take() {
            d.stop();
        }
        self.stopped.store(true, Ordering::SeqCst);
        {
            let _g = self.stop_wake.0.lock();
            self.stop_wake.1.notify_all();
        }
        self.changed(); // (the pages' streams see the app's stopping, and end)
        self.reader.stop();
        self.engine.stop();
        if let Some(s) = self.server.lock().take() {
            s.stop();
        }
    }

    pub fn app_info(&self) -> Value {
        let cfg = self.cfg();
        let (port, https_port) = match &*self.server.lock() {
            Some(s) => (json!(s.port), s.https_port.map(|p| json!(p)).unwrap_or(Value::Null)),
            None => (get(&cfg, "http_port").clone(), Value::Null),
        };
        let network = truthy(get(&cfg, "allow_network"));
        let lan = if network { Some(scc_core::util::lan_ip()) } else { None };
        let (riot_t, last_scan) = {
            let c = self.core.lock();
            (c.riot_at.max(c.riot_select_at), c.last_scan.clone())
        };
        let mut riot = self.riot.info();
        riot["received"] = if riot_t != 0.0 { json!(scc_valreader::np::round_nd(now() - riot_t, 1)) } else { Value::Null };
        let ow = self.overlay_window.lock().clone();
        let m = self.modes.lock();
        let (mode, role, speed) = (m.mode.clone(), m.role.clone(), m.demo_speed);
        drop(m);
        json!({"mode": mode, "role": role, "demo_speed": speed, "network": network, "port": port,
               "feed": self.feed.info(), "reader": self.reader.info(), "recorder": self.recorder.info(),
               "riot": riot, "update": self.updater.info(), "scan": last_scan,
               "overlay_window": ow.map(|o| o.info()).unwrap_or_else(|| json!({"available": false})),
               "lan_url": lan.map(|l| format!("http://{}:{}", l, py_str(&port))), "data_dir": self.dirs.data.to_string_lossy(),
               "https_port": https_port,
               // (Settings > Performance is open: the overlay pages measure their frames)
               "perf_watch": perf::watched()})
    }

    pub fn state_json(&self) -> Arc<Vec<u8>> {
        self.state_now().0
    }

    /// (the state as JSON, what it says): the second is the same while
    /// nothing the pages show has changed, so a stream only sends a state
    /// that's new. Made at most once every STATE_EVERY for all the pages.
    pub fn state_now(&self) -> (Arc<Vec<u8>>, StateSays) {
        let t = monotonic();
        let (updated_at, role, mode) = {
            let u = self.shown.lock().updated_at;
            let m = self.modes.lock();
            (u.to_bits(), m.role.clone(), m.mode.clone())
        };
        let key = (updated_at, role.clone(), mode.clone());
        if let Some((at, k, text, says)) = &*self.state_cache.lock() {
            if (0.0..STATE_EVERY).contains(&(t - at)) && *k == key {
                return (text.clone(), says.clone());
            }
        }
        let mut snap = self.snapshot();
        let o = snap.as_object_mut().unwrap();
        let mut aside = Map::new();
        for k in ["updated_at", "app"] {
            aside.insert(k.into(), o.shift_remove(k).unwrap_or(Value::Null));
        }
        let body = dumps(&snap);
        let aside_s = dumps(&Value::Object(aside));
        let text = if body.len() > 2 { format!("{}, {}", &body[..body.len() - 1], &aside_s[1..]) } else { aside_s };
        let says: StateSays = (Sha1::digest(body.as_bytes()).to_vec(), role, mode);
        let text = Arc::new(text.into_bytes());
        *self.state_cache.lock() = Some((t, key, text.clone(), says.clone()));
        (text, says)
    }

    /// The next look at the state sees the change (`_state_cache = None`).
    pub fn forget_state(&self) {
        *self.state_cache.lock() = None;
    }

    /// Something the pages show may have changed (the streams look).
    pub fn changed(&self) {
        self.changes.bump();
        self.engine.send_now();
    }

    /// Waits up to timeout for a change after number seen; returns the latest number.
    pub fn wait_change(&self, seen: u64, timeout: f64) -> u64 {
        if self.is_stopped() {
            return self.changes.version();
        }
        self.changes.wait_past(seen, Duration::from_secs_f64(timeout))
    }

    pub fn current_fields(&self) -> Map<String, Value> {
        self.shown.lock().fields.clone()
    }

    pub fn snapshot(&self) -> Value {
        let (state, fields, updated_at) = {
            let sh = self.shown.lock();
            (sh.state.clone(), sh.fields.clone(), sh.updated_at)
        };
        let cfg = self.cfg();
        let players = players_of(&state).to_vec();
        let mut snap = json!({"game": state, "fields": fields, "updated_at": updated_at, "config": cfg,
                              "output_dir": config::output_dir(&cfg, &self.dirs.data).to_string_lossy(), "app": self.app_info()});
        let cc = get(&cfg, "cams").clone();
        let publishers = self.cams.publishers(&players);
        let links = {
            let mut seats = self.cams.seats.lock();
            cam_links(get(&cc, "links"), &players, Some(&mut seats))
        };
        // Cams hidden in the control panel (not working): by Riot ID.
        let hidden: std::collections::HashSet<String> = get(&cc, "hidden").as_array().into_iter().flatten().map(|r| py_str(r).to_lowercase()).collect();
        let mark = |mut v: Vec<Value>| -> Vec<Value> {
            for c in v.iter_mut() {
                let h = hidden.contains(&s(get(c, "riot_id")).to_lowercase());
                c["hidden"] = json!(h);
            }
            v
        };
        snap["cams"] = json!({"publishers": mark(publishers), "links": mark(links)});
        let mut asel = self.agent_select.view(&players);
        asel["demo"] = json!(self.select_demo.lock().as_ref().map(|d| d.running()).unwrap_or(false));
        asel["agents"] = json!(game::AGENTS);
        if !truthy(get(&asel, "map")) {
            // (not read yet: the series' current map)
            let maps = get(&cfg, "maps").as_array().cloned().unwrap_or_default();
            let i = int0(get(&cfg, "current_map"));
            asel["map"] = if 0 <= i && (i as usize) < maps.len() {
                let n = get(&maps[i as usize], "name");
                if truthy(n) {
                    n.clone()
                } else {
                    json!("")
                }
            } else {
                json!("")
            };
        }
        snap["agent_select"] = asel;
        let (status, rl, rr) = {
            let c = self.core.lock();
            let count = |side: &str| c.autosides.global_igns.get(&norm(&s(get(get(&cfg, side), "name")))).map(Vec::len).unwrap_or(0);
            (c.autosides.status.clone(), count("left"), count("right"))
        };
        snap["auto_sides"] = json!({"on": cfg.get("auto_sides").map(truthy).unwrap_or(true), "status": status,
                                    "left": {"ign": AutoSides::typed(&cfg, "left"), "roster": rl},
                                    "right": {"ign": AutoSides::typed(&cfg, "right"), "roster": rr}});
        let (pool, team_a) = mapbans::settings(&cfg);
        snap["map_bans"] = json!({"maps": mapbans::ALL_MAPS, "vct_pool": mapbans::VCT_POOL, "pool": pool, "team_a": team_a,
                                  "bo1": mapbans::steps(&cfg, "bo1"), "bo3": mapbans::steps(&cfg, "bo3")});
        snap
    }

    /// Webcam messages (also from other PCs on the network). None: not a cam path.
    pub fn cam_post(&self, path: &str, body: &Value, client: Option<&str>) -> Option<Result<Value, String>> {
        if !["/api/cam/poll", "/api/cam/send", "/api/cam/list"].contains(&path) {
            return None;
        }
        Some((|| -> Result<Value, String> {
            match path {
                "/api/cam/poll" => {
                    let wait = scc_shared::cams::wait_secs(body.get("wait"), 20.0)?;
                    let id = s(get(body, "id"));
                    let mut result = self.cams.poll(&id, body.get("riot_id"), body.get("label"), wait)?;
                    if truthy(&result["riot_id"]) {
                        let players = players_of(&self.shown.lock().state).to_vec();
                        let player = self
                            .cams
                            .publishers(&players)
                            .into_iter()
                            .find(|p| Some(&p["id"]) == body.get("id"))
                            .map(|p| p["player"].clone())
                            .unwrap_or(Value::Null);
                        result["player"] = player;
                        let cfg = self.cfg();
                        if truthy(&result["player"]) {
                            let team = s(&result["player"]["team"]);
                            result["player"]["team_name"] = get(get(&cfg, &team), "name").clone();
                        }
                    }
                    Ok(result)
                }
                "/api/cam/send" => {
                    self.cams.send(&s(get(body, "to")), &s(get(body, "from")), body.get("data").unwrap_or(&Value::Null), client)?;
                    Ok(json!({"ok": true}))
                }
                "/api/cam/list" => {
                    // The cams connected now, for the GFX Engine's Camera Control Room.
                    let players = players_of(&self.shown.lock().state).to_vec();
                    let cfg = self.cfg();
                    let cams: Vec<Value> = self
                        .cams
                        .all_cams(&players)
                        .into_iter()
                        .map(|p| {
                            let who = if truthy(&p["player"]) { p["player"].clone() } else { json!({}) };
                            let team = match who.get("team").and_then(Value::as_str) {
                                Some(t @ ("left" | "right")) => get(&cfg, t).clone(),
                                _ => json!({}),
                            };
                            let tname = [get(&team, "tricode"), get(&team, "name")].into_iter().find(|v| truthy(v)).cloned().unwrap_or(json!(""));
                            let rid = s(&p["riot_id"]);
                            let first = rid.split('#').next().unwrap_or("").to_string();
                            let name = if truthy(get(&who, "name")) {
                                who["name"].clone()
                            } else if !first.is_empty() {
                                json!(first)
                            } else {
                                json!("No Riot ID yet")
                            };
                            json!({"id": p["id"], "label": p["label"], "riot_id": p["riot_id"], "team": tname, "name": name})
                        })
                        .collect();
                    Ok(json!({"game": "valorant", "cams": cams}))
                }
                _ => Err(String::new()),
            }
        })())
    }

    fn safe_name(filename: &Value, default: &str) -> String {
        let f = if truthy(filename) { py_str(filename) } else { default.to_string() };
        // (os.path.basename: after the last slash, either kind on Windows)
        let base = f.rsplit(['/', '\\']).next().unwrap_or("").to_string();
        base.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '_' }).collect()
    }

    fn ext_of(name: &str) -> String {
        // (os.path.splitext: a leading dot isn't an extension)
        let trimmed = name.trim_start_matches('.');
        match trimmed.rfind('.') {
            Some(i) => trimmed[i..].to_lowercase(),
            None => String::new(),
        }
    }

    pub fn save_logo(&self, side: &Value, filename: &Value, data_b64: &Value) -> Result<String, String> {
        let name = Self::safe_name(filename, "logo.png");
        if ![".png", ".jpg", ".jpeg", ".webp", ".svg"].contains(&Self::ext_of(&name).as_str()) {
            return Err("Logo must be a PNG, JPG, WEBP or SVG".into());
        }
        let dir = self.dirs.logos();
        std::fs::create_dir_all(&dir).map_err(|e| enginelink::py_oserror(&e))?;
        // (the file's made before the data's decoded, as the Python's open() then write())
        std::fs::write(dir.join(&name), b"").map_err(|e| enginelink::py_oserror(&e))?;
        let data = crate::py::b64decode(data_b64)?;
        std::fs::write(dir.join(&name), data).map_err(|e| enginelink::py_oserror(&e))?;
        let side_k = match side {
            Value::String(t) => t.clone(),
            other => py_str(other),
        };
        let mut ch = Map::new();
        ch.insert(side_k.clone(), json!({"logo": format!("assets/logos/{}", name)}));
        self.config.update(&Value::Object(ch)).map_err(|e| e.to_string())?;
        self.log.info(format!("Logo uploaded for the {} team: {}", side_k, name));
        Ok(format!("assets/logos/{}", name))
    }

    /// Store an uploaded sponsor logo; it joins the rotation when the
    /// sponsors are saved. Returns its path.
    pub fn save_sponsor(&self, filename: &Value, data_b64: &Value) -> Result<String, String> {
        let mut name = Self::safe_name(filename, "sponsor.png");
        let ext = Self::ext_of(&name);
        if ![".png", ".jpg", ".jpeg", ".webp", ".svg", ".gif"].contains(&ext.as_str()) {
            return Err("Sponsor logos must be PNG, JPG, WEBP, GIF or SVG".into());
        }
        let dir = self.dirs.sponsors();
        std::fs::create_dir_all(&dir).map_err(|e| enginelink::py_oserror(&e))?;
        let (base, ext) = {
            let trimmed_lead = name.len() - name.trim_start_matches('.').len();
            match name[trimmed_lead..].rfind('.') {
                Some(i) => (name[..trimmed_lead + i].to_string(), name[trimmed_lead + i..].to_string()),
                None => (name.clone(), String::new()),
            }
        };
        let mut n = 1;
        while dir.join(&name).exists() {
            // don't overwrite one in use
            n += 1;
            name = format!("{}-{}{}", base, n, ext);
        }
        // (the file's made before the data's decoded, as the Python's open() then write())
        std::fs::write(dir.join(&name), b"").map_err(|e| enginelink::py_oserror(&e))?;
        let data = crate::py::b64decode(data_b64)?;
        std::fs::write(dir.join(&name), data).map_err(|e| enginelink::py_oserror(&e))?;
        Ok(format!("sponsors/{}", name))
    }

    pub fn list_logos(&self) -> Vec<String> {
        let mut names = std::collections::BTreeSet::new();
        for folder in [self.dirs.bundled_logos(), self.dirs.logos()] {
            if let Ok(rd) = std::fs::read_dir(&folder) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().into_owned();
                    if !n.starts_with('.') {
                        names.insert(n);
                    }
                }
            }
        }
        names.into_iter().map(|n| format!("assets/logos/{}", n)).collect()
    }

    /// The series' maps edited by hand on the Control page.
    pub fn edit_maps(&self, maps: &Value, current_map: Option<&Value>) -> Result<(), String> {
        let Some(list) = maps.as_array() else { return Err("maps must be a list".into()) };
        let cfg = self.cfg();
        let changes = series::edit_maps(&cfg, list, current_map.filter(|v| !v.is_null()));
        self.config.update(&changes).map_err(|e| e.to_string())?;
        let shown: Vec<String> = changes["maps"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| {
                let name = if truthy(&m["name"]) { py_str(&m["name"]) } else { "?".into() };
                let score = if truthy(&m["score"]) { format!(" {}-{}", py_str(&m["score"]["left"]), py_str(&m["score"]["right"])) } else { String::new() };
                let manual = if truthy(get(m, "manual")) { " (by hand)" } else { "" };
                format!("{}{}{}", name, score, manual)
            })
            .collect();
        let j = shown.join(", ");
        self.log.info(format!("Maps edited on the Control page: {}", if j.is_empty() { "none".into() } else { j }));
        Ok(())
    }

    /// The teams change sides: their names, logos, colours and series wins,
    /// the maps they've won, timeouts, typed player names, who attacks first
    /// and Team A in the map bans.
    pub fn swap_sides(&self, engine: bool) {
        let mut core = self.core.lock();
        self.swap_sides_in(&mut core, engine);
    }

    pub(crate) fn swap_sides_in(&self, core: &mut Core, engine: bool) {
        let _hold = engine.then(|| self.engine.hold_for_swap());
        let cfg = self.cfg();
        let fl = |v: &Value| -> Value {
            match v.as_str().and_then(flip) {
                Some(f) => json!(f),
                None => {
                    if truthy(v) {
                        v.clone()
                    } else {
                        json!("")
                    }
                }
            }
        };
        let names = if truthy(get(&cfg, "player_names")) { get(&cfg, "player_names").clone() } else { json!({}) };
        let blank5 = json!(["", "", "", "", ""]);
        let maps: Vec<Value> = get(&cfg, "maps")
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| {
                let mut m2 = m.clone();
                let o = obj(&mut m2);
                o.insert("winner".into(), fl(m.get("winner").unwrap_or(&Value::Null)));
                if let Some(sc) = m.get("score").filter(|s| s.is_object()) {
                    o.insert("score".into(), json!({"left": sc.get("right"), "right": sc.get("left")}));
                }
                m2
            })
            .collect();
        let scanned: Vec<Value> = get(&cfg, "scanned_names")
            .as_array()
            .into_iter()
            .flatten()
            .filter(|q| q.is_object())
            .map(|q| {
                let mut q2 = q.clone();
                let t = q.get("team").cloned().unwrap_or(Value::Null);
                let nt = t.as_str().and_then(flip).map(|f| json!(f)).unwrap_or(t);
                obj(&mut q2).insert("team".into(), nt);
                q2
            })
            .collect();
        let tc = get(&cfg, "timeout_call").as_str().and_then(flip).unwrap_or("");
        let af = get(&cfg, "attack_first").as_str().and_then(flip).unwrap_or("right");
        let ta = get(get(&cfg, "map_bans"), "team_a").as_str().and_then(flip).unwrap_or("right");
        let pn = |side: &str| names.get(side).filter(|v| truthy(v)).cloned().unwrap_or(blank5.clone());
        let change = json!({
            "left": cfg["right"], "right": cfg["left"],
            "maps": maps,
            "timeouts": {"left": cfg["timeouts"]["right"], "right": cfg["timeouts"]["left"]},
            "timeout_call": tc,
            "player_names": {"left": pn("right"), "right": pn("left")},
            "scanned_names": scanned,
            "attack_first": af,
            "map_bans": {"team_a": ta}});
        self.update(change);
        if !core.timeouts.team.is_empty() {
            // (a timeout running: still the same team's)
            core.timeouts.team = flip(&core.timeouts.team).unwrap_or("").to_string();
        }
        if !core.auto_timeout.is_empty() {
            core.auto_timeout = flip(&core.auto_timeout).unwrap_or("").to_string();
        }
        self.log.info(format!("Sides swapped: {} on the left", team_name_or(&cfg, "right", "right team")));
        if engine {
            // (connected: the GFX Engine's Global teams swap too, as the HUD follows them)
            self.engine.swap_global();
        }
    }

    pub fn host(&self) -> String {
        let cfg = self.cfg();
        if remoteaccess::wants_network() || truthy(get(&cfg, "allow_network")) {
            "0.0.0.0".into()
        } else {
            s(get(&cfg, "http_host"))
        }
    }

    /// One zip to send in after a show: the frames the reader saved by
    /// itself, the frames saved with Save frame, the logs, and what the HUD
    /// has now (no config: it can hold cam links). Saved in frames/.
    pub fn problem_report(&self) -> Result<PathBuf, String> {
        use std::io::Write;
        let folder = self.dirs.data.join("frames");
        std::fs::create_dir_all(&folder).map_err(|e| enginelink::py_oserror(&e))?;
        let path = folder.join(scc_core::util::strftime("problem-report-%Y%m%d-%H%M%S.zip"));
        let mut files: Vec<PathBuf> = Vec::new();
        fn walk(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            let (mut subdirs, mut plain) = (vec![], vec![]);
            for e in entries {
                if e.path().is_dir() {
                    subdirs.push(e.path());
                } else {
                    plain.push(e.path());
                }
            }
            out.extend(plain);
            for d in subdirs {
                walk(&d, out);
            }
        }
        walk(&folder, &mut files);
        let state = self.shown.lock().state.clone();
        let cfg = self.cfg();
        // (taken first: the reader isn't asked while `core` is held)
        let (riot_roster, select_owner, names_seen) = {
            let c = self.core.lock();
            let owner: Map<String, Value> = c.sel.owner.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
            let seen: Map<String, Value> = c.rosters.names.iter().map(|(k, v)| (k.clone(), json!(v.iter().collect::<Vec<_>>()))).collect();
            (c.riot_roster.clone(), owner, seen)
        };
        let m = self.modes.lock();
        let (mode, role) = (m.mode.clone(), m.role.clone());
        drop(m);
        let teams: Map<String, Value> = game::SIDES.iter().map(|sd| (sd.to_string(), get(get(&cfg, sd), "name").clone())).collect();
        let now_doc = json!({
            "version": scc_core::VERSION, "mode": mode, "role": role, "state": state,
            "agent_select": self.agent_select.view(&[]), "agent_select_source": self.agent_select.source(),
            "attack_first": get(&cfg, "attack_first"), "team_size": get(&cfg, "team_size"),
            "current_map": get(&cfg, "current_map"), "maps": get(&cfg, "maps"),
            "teams": teams, "riot": self.riot.info(), "riot_roster": riot_roster, "select_owner": select_owner,
            "names_seen": names_seen, "reader": self.reader.info(), "feed": self.feed.info()});
        let lines: Vec<String> = self
            .log
            .since(0)
            .iter()
            .map(|e| format!("[{}] {:5} {}", s(&e["time"]), s(&e["level"]).to_uppercase(), s(&e["message"])))
            .collect();
        let r = (|| -> std::io::Result<()> {
            let f = std::fs::File::create(&path)?;
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            for full in files {
                let name = full.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if name.starts_with("problem-report-") {
                    continue;
                }
                let rel = full.strip_prefix(&folder).unwrap_or(&full).to_string_lossy().replace('\\', "/");
                let Ok(data) = std::fs::read(&full) else { continue };
                z.start_file(rel, opts)?;
                z.write_all(&data)?;
            }
            z.start_file("state-now.json", opts)?;
            z.write_all(scc_core::pyjson::dumps_indent(&now_doc, 1).as_bytes())?;
            z.start_file("log-recent.txt", opts)?;
            z.write_all(lines.join("\n").as_bytes())?;
            z.finish()?;
            Ok(())
        })();
        r.map_err(|e| enginelink::py_oserror(&e))?;
        self.log.info(format!("Problem report saved: {}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
        Ok(path)
    }

    pub fn open_folder(&self, which: &Value) -> Result<(), String> {
        let data = &self.dirs.data;
        let path = match which.as_str() {
            Some("output") => config::output_dir(&self.cfg(), data),
            Some("logos") => self.dirs.logos(),
            Some("app") => data.clone(),
            Some("sponsors") => self.dirs.sponsors(),
            Some("frames") => data.join("frames"),
            Some("recordings") => data.join("recordings"),
            _ => return Err(match which { Value::String(t) => crate::py::repr_str(t), other => py_str(other) }),
        };
        std::fs::create_dir_all(&path).map_err(|e| enginelink::py_oserror(&e))?;
        open_path(&path)
    }

    /// `config.update(change)`, a failure to save logged (the Python raised
    /// OSError there, which the handlers turned into a 400).
    pub fn update(&self, change: Value) {
        if let Err(e) = self.config.update(&change) {
            self.log.error(format!("Couldn't save the settings: {}", e));
        }
    }
}

/// `os.startfile(path)` / `subprocess.Popen(["xdg-open", path])` (its
/// error as Python's OSError says it).
pub fn open_path(path: &std::path::Path) -> Result<(), String> {
    #[cfg(windows)]
    let (prog, r) = ("explorer", std::process::Command::new("explorer").arg(path).spawn());
    #[cfg(target_os = "macos")]
    let (prog, r) = ("open", std::process::Command::new("open").arg(path).spawn());
    #[cfg(all(unix, not(target_os = "macos")))]
    let (prog, r) = (
        "xdg-open",
        std::process::Command::new("xdg-open").arg(path).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn(),
    );
    match r {
        Ok(_) => Ok(()),
        Err(e) if cfg!(not(windows)) && e.kind() == std::io::ErrorKind::NotFound => Err(format!("[Errno 2] No such file or directory: '{}'", prog)),
        Err(e) if cfg!(not(windows)) => Err(enginelink::py_oserror(&e)),
        Err(_) => Ok(()),
    }
}
