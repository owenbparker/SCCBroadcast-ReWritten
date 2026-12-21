//! Port of apps/gfxengine/gfxengine/app.py's `Engine`: the workspace, what's
//! on air, the data sources, Global, teams, tournaments, the game HUDs'
//! data, and the state the pages are sent. (The request handler and the web
//! server are [`crate::server`].)

use crate::adobefonts;
use crate::assets::Assets;
use crate::config::Settings;
use crate::data::Sources;
use crate::discover::{self, Beacon};
use crate::error::{key, val, Error, R};
use crate::gameflow::GameFlow;
use crate::globalcfg;
use crate::live::Live;
use crate::mapbans;
use crate::matchstats::{self, MatchStore};
use crate::media::{Jobs, LoopBaker};
use crate::project::{blank_comp, blank_layer, new_id, Workspace};
use crate::py::{self, g, list};
use crate::stats::{self, Stats};
use crate::sysfonts::SystemFonts;
use crate::teams::{self, Teams};
use crate::tournaments;
use crate::workspaces::Workspaces;
use crate::{matchup, results, schedule, standings, tournament};
use parking_lot::{Condvar, Mutex, RwLock};
use scc_core::pyjson;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

pub use scc_shared::enginelink::PROTOCOL as LINK_PROTOCOL;

/// How long a HUD keeps its place on the engine after it last sent.
pub const FEED_HOLD: f64 = 12.0;
/// (a HUD sends at least every 4 s: one quiet this long has stopped)
pub const FEED_QUIET: f64 = 6.0;
/// The game HUDs a Composer graphic can be added to: game -> the HUD's name.
pub const HUD_LOOK_GAMES: [(&str, &str); 1] = [("rl", "Rocket League HUD")];
pub const EAFC_FEED: &str = "EA FC HUD";
pub const KEY_NEEDED: &str = "This engine needs its pairing code (on the engine's PC: Outputs > Network)";

pub fn hud_look_name(game: &str) -> Option<&'static str> {
    HUD_LOOK_GAMES.iter().find(|(gm, _)| *gm == game).map(|(_, n)| *n)
}

pub fn is_local(ip: &str) -> bool {
    matches!(ip, "127.0.0.1" | "::1" | "::ffff:127.0.0.1")
}

/// A fresh 6-digit pairing code.
pub fn new_key() -> String {
    use rand::Rng;
    format!("{:06}", rand::rng().random_range(0..1_000_000))
}

fn origin_host(origin: &str) -> String {
    // urlparse(origin).hostname
    let rest = origin.split_once("://").map(|x| x.1).unwrap_or("");
    let netloc = rest.split(['/', '?', '#']).next().unwrap_or("");
    let netloc = netloc.rsplit_once('@').map(|x| x.1).unwrap_or(netloc);
    if let Some(stripped) = netloc.strip_prefix('[') {
        return stripped.split(']').next().unwrap_or("").to_lowercase();
    }
    netloc.split(':').next().unwrap_or("").to_lowercase()
}

/// A page served by this PC (any of its apps' ports) or by this engine.
pub fn own_origin(origin: &str, host: &str) -> bool {
    let o = origin_host(origin);
    if o.is_empty() {
        return false;
    }
    if ["localhost", "127.0.0.1", "::1"].contains(&o.as_str()) {
        return true;
    }
    if !host.is_empty() {
        let h = if host.starts_with('[') {
            host[1..host.find(']').unwrap_or(host.len())].to_string()
        } else {
            host.rsplit_once(':').map(|x| x.0).unwrap_or(host).to_string()
        };
        if o == h.to_lowercase() {
            return true;
        }
    }
    discover::own_addresses().contains(&o)
}

fn lan_origin(origin: &str) -> bool {
    let o = origin_host(origin);
    match o.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => scc_shared::netpeers::is_private_v4(v4),
        Ok(std::net::IpAddr::V6(v6)) => {
            let s = v6.segments();
            v6.is_loopback() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80 || v6.is_unspecified()
        }
        Err(_) => o.ends_with(".local") || !o.contains('.'),
    }
}

/// Whether a request that changes something may: None if it may, else why not.
pub fn key_check(client_ip: &str, origin: Option<&str>, host: Option<&str>, given: &str, key_: &str, require: bool) -> Option<&'static str> {
    if !key_.is_empty() && !given.is_empty() && constant_eq(given.trim().as_bytes(), key_.as_bytes()) {
        return None;
    }
    let origin = origin.unwrap_or("");
    let host = host.unwrap_or("");
    if is_local(client_ip) {
        if origin.is_empty() || own_origin(origin, host) {
            return None;
        }
        return Some(KEY_NEEDED);
    }
    if !require {
        if !origin.is_empty() && origin != "null" && !own_origin(origin, host) && !lan_origin(origin) {
            return Some(KEY_NEEDED);
        }
        return None;
    }
    Some(KEY_NEEDED)
}

pub fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// What's open: the workspace and everything made from it.
pub struct Open {
    pub id: String,
    pub ws: Arc<Workspace>,
    pub live: Arc<Live>,
    pub assets: Arc<Assets>,
    pub sources: Arc<Sources>,
    pub stats: Arc<Stats>,
    pub gameflow: Arc<GameFlow>,
}

pub type Part = Arc<str>;

/// data_snapshot's tables made from Global and the teams alone, with what
/// they were made from (held, so the pointers compared stay unique).
struct GlobalTables {
    gl: Arc<Value>,
    teams: Arc<Vec<Value>>,
    live_game: String,
    global: Vec<Vec<String>>,
    sponsors: Value,
    colours: Value,
    tournament: Value,
    teams_table: Value,
    schedule: Value,
    standings: Value,
    desk: Value,
}

struct Parts {
    version: u64,
    at: Instant,
    parts: Arc<Vec<(&'static str, Part)>>,
}

struct ProjectCache {
    project: Option<Arc<Value>>,
    global: Option<Arc<Value>>,
    tournaments: Option<Arc<Value>>,
}

/// (the workspace's fonts and their revision, when read, the list)
type FontsCache = (Option<(usize, u64)>, Instant, Arc<Value>);

pub struct Engine {
    pub me: Weak<Engine>,
    pub settings: Settings,
    pub workspaces: Workspaces,
    pub library_dir: PathBuf,
    pub data_dir: PathBuf,
    pub teams: Teams,
    pub adobe_kit: adobefonts::Kit,
    pub system_fonts: Arc<SystemFonts>,
    pub jobs: Arc<Jobs>,
    pub matches: MatchStore,
    /// Which games not to save, and the last End of stream (gamelog.rs).
    pub gamelog: crate::gamelog::State,
    /// One change to the saves at a time (two HUDs, or a HUD and a click).
    pub gamelog_lock: Mutex<()>,
    /// A series score clicked or sent up that no saved game has yet: (when, side).
    pub score_up: Mutex<(f64, &'static str)>,
    pub updater: scc_shared::updater::Updater,
    pub server: Mutex<Option<Arc<crate::server::Server>>>,
    pub assets_rev: AtomicU64,
    version: Mutex<u64>,
    cond: Condvar,
    /// Data sent by game HUDs ("League HUD" -> its fields), kept while the engine runs.
    pub feeds: Mutex<Map<String, Value>>,
    pub feeds_rev: AtomicU64,
    run_of_show: Mutex<(f64, Value)>,
    pub id: String,
    turned_away: Mutex<HashMap<(String, String), f64>>,
    open: RwLock<Option<Arc<Open>>>,
    open_lock: Mutex<()>,
    parts_lock: Mutex<Option<Parts>>,
    json_memo: Mutex<HashMap<&'static str, (usize, Part)>>,
    pcache: Mutex<ProjectCache>,
    fonts_cache: Mutex<FontsCache>,
    ffmpeg_cache: Mutex<Option<(Instant, bool)>>,
    pub loops: Arc<LoopBaker>,
    loop_wanted: Mutex<Option<(String, String, String)>>,
    gtables: Mutex<Option<Arc<GlobalTables>>>,
    pub beacon: Mutex<Option<Arc<Beacon>>>,
    stats_failed: AtomicBool,
    stopped: AtomicBool,
}

/// Where an Engine keeps things (the Python constructor's arguments).
pub struct Paths {
    pub settings: PathBuf,
    pub data_dir: PathBuf,
    pub workspaces_dir: PathBuf,
    pub starter: Option<PathBuf>,
    pub library_dir: PathBuf,
    pub legacy_dir: Option<PathBuf>,
}

impl Paths {
    /// The usual places (data/gfxengine, the resource folder's starter/).
    pub fn usual() -> Paths {
        Paths {
            settings: crate::config::settings_path(),
            data_dir: crate::config::data_dir(),
            workspaces_dir: crate::config::workspaces_dir(),
            starter: Some(crate::config::starter_dir()),
            library_dir: crate::config::library_dir(),
            legacy_dir: Some(crate::config::legacy_workspace_dir()),
        }
    }
}

impl Engine {
    pub fn new(paths: Paths) -> R<Arc<Engine>> {
        let settings = Settings::open(paths.settings.clone());
        let workspaces = Workspaces::new(paths.workspaces_dir.clone(), paths.starter.clone(), paths.legacy_dir.clone());
        let library_dir = paths.library_dir.clone();
        let teams = Teams::open(&library_dir, true);
        let adobe_kit = adobefonts::Kit::new(Some(&library_dir));
        let system_fonts = crate::sysfonts::shared(Some(&library_dir));
        {
            let sf = system_fonts.clone();
            std::thread::Builder::new().name("gfx-sysfonts".into()).spawn(move || {
                sf.fonts();
            })?; // (read once, in the background)
        }
        let jobs = Jobs::new();
        let matches = MatchStore::open(paths.data_dir.join("match-stats"));
        let updater = scc_shared::updater::Updater::new(paths.data_dir.clone(), Some(crate::log()));
        if !py::truthy(&settings.key("network_key")) {
            settings.update_pairs(&[("network_key", json!(new_key()))])?;
        }
        let host = crate::util::hostname();
        if !py::truthy(&settings.key("engine_id")) || settings.key("engine_id") == Value::Null || settings.key("engine_id_pc") != host.as_str() {
            let id: String = uuid::Uuid::new_v4().simple().to_string()[..16].to_string();
            settings.update_pairs(&[("engine_id", json!(id)), ("engine_id_pc", json!(host))])?;
        }
        let id = py::pystr(&settings.key("engine_id"));
        let loops = LoopBaker::new(paths.data_dir.join("cache").join("loops"));
        let engine = Arc::new_cyclic(|me: &Weak<Engine>| Engine {
            me: me.clone(),
            settings,
            workspaces,
            library_dir,
            data_dir: paths.data_dir.clone(),
            teams,
            adobe_kit,
            system_fonts,
            jobs,
            matches,
            gamelog: crate::gamelog::State::open(paths.data_dir.join("match-stats-state.json")),
            gamelog_lock: Mutex::new(()),
            score_up: Mutex::new((0.0, "")),
            updater,
            server: Mutex::new(None),
            assets_rev: AtomicU64::new(0),
            version: Mutex::new(0),
            cond: Condvar::new(),
            feeds: Mutex::new(Map::new()),
            feeds_rev: AtomicU64::new(0),
            run_of_show: Mutex::new((0.0, json!([["Field", "Value"]]))),
            id,
            turned_away: Mutex::new(HashMap::new()),
            open: RwLock::new(None),
            open_lock: Mutex::new(()),
            parts_lock: Mutex::new(None),
            json_memo: Mutex::new(HashMap::new()),
            pcache: Mutex::new(ProjectCache { project: None, global: None, tournaments: None }),
            fonts_cache: Mutex::new((None, Instant::now(), Arc::new(json!([])))),
            ffmpeg_cache: Mutex::new(None),
            loops,
            loop_wanted: Mutex::new(None),
            gtables: Mutex::new(None),
            beacon: Mutex::new(None),
            stats_failed: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
        });
        {
            let w = engine.me.clone();
            std::thread::Builder::new().name("gfx-trim-photos".into()).spawn(move || {
                if let Some(e) = w.upgrade() {
                    e.trim_photos();
                }
            })?;
        }
        {
            let w = engine.me.clone();
            engine.jobs.on_change(move || {
                if let Some(e) = w.upgrade() {
                    e.changed();
                    e.job_changed();
                }
            });
        }
        let mut wid = py::str_or_blank(&engine.settings.key("workspace"));
        if engine.workspaces.path(&wid).is_none() {
            let listed = engine.workspaces.list();
            wid = match listed.first() {
                Some(w) => py::pystr(g(w, "id")),
                None => engine.workspaces.create("SCC Broadcast", "scc")?,
            };
        }
        engine.open(&wid)?;
        let w = engine.me.clone();
        let beacon = Beacon::start(Arc::new(move || match w.upgrade() {
            Some(e) => e.beacon_info(),
            None => json!({}),
        }));
        *engine.beacon.lock() = Some(beacon);
        let w = engine.me.clone();
        std::thread::Builder::new().name("gfx-watch-stats".into()).spawn(move || Engine::watch_stats(w))?;
        Ok(engine)
    }

    /// The stats go from LIVE to FINAL when the HUD stops sending: tell the pages.
    fn watch_stats(w: Weak<Engine>) {
        let mut was: Option<bool> = None;
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let Some(e) = w.upgrade() else { return };
            if e.stopped.load(Ordering::SeqCst) {
                return;
            }
            let now = e.cur().stats.live();
            if was.is_some_and(|w| w != now) {
                e.feeds_rev.fetch_add(1, Ordering::SeqCst);
                e.changed();
            }
            was = Some(now);
        }
    }

    /// What's open now.
    pub fn cur(&self) -> Arc<Open> {
        self.open.read().clone().expect("a workspace is open")
    }

    pub fn ws(&self) -> Arc<Workspace> {
        self.cur().ws.clone()
    }

    pub fn workspace_id(&self) -> String {
        self.cur().id.clone()
    }

    /// Opens a workspace: its graphics go on the control panel and the outputs.
    pub fn open(&self, wid: &str) -> R<()> {
        let folder = self.workspaces.path(wid).ok_or_else(|| key("No such workspace"))?;
        let (updated, name, sources) = {
            let _l = self.open_lock.lock();
            let old = self.open.read().clone();
            let ws = Workspace::open(&folder, None);
            let updated = crate::pack::upgrade(&ws, self.workspaces.starter.as_deref());
            let live = Arc::new(Live::new(ws.clone(), None));
            let assets = Assets::new(ws.clone(), self.jobs.clone(), Some(self.library_dir.clone()));
            let sources = Sources::new(ws.clone());
            for f in [0, 1, 2] {
                let w = self.me.clone();
                let cb = move || {
                    if let Some(e) = w.upgrade() {
                        e.changed();
                    }
                };
                match f {
                    0 => ws.on_change(cb),
                    1 => live.on_change(cb),
                    _ => sources.on_change(cb),
                }
            }
            let stats = Arc::new(Stats::open(&folder));
            let gameflow = Arc::new(GameFlow::open(&folder));
            let o = Arc::new(Open { id: wid.to_string(), ws: ws.clone(), live, assets, sources: sources.clone(), stats, gameflow });
            *self.open.write() = Some(o);
            if let Some(old) = old {
                old.sources.stop();
                old.ws.close();
            }
            if self.settings.key("workspace") != wid {
                self.settings.update_pairs(&[("workspace", json!(wid))])?;
            }
            self.ensure_tournaments();
            (updated, ws.name(), sources)
        };
        self.assets_rev.fetch_add(1, Ordering::SeqCst);
        std::thread::Builder::new().name("gfx-sources-refresh".into()).spawn(move || sources.refresh(None)).ok();
        crate::log().info(format!("Opened the workspace {}", name));
        if !updated.is_empty() {
            crate::log().info(format!("Updated the SCC graphics: {}", updated.join(", ")));
        }
        self.changed();
        Ok(())
    }

    pub fn beacon_info(&self) -> Value {
        let s = self.settings.get();
        json!({"name": self.name(), "port": s["http_port"], "network": s["allow_network"], "version": self.updater.current,
               "address": py::or_str(g(&s, "network_address")), "id": self.id})
    }

    pub fn name(&self) -> String {
        let n = self.settings.key("name");
        if py::truthy(&n) {
            py::pystr(&n)
        } else {
            crate::util::hostname()
        }
    }

    fn job_changed(&self) {
        if self.jobs.list().iter().any(|j| g(j, "status") != "running") {
            self.assets_rev.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub fn changed(&self) {
        let mut v = self.version.lock();
        *v += 1;
        self.cond.notify_all();
    }

    pub fn version(&self) -> u64 {
        *self.version.lock()
    }

    /// Waits for a change (or, given the version last seen, returns at once if it's already changed).
    pub fn wait(&self, timeout: Duration, version: Option<u64>) {
        let mut v = self.version.lock();
        if version.is_none() || Some(*v) == version {
            self.cond.wait_for(&mut v, timeout);
        }
    }

    fn project_cache(&self) -> (Arc<Value>, Arc<Value>) {
        let project = self.ws().snapshot();
        let mut c = self.pcache.lock();
        if !c.project.as_ref().is_some_and(|p| Arc::ptr_eq(p, &project)) {
            *c = ProjectCache { project: Some(project.clone()), global: None, tournaments: None };
        }
        if c.global.is_none() {
            c.global = Some(Arc::new(globalcfg::clean(g(&project, "global"))));
        }
        (project, c.global.clone().unwrap())
    }

    /// Global, cleaned, worked out once per project change (read only).
    pub fn clean_global(&self) -> Arc<Value> {
        self.project_cache().1
    }

    pub fn global_config(&self) -> Value {
        (*self.clean_global()).clone()
    }

    fn tournaments_part(&self) -> Arc<Value> {
        let (project, gl) = self.project_cache();
        let mut c = self.pcache.lock();
        if !c.project.as_ref().is_some_and(|p| Arc::ptr_eq(p, &project)) {
            drop(c);
            return Arc::new(tournaments::summary(&tournaments::clean(g(&project, "tournaments"), &gl)));
        }
        if c.tournaments.is_none() {
            c.tournaments = Some(Arc::new(tournaments::summary(&tournaments::clean(g(&project, "tournaments"), &gl))));
        }
        c.tournaments.clone().unwrap()
    }

    /// Global as the game HUDs take it: with each side's roster, overlay name and secondary colour.
    pub fn hud_global(&self) -> Value {
        let mut gl = self.global_config();
        for side in ["left", "right"] {
            let team = self.teams.find(&py::str_or_blank(&gl[side]["name"]), &py::str_or_blank(&gl[side]["game"])).unwrap_or_else(|| json!({}));
            let players: Vec<Value> = list(g(&team, "players"))
                .iter()
                .map(|p| {
                    json!({"name": p.get("name").cloned().unwrap_or(json!("")), "ign": p.get("ign").cloned().unwrap_or(json!("")),
                           "photo": p.get("photo").cloned().unwrap_or(json!(""))})
                })
                .collect();
            gl[side]["players"] = Value::Array(players);
            gl[side]["overlay"] = if py::truthy(g(&team, "overlay")) { team["overlay"].clone() } else { gl[side]["name"].clone() };
            gl[side]["color2"] = if py::truthy(g(&team, "color2")) { team["color2"].clone() } else { gl[side]["color"].clone() };
        }
        gl
    }

    /// The game of the game HUD that sent last ("" if none is connected).
    pub fn live_game(&self) -> String {
        let feeds = self.feeds.lock();
        let mut best: Option<&Value> = None;
        for f in feeds.values() {
            if !py::truthy(g(f, "game")) {
                continue;
            }
            if best.map_or(true, |b| py::f64_of(g(f, "at")) > py::f64_of(g(b, "at"))) {
                best = Some(f);
            }
        }
        best.map(|f| py::pystr(g(f, "game"))).unwrap_or_default()
    }

    fn find(&self) -> impl Fn(&str, &str) -> Option<Value> + '_ {
        move |n: &str, gm: &str| self.teams.find(n, gm)
    }

    /// The tables graphics read: the data sources, "Global", and what game HUDs send.
    pub fn data_snapshot(&self) -> Value {
        let cur = self.cur();
        let mut snap = cur.sources.snapshot();
        let gl_arc = self.clean_global();
        let gl: &Value = &gl_arc;
        // The tables below take Global as cleaned already (the Python cleans
        // it again in each; clean is idempotent, checked here in debug builds).
        debug_assert!(globalcfg::clean(gl) == *gl, "globalcfg::clean is not idempotent");
        let live_game = self.live_game();
        let find = self.find();
        let find1 = |n: &str| self.teams.find(n, "");
        let project = cur.ws.snapshot();
        let mut tables = std::mem::take(snap["tables"].as_object_mut().unwrap());
        // The tables made from Global and the teams alone, kept while
        // neither changes (a HUD sending 10 times a second changes neither).
        let gt = {
            let mut c = self.gtables.lock();
            let teams_now = self.teams.shared();
            match c.as_ref() {
                Some(t) if Arc::ptr_eq(&t.gl, &gl_arc) && Arc::ptr_eq(&t.teams, &teams_now) && t.live_game == live_game => t.clone(),
                _ => {
                    let t = Arc::new(GlobalTables {
                        global: globalcfg::rows_clean(gl, &live_game, Some(&find)),
                        sponsors: py::rows(globalcfg::sponsor_rows_clean(gl)),
                        colours: py::rows(globalcfg::team_colour_rows_clean(gl)),
                        tournament: py::rows(tournament::rows_clean(&gl["tournament"], Some(&find1))),
                        teams_table: py::rows(self.teams.rows()),
                        schedule: py::rows(schedule::rows_clean(&gl["schedule"], Some(&find1))),
                        standings: py::rows(standings::rows_clean(&gl["standings"], Some(&find1), &py::str_or_blank(&gl["event"]))),
                        desk: py::rows(globalcfg::desk_rows_clean(gl.clone(), &find, &live_game)),
                        gl: gl_arc.clone(),
                        teams: teams_now,
                        live_game: live_game.clone(),
                    });
                    *c = Some(t.clone());
                    t
                }
            }
        };
        let mut global_rows = gt.global.clone();
        self.colour_global_loop(&global_rows);
        global_rows.push(vec!["Tournament name".into(), tournaments::active_name(g(&project, "tournaments"))]);
        tables.insert("Global".into(), py::rows(global_rows));
        tables.insert("Sponsors".into(), gt.sponsors.clone());
        tables.insert("Team colours".into(), gt.colours.clone());
        let s = |side: &str, k: &str| py::str_or_blank(&gl[side][k]);
        let mut names = Map::new();
        for side in ["left", "right"] {
            names.insert(side.into(), gl[side]["name"].clone());
        }
        let lookup = |side: &str, name: &str| {
            let team = self.teams.find(&s(side, "name"), &s(side, "game")).unwrap_or(Value::Null);
            teams::player_named(&team, name)
        };
        let saved = self.matches.all();
        let from = &gl["stats_from"];
        let pick = py::str_or_blank(&gl["player_stats"]);
        // Which game the averages and results are of: the one being played.
        let last_game = cur.stats.with(|d| d.map(|d| py::or_str(g(d, "game"))).unwrap_or_default());
        let game_now = crate::averages::game_now(gl, &live_game, &last_game);
        let live_rows = cur.stats.rows(&names, &pick, Some(&lookup), &gl["pictures"]);
        // Team Stats and Player Stats: this game's, or the last maps' or series' averages.
        let page_rows = |page: &str| {
            if from[page]["src"] == "recent" {
                let teams = [&s("left", "name") as &str, &s("right", "name")].map(String::from);
                crate::averages::rows(&saved, &game_now, &from[page], [&teams[0], &teams[1]], &names, &pick, Some(&lookup), &gl["pictures"])
            } else {
                live_rows.clone()
            }
        };
        let stats_rows = crate::averages::merge(page_rows("team"), page_rows("player"));
        self.stats_failed.store(false, Ordering::Relaxed);
        tables.insert("Stats".into(), py::rows(stats_rows.clone()));
        tables.insert("Tournament".into(), gt.tournament.clone());
        tables.insert("Teams".into(), gt.teams_table.clone());
        tables.insert("Schedule".into(), gt.schedule.clone());
        tables.insert("Standings".into(), gt.standings.clone());
        tables.insert("Desk".into(), gt.desk.clone());
        let side = py::str_or_blank(&gl["roster"]);
        let stats_names: HashMap<String, String> =
            live_rows.iter().skip(1).filter(|r| r.len() >= 2).map(|r| (r[0].clone(), r[1].clone())).collect();
        let names_of = |sd: &str| -> Vec<String> {
            (1..=5).map(|i| stats_names.get(&format!("{} player {}", py::title(sd), i)).cloned().unwrap_or_default()).collect()
        };
        let (opp, name, game);
        if side == "team" {
            let pick = &gl["roster_team"];
            let (pn, pg) = (py::str_or_blank(g(pick, "name")), py::str_or_blank(g(pick, "game")));
            let team = self.teams.find(&pn, &pg).unwrap_or_else(|| json!({"name": pn, "game": pg}));
            let tname = py::str_or_blank(g(&team, "name"));
            let playing = ["left", "right"].into_iter().find(|sd| s(sd, "name").to_lowercase() == tname.to_lowercase()).unwrap_or("");
            let nm = if playing.is_empty() { None } else { Some(names_of(playing)) };
            tables.insert(
                "Roster".into(),
                py::rows(teams::roster_rows(Some(&team), if playing.is_empty() { "team" } else { playing }, nm.as_deref(), 5)),
            );
            opp = if playing == "right" { "left" } else { "right" };
            name = tname;
            game = py::str_or_blank(g(&team, "game"));
        } else {
            let team = self.teams.find(&s(&side, "name"), &s(&side, "game"));
            let nm = names_of(&side);
            tables.insert("Roster".into(), py::rows(teams::roster_rows(team.as_ref(), &side, Some(&nm), 5)));
            opp = if side == "left" { "right" } else { "left" };
            name = s(&side, "name");
            game = s(&side, "game");
        }
        let opp_team = self.teams.find(&s(opp, "name"), &s(opp, "game"));
        let opp_names = names_of(opp);
        tables.insert("Opponent".into(), py::rows(teams::roster_rows(opp_team.as_ref(), opp, Some(&opp_names), 5)));
        // The Recent Results graphic: the past results of the team the player graphics show.
        let event = py::str_or_blank(&gl["event"]);
        let title = [event.as_str(), "RESULTS"].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
        let src = py::str_or_blank(&gl["results_src"]);
        let past = if src == "recent" {
            // (this game's only: a team's code is one a game)
            let code = crate::averages::game_now(&json!({"left": {"game": game}, "right": {"game": ""}}), "", &game_now);
            let versus = s(opp, "name");
            matchstats::results_of(&saved, &code, &name, crate::averages::window(&from["results"], &versus))
        } else {
            gl["results"].clone()
        };
        let find_game = |n: &str| self.teams.find(n, &game);
        tables.insert("Results".into(), py::rows(results::rows(&past, &name, Some(&find_game), &title, &src)));
        let team_of = |sd: &str| -> Option<Value> {
            if sd != "left" && sd != "right" {
                return None;
            }
            self.teams.find(&s(sd, "name"), &s(sd, "game"))
        };
        // (the EA FC HUD: the names its players typed in their Player Cams, and HALF TIME)
        let mut eafc = Map::new();
        if let Some(f) = self.feeds.lock().get(EAFC_FEED) {
            for r in list(g(f, "rows")).iter().skip(1) {
                if let Some(a) = r.as_array() {
                    if a.len() == 2 {
                        eafc.insert(py::pystr(&a[0]), a[1].clone());
                    }
                }
            }
        }
        tables.insert("Spotlight".into(), py::rows(matchup::spotlight_rows(gl, &team_of, &eafc)));
        let st = cur.stats.data();
        let ign_match = |team: &Value, n: &str| teams::player_named(team, n);
        tables.insert("Head to head".into(), py::rows(matchup::h2h_rows(gl, st.as_ref(), &team_of, &ign_match, &saved)));
        // Tonight's run of show.
        tables.insert("Run of show".into(), self.run_of_show.lock().1.clone());
        tables.insert("Game flow".into(), py::rows(cur.gameflow.rows()));
        let feeds = self.feeds.lock().clone();
        for (n, f) in &feeds {
            tables.insert(n.clone(), f["rows"].clone());
        }
        // (always there, empty until the VALORANT HUD connects)
        let bans = feeds.values().find_map(|f| f.get("map_bans").filter(|b| py::truthy(b)));
        tables.insert(mapbans::TABLE.into(), py::rows(mapbans::rows(bans, gl)));
        tables.insert("HUDs".into(), py::rows(self.hud_rows_of(&feeds)));
        snap["tables"] = Value::Object(tables);
        let live = cur.stats.live();
        snap["rev"] = json!(format!(
            "{}.{}.{}.{}.{}.{}",
            py::pystr(&snap["rev"]),
            cur.ws.rev(),
            self.feeds_rev.load(Ordering::SeqCst),
            live as i32,
            self.teams.rev(),
            self.matches.rev()
        ));
        snap["now"] = json!(scc_core::util::now());
        // (the last game that saved itself: Control says so)
        let newest = saved.iter().rev().find(|r| py::truthy(g(r, "auto"))).map(matchstats::summary).unwrap_or(Value::Null);
        snap["matches"] = json!({"count": saved.len(), "rev": self.matches.rev(), "last": newest});
        let sd = st.clone().unwrap_or(Value::Null);
        snap["stats"] = json!({"live": live, "kept": st.as_ref().is_some_and(py::truthy),
                               "from": sd.get("source").cloned().unwrap_or(json!("")), "at": sd.get("at").cloned().unwrap_or(json!(0))});
        let now = scc_core::util::now();
        let mut fs = Map::new();
        for (n, f) in &feeds {
            let hud = g(f, "hud");
            let protocol = f.get("protocol").cloned().unwrap_or(json!(LINK_PROTOCOL));
            fs.insert(
                n.clone(),
                json!({"from": f["from"], "game": f["game"], "age": py::round_n(now - py::f64_of(&f["at"]), 1),
                       "unreachable": py::truthy(hud) && py::truthy(g(hud, "remote")) && !py::truthy(g(hud, "network")),
                       "other_version": !py::py_eq(&protocol, &json!(LINK_PROTOCOL))}),
            );
        }
        snap["feeds"] = Value::Object(fs);
        snap
    }

    fn fonts(&self) -> Arc<Value> {
        let cur = self.cur();
        let k = (Arc::as_ptr(&cur.ws) as usize, self.assets_rev.load(Ordering::SeqCst));
        let mut c = self.fonts_cache.lock();
        if c.0 != Some(k) || c.1.elapsed() > Duration::from_secs(5) {
            let mut all = cur.assets.fonts();
            all.extend(adobefonts::all_fonts(Some(&self.adobe_kit)));
            all.extend(self.system_fonts.fonts().iter().cloned());
            *c = (Some(k), Instant::now(), Arc::new(Value::Array(all)));
        }
        c.2.clone()
    }

    /// The Adobe Fonts web project saved (its ID) and how many Adobe fonts this PC has.
    pub fn adobe_info(&self) -> Value {
        let kit = self.adobe_kit.get();
        json!({"kit": kit.get("id").cloned().unwrap_or(json!("")), "kit_fonts": list(g(&kit, "faces")).len(),
               "pc_fonts": adobefonts::pc_fonts().len(), "pc_possible": !adobefonts::entitlements_paths().is_empty()})
    }

    pub fn set_adobe_kit(&self, text: &Value, refresh: bool) -> R<Value> {
        if refresh {
            self.adobe_kit.refresh(None)?;
        } else {
            self.adobe_kit.set(&py::or_str(text), None)?;
        }
        self.fonts_cache.lock().0 = None;
        self.changed();
        Ok(self.adobe_info())
    }

    pub fn has_ffmpeg(&self) -> bool {
        let mut c = self.ffmpeg_cache.lock();
        if c.map_or(true, |(at, _)| at.elapsed() > Duration::from_secs(30)) {
            *c = Some((Instant::now(), crate::media::ffmpeg_path().is_some()));
        }
        c.unwrap().1
    }

    fn json_part(&self, key_: &'static str, ptr: Option<usize>, value: &Value) -> Part {
        if let Some(p) = ptr {
            let memo = self.json_memo.lock();
            if let Some((q, text)) = memo.get(key_) {
                if *q == p {
                    return text.clone();
                }
            }
        }
        let text: Part = Arc::from(pyjson::dumps(value));
        if let Some(p) = ptr {
            self.json_memo.lock().insert(key_, (p, text.clone()));
        }
        text
    }

    /// The state as [(key, JSON text)], made once per change however many
    /// pages follow it; the data's "now" is left out (state_json puts it back).
    pub fn state_parts(&self) -> Arc<Vec<(&'static str, Part)>> {
        let mut pl = self.parts_lock.lock();
        let version = self.version();
        if let Some(p) = pl.as_ref() {
            if p.version == version && p.at.elapsed() <= Duration::from_secs(1) {
                return p.parts.clone();
            }
        }
        let parts = Arc::new(self.make_parts());
        *pl = Some(Parts { version, at: Instant::now(), parts: parts.clone() });
        parts
    }

    fn make_parts(&self) -> Vec<(&'static str, Part)> {
        let s = self.settings.get();
        let cur = self.cur();
        let project = cur.ws.snapshot();
        let own = discover::own_addresses();
        let na = py::or_str(g(&s, "network_address"));
        let app = json!({"name": self.name(), "version": self.updater.current, "port": s["http_port"],
                         "network": s["allow_network"], "require_key": py::truthy(g(&s, "require_key")),
                         "addresses": if na.is_empty() { json!(own) } else { json!([na]) },
                         "all_addresses": own, "network_address": na,
                         "ffmpeg": self.has_ffmpeg(), "platform": platform()});
        let workspace = json!({"id": cur.id, "name": project.get("name").cloned().unwrap_or(json!("")),
                               "picture": py::truthy(g(&project, "picture"))});
        let mut data = self.data_snapshot();
        data.as_object_mut().unwrap().shift_remove("now");
        let gl = self.clean_global();
        let tours = self.tournaments_part();
        let fonts = self.fonts();
        let games: Vec<Value> = stats::GAMES.iter().map(|(_, n)| json!(n)).collect();
        let looks = if py::truthy(g(&s, "camera_looks")) { s["camera_looks"].clone() } else { json!([]) };
        vec![
            ("app", self.json_part("app", None, &app)),
            ("workspace", self.json_part("workspace", None, &workspace)),
            ("rev", Arc::from(cur.ws.rev().to_string())),
            ("assets_rev", Arc::from(self.assets_rev.load(Ordering::SeqCst).to_string())),
            ("project", self.json_part("project", Some(Arc::as_ptr(&project) as usize), &project)),
            ("live", self.json_part("live", None, &cur.live.get())),
            ("data", self.json_part("data", None, &data)),
            ("global", self.json_part("global", Some(Arc::as_ptr(&gl) as usize), &gl)),
            ("tournaments", self.json_part("tournaments", Some(Arc::as_ptr(&tours) as usize), &tours)),
            ("teams", self.json_part("teams", None, &Value::Array(self.teams.list()))),
            ("games", self.json_part("games", None, &Value::Array(games))),
            ("mains", self.json_part("mains", None, teams::mains())),
            ("camera_looks", self.json_part("camera_looks", None, &looks)),
            ("fonts", self.json_part("fonts", Some(Arc::as_ptr(&fonts) as usize), &fonts)),
            ("adobe_fonts", self.json_part("adobe_fonts", None, &self.adobe_info())),
            ("jobs", self.json_part("jobs", None, &Value::Array(self.jobs.list()))),
            ("update", self.json_part("update", None, &self.updater.info())),
        ]
    }

    /// The state (or just `keys` of it) as JSON text.
    pub fn state_json(&self, parts: Option<&[(&'static str, Part)]>, keys: Option<&[&'static str]>) -> String {
        let owned;
        let parts = match parts {
            Some(p) => p,
            None => {
                owned = self.state_parts();
                &owned[..]
            }
        };
        let mut out = String::from("{");
        let mut first = true;
        for (k, v) in parts {
            if keys.is_some_and(|ks| !ks.contains(k)) {
                continue;
            }
            if !first {
                out.push(',');
            }
            first = false;
            out.push('"');
            out.push_str(k);
            out.push_str("\":");
            if *k == "data" {
                out.push_str(&v[..v.len() - 1]);
                out.push_str(",\"now\":");
                out.push_str(&pyjson::py_float(scc_core::util::now()));
                out.push('}');
            } else {
                out.push_str(v);
            }
        }
        out.push('}');
        out
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(o) = self.open.read().clone() {
            o.sources.stop();
        }
        if let Some(b) = self.beacon.lock().take() {
            b.stop();
        }
        if let Some(s) = self.server.lock().take() {
            s.stop();
        }
        if let Some(o) = self.open.read().clone() {
            o.ws.close();
        }
        crate::media::stop_bakes(&self.loops.folder);
    }

    // --- global configuration, and the game HUDs ----------------------------

    pub fn set_global(&self, changes: &Value) -> R<Value> {
        let ws = self.ws();
        let _l = ws.hold();
        let old = self.global_config();
        let mut gl = old.clone();
        if let Some(ch) = changes.as_object() {
            for (k, v) in ch {
                let is_obj = v.is_object();
                let per_page = k == "pictures" && is_obj && !(v.get("left").is_some() || v.get("right").is_some());
                if per_page || (["team_colours", "stats_from"].contains(&k.as_str()) && is_obj) {
                    // (pictures per page, team colours per graphic: each one's sides merged)
                    for (cid, sides) in v.as_object().unwrap() {
                        if let Some(so) = sides.as_object() {
                            if !gl[k].get(cid).is_some() {
                                gl[k][cid] = json!({});
                            }
                            for (a, b) in so {
                                gl[k][cid][a] = b.clone();
                            }
                        }
                    }
                } else if ["left", "right", "bgloop", "caster", "pictures", "text", "h2h", "desk"].contains(&k.as_str()) && is_obj {
                    if !gl[k].is_object() {
                        gl[k] = json!({});
                    }
                    for (a, b) in v.as_object().unwrap() {
                        gl[k][a] = b.clone();
                    }
                } else {
                    gl[k] = v.clone();
                }
            }
        }
        let gl = globalcfg::sponsors_changed(&old, globalcfg::clean(&gl));
        // (the open tournament keeps its own copy of its brackets, standings...)
        let mut t = self.tournaments_now();
        let synced = tournaments::sync(&mut t, &gl);
        ws.set_global(gl.clone(), if synced { Some(t) } else { None });
        drop(_l);
        self.score_changed(&old, &gl);
        Ok(gl)
    }

    /// Tonight's run of show, from SCC Broadcast Engine: the "Run of show" table.
    pub fn set_run_of_show(&self, rows: &Value) -> R<()> {
        let Some(rows) = rows.as_array() else { return Err(val("rows must be a list")) };
        let mut table = vec![json!(["Field", "Value"])];
        for r in rows.iter().take(200) {
            if let Some(a) = r.as_array() {
                if a.len() >= 2 {
                    let v = if a[1].is_null() { String::new() } else { py::cut(&py::str_any(&a[1]), 300) };
                    table.push(json!([py::cut(&py::str_any(&a[0]), 80), v]));
                }
            }
        }
        let table = Value::Array(table);
        let changed = {
            let mut r = self.run_of_show.lock();
            let ch = table != r.1;
            *r = (scc_core::util::now(), table);
            ch
        };
        if changed {
            self.feeds_rev.fetch_add(1, Ordering::SeqCst);
            self.changed();
        }
        Ok(())
    }

    /// Past results from a spreadsheet into the open tournament's.
    pub fn import_results(&self, filename: &str, blob: &[u8], replace: bool) -> R<Value> {
        let name = if filename.is_empty() { "results.csv" } else { filename };
        let (rows, _) = crate::data::parse(name, blob, "")?;
        let found = results::from_rows(&rows);
        if list(&found).is_empty() {
            return Err(val("No matches found in that file: it needs a row for each match, with both teams (and their scores), like Date, Label, Team 1, Score 1, Score 2, Team 2"));
        }
        {
            let ws = self.ws();
            let _l = ws.hold();
            let old = if replace { json!([]) } else { self.global_config()["results"].clone() };
            self.set_global(&json!({"results": results::merge(&old, &found)}))?;
        }
        Ok(json!({"added": list(&found).len(), "global": self.global_config()}))
    }

    // --- the saved tournaments ---------------------------

    fn tournaments_now(&self) -> Value {
        let project = self.ws().snapshot();
        tournaments::clean(g(&project, "tournaments"), &self.clean_global())
    }

    /// A workspace from before tournaments: its brackets and standings become its first one.
    fn ensure_tournaments(&self) {
        let ws = self.ws();
        let _l = ws.hold();
        if !ws.snapshot().get("tournaments").is_some_and(Value::is_object) {
            let t = self.tournaments_now();
            ws.set_global(self.global_config(), Some(t.clone()));
            crate::log().info(format!(
                "Saved this workspace's brackets and standings as the tournament {}",
                py::pystr(g(&list(g(&t, "list")).first().cloned().unwrap_or(json!({})), "name"))
            ));
        }
    }

    pub fn tournaments_info(&self) -> Value {
        tournaments::summary(&self.tournaments_now())
    }

    pub fn open_tournament(&self, tid: &Value, t: Option<Value>) -> R<Value> {
        let tid_s = py::str_or_blank(tid);
        let name;
        {
            let ws = self.ws();
            let _l = ws.hold();
            let mut t = t.unwrap_or_else(|| self.tournaments_now());
            let x = tournaments::find(&t, &tid_s).cloned().filter(|_| tid.is_string()).ok_or_else(|| key("No such tournament"))?;
            let mut gl = self.global_config();
            tournaments::sync(&mut t, &gl);
            t["active"] = json!(tid_s);
            if let Some(d) = x["data"].as_object() {
                for (k, v) in d {
                    gl[k] = v.clone();
                }
            }
            ws.set_global(globalcfg::clean(&gl), Some(t));
            name = py::pystr(&x["name"]);
        }
        crate::log().info(format!("Opened the tournament {}", name));
        Ok(self.tournaments_info())
    }

    pub fn new_tournament(&self, name: &str, copy_current: bool) -> R<Value> {
        let ws = self.ws();
        let _l = ws.hold();
        let mut t = self.tournaments_now();
        tournaments::sync(&mut t, &self.global_config());
        let mut data = if copy_current {
            tournaments::active(&t).map(|a| a["data"].clone()).unwrap_or_else(|| tournaments::blank_data(""))
        } else {
            tournaments::blank_data("")
        };
        let ev = py::cut(name.trim(), 80);
        data["event"] = json!(if ev.is_empty() { "New tournament".to_string() } else { ev });
        let x = tournaments::add(&mut t, name, &data)?;
        self.open_tournament(&x["id"], Some(t))
    }

    pub fn rename_tournament(&self, tid: &Value, name: &str) -> R<Value> {
        let name = py::cut(name.trim(), 80);
        if name.is_empty() {
            return Err(val("Give the tournament a name"));
        }
        let tid_s = py::str_or_blank(tid);
        let ws = self.ws();
        let _l = ws.hold();
        let mut t = self.tournaments_now();
        let active = py::str_or_blank(g(&t, "active"));
        let lst = t["list"].as_array_mut().ok_or_else(|| key("No such tournament"))?;
        let x = lst.iter_mut().find(|x| tid.is_string() && g(x, "id") == tid_s.as_str()).ok_or_else(|| key("No such tournament"))?;
        let linked = x["data"]["event"] == x["name"];
        x["name"] = json!(name);
        if linked {
            x["data"]["event"] = json!(name);
        }
        if tid_s == active {
            let mut gl = self.global_config();
            if linked {
                gl["event"] = json!(name);
            }
            ws.set_global(gl, Some(t));
        } else {
            ws.set_global(self.global_config(), Some(t));
        }
        drop(_l);
        Ok(self.tournaments_info())
    }

    pub fn delete_tournament(&self, tid: &Value) -> R<Value> {
        let tid_s = py::str_or_blank(tid);
        let ws = self.ws();
        let _l = ws.hold();
        let mut t = self.tournaments_now();
        if !tid.is_string() || tournaments::find(&t, &tid_s).is_none() {
            return Err(key("No such tournament"));
        }
        if list(&t["list"]).len() == 1 {
            return Err(val("This is the only tournament: make another one before deleting it"));
        }
        if g(&t, "active") == tid_s.as_str() {
            let nxt = list(&t["list"])
                .iter()
                .filter(|x| g(x, "id") != tid_s.as_str())
                .fold(None::<&Value>, |best, x| match best {
                    Some(b) if py::f64_of(g(b, "updated")) >= py::f64_of(g(x, "updated")) => Some(b),
                    _ => Some(x),
                })
                .map(|x| x["id"].clone())
                .unwrap();
            self.open_tournament(&nxt, Some(t))?;
            t = self.tournaments_now();
        }
        if let Some(a) = t["list"].as_array_mut() {
            a.retain(|x| g(x, "id") != tid_s.as_str());
        }
        ws.set_global(self.global_config(), Some(t));
        drop(_l);
        Ok(self.tournaments_info())
    }

    /// A saved tournament's 1:1 logo, or its wide one.
    pub fn tournament_logo(&self, tid: &str, filename: &str, blob: &[u8], wide: bool) -> R<Value> {
        let k = if wide { "tournament_logo_wide" } else { "tournament_logo" };
        let ws = self.ws();
        {
            let _l = ws.hold();
            let t = self.tournaments_now();
            if tournaments::find(&t, tid).is_none() {
                return Err(key("No such tournament"));
            }
            if g(&t, "active") == tid {
                self.save_global_logo(if wide { "tournament_wide" } else { "tournament" }, filename, blob)?;
                return Ok(self.tournaments_info());
            }
        }
        let ext = py::ext_lower(filename);
        if ![".png", ".jpg", ".jpeg", ".webp", ".svg", ".gif"].contains(&ext.as_str()) {
            return Err(val("The logo must be a PNG, JPG, WEBP, SVG or GIF"));
        }
        let base = safe_base(filename, "tournament");
        let (rel, path) = ws.unique_asset(&format!("{}{}", base, ext), "logos");
        std::fs::write(&path, blob)?;
        self.assets_rev.fetch_add(1, Ordering::SeqCst);
        {
            let _l = ws.hold();
            let mut t = self.tournaments_now();
            if let Some(x) = t["list"].as_array_mut().and_then(|a| a.iter_mut().find(|x| g(x, "id") == tid)) {
                x["data"][k] = json!(rel);
                x["updated"] = json!(scc_core::util::now());
                ws.set_global(self.global_config(), Some(t));
            }
        }
        Ok(self.tournaments_info())
    }

    /// Starts, stops, resets or sets the timer; secs can be "m:ss".
    pub fn timer(&self, action: &str, secs: Option<&Value>, down: Option<&Value>) -> R<Value> {
        let secs = match secs {
            Some(s) if !s.is_null() && s != "" => Some(json!(globalcfg::parse_secs(s)?)),
            _ => None,
        };
        let t = globalcfg::timer_action(&self.clean_global()["timer"], action, secs.as_ref(), down, None)?;
        self.set_global(&json!({"timer": t}))
    }

    /// A picture for Global: a team's logo, the tournament's logos, the game's
    /// logo, one more sponsor or the background loop (a video).
    pub fn save_global_logo(&self, side: &str, filename: &str, blob: &[u8]) -> R<Value> {
        if !["left", "right", "tournament", "tournament_wide", "game", "sponsor", "bgloop"].contains(&side) {
            return Err(val("left, right, tournament, tournament_wide, game, sponsor or bgloop"));
        }
        let ext = py::ext_lower(filename);
        if side == "bgloop" {
            if ![".mp4", ".webm", ".mov", ".m4v", ".avi", ".mkv", ".mxf"].contains(&ext.as_str()) {
                return Err(val("The loop must be an MP4, WEBM or MOV video"));
            }
        } else if ![".png", ".jpg", ".jpeg", ".webp", ".svg", ".gif"].contains(&ext.as_str()) {
            return Err(val("The logo must be a PNG, JPG, WEBP, SVG or GIF"));
        }
        let base = safe_base(filename, side);
        let ws = self.ws();
        let sub = match side {
            "sponsor" => "sponsors",
            "bgloop" => "loops",
            _ => "logos",
        };
        let (rel, path) = ws.unique_asset(&format!("{}{}", base, ext), sub);
        std::fs::write(&path, blob)?;
        if side == "bgloop" && !crate::media::playable(&path, None) {
            // QuickTime from After Effects and the like: made web-ready in the background.
            let info = crate::media::probe(&path);
            let alpha = py::truthy(g(&info, "alpha"));
            let dest_base = PathBuf::from(py::splitext(&path.to_string_lossy()).0);
            let src_rel = rel.clone();
            let me = self.me.clone();
            let p2 = path.clone();
            let ext2 = ext.clone();
            self.set_global(&json!({"bgloop": {"src": rel, "on": true}}))?;
            let mut gl = self.global_config();
            let job = self.jobs.start(
                &format!("Converting {}", filename),
                Box::new(move |progress| {
                    let out = crate::media::convert(&p2, &dest_base, Some(alpha), None, progress, false);
                    let _ = std::fs::remove_file(&p2);
                    let out = out?;
                    let new_rel = format!(
                        "{}{}",
                        &src_rel[..src_rel.len() - ext2.len()],
                        py::splitext(&out.to_string_lossy()).1
                    );
                    if let Some(e) = me.upgrade() {
                        let ws = e.ws();
                        ws.touch_assets();
                        e.assets_rev.fetch_add(1, Ordering::SeqCst);
                        let cur = py::or_str(g(&e.clean_global()["bgloop"], "src"));
                        if cur.is_empty() || cur == src_rel {
                            e.set_global(&json!({"bgloop": {"src": new_rel, "on": true}}))?;
                        }
                    }
                    crate::log().info(format!("Background loop converted: {}", new_rel));
                    Ok(json!({"assets": [new_rel]}))
                }),
            );
            gl["job"] = json!(job);
            return Ok(gl);
        }
        self.assets_rev.fetch_add(1, Ordering::SeqCst);
        match side {
            "tournament" => self.set_global(&json!({"tournament_logo": rel})),
            "tournament_wide" => self.set_global(&json!({"tournament_logo_wide": rel})),
            "game" => self.set_global(&json!({"game_logo": rel})),
            "sponsor" => {
                let gl = self.clean_global();
                let sps = list(&gl["sponsors"]);
                let secs = sps.last().map(|s| s["secs"].clone()).unwrap_or(json!(10));
                let mut all = sps.to_vec();
                all.push(json!({"logo": rel, "secs": secs}));
                self.set_global(&json!({"sponsors": all}))
            }
            "bgloop" => self.set_global(&json!({"bgloop": {"src": rel, "on": true}})),
            _ => {
                let mut ch = Map::new();
                ch.insert(side.into(), json!({"logo": rel}));
                self.set_global(&Value::Object(ch))
            }
        }
    }

    pub fn save_teams(&self, teams_: &[Value]) -> R<Vec<Value>> {
        let out = self.teams.save(teams_)?;
        self.changed();
        Ok(out)
    }

    pub fn import_teams(&self, text: &str) -> R<usize> {
        let n = self.teams.import_csv(text)?;
        self.assets_rev.fetch_add(1, Ordering::SeqCst);
        self.changed();
        Ok(n)
    }

    /// For a HUD's "Save IGN to player": each side's team, its roster, and the game's players.
    pub fn roster_links(&self, game: &Value, fields: &Value) -> Value {
        let gl = self.clean_global();
        let st = if py::truthy(fields) { stats::read(&py::or_str(game), fields) } else { self.cur().stats.data() };
        let mut out = Map::new();
        for side in ["left", "right"] {
            let team = self.teams.find(&py::str_or_blank(&gl[side]["name"]), &py::str_or_blank(&gl[side]["game"]));
            let members: Vec<Value> = team.as_ref().map(|t| list(g(t, "players")).to_vec()).unwrap_or_default();
            let keys: Vec<String> = members.iter().map(|m| teams::ign_key(&m["ign"])).collect();
            let mut players = vec![];
            if let Some(st) = &st {
                for p in list(g(g(st, side), "players")) {
                    if py::truthy(g(p, "name")) {
                        let k = teams::ign_key(&p["name"]);
                        players.push(json!({"ign": p["name"], "linked": keys.iter().position(|x| *x == k)}));
                    }
                }
            }
            let tname = team.as_ref().map(|t| g(t, "name").clone()).filter(py::truthy).unwrap_or_else(|| gl[side]["name"].clone());
            out.insert(
                side.into(),
                json!({"team": tname, "found": team.is_some(),
                       "members": members.iter().enumerate().map(|(i, m)| json!({"index": i, "name": m["name"], "ign": m["ign"]})).collect::<Vec<_>>(),
                       "players": players}),
            );
        }
        json!({"sides": out})
    }

    /// Saves a game's in-game name to a roster player of a side's team.
    pub fn link_player(&self, side: &Value, index: &Value, ign: &Value) -> R<Option<Value>> {
        let gl = self.clean_global();
        let side = side.as_str().filter(|s| *s == "left" || *s == "right").ok_or_else(|| val("Unknown side"))?;
        let idx = py::pyint(index).ok_or_else(|| val(format!("invalid literal for int() with base 10: {}", py::repr_value(index))))?;
        let team = self.teams.link(&py::str_or_blank(&gl[side]["name"]), &py::str_or_blank(&gl[side]["game"]), idx, ign)?;
        self.changed();
        Ok(team)
    }

    /// Headshots kept before they were trimmed on upload: trimmed now.
    fn trim_photos(&self) {
        let n = self.teams.trim_photos();
        if n > 0 {
            crate::log().info(format!("Trimmed the empty space around {} headshot(s), so they line up on the player graphics", n));
            self.assets_rev.fetch_add(1, Ordering::SeqCst);
            self.changed();
        }
    }

    pub fn save_team_photo(&self, name: &str, filename: &str, blob: &[u8]) -> R<String> {
        let p = self.teams.save_photo(name, filename, blob)?;
        self.assets_rev.fetch_add(1, Ordering::SeqCst);
        Ok(p)
    }

    pub fn save_team_logo(&self, name: &str, filename: &str, blob: &[u8], game: &str) -> R<String> {
        let l = self.teams.save_logo(name, filename, blob, game)?;
        self.assets_rev.fetch_add(1, Ordering::SeqCst);
        self.changed();
        Ok(l)
    }

    /// A HUD says which engine it's paired with (its ID): turn it away if that isn't this one.
    pub fn check_paired(&self, wanted: &Value) -> R<()> {
        if py::truthy(wanted) && py::str_any(wanted) != self.id {
            return Err(Error::Paired(
                format!("This is a different GFX Engine ({}), not the one this HUD is paired with", self.name()),
                "wrong_engine".into(),
            ));
        }
        Ok(())
    }

    /// A game HUD's data: its fields (a table named after the HUD) and the series score (into Global).
    pub fn ingest(&self, body: &Value, client: &str) -> R<()> {
        let src = if py::truthy(g(body, "source")) { py::str_any(g(body, "source")) } else { "Game".into() };
        let name: String = src.chars().filter(|c| !"!{}#|".contains(*c)).collect();
        let name = py::cut(name.trim(), 40);
        let name = if name.is_empty() { "Game".to_string() } else { name };
        let fields = if py::truthy(g(body, "fields")) { body["fields"].clone() } else { json!({}) };
        let Some(fo) = fields.as_object() else { return Err(val("fields must be an object")) };
        let mut rows = vec![json!(["Field", "Value"])];
        for (k, v) in fo {
            rows.push(json!([py::cut(k, 80), if v.is_null() { String::new() } else { py::cut(&py::str_any(v), 500) }]));
        }
        let rows = Value::Array(rows);
        let old = self.feeds.lock().get(&name).cloned();
        let hud_id = py::cut(&py::or_str(g(body, "hud_id")), 40);
        let run = py::cut(&py::or_str(g(body, "run")), 40);
        let now = scc_core::util::now();
        let other = match &old {
            Some(o) if !run.is_empty() && py::truthy(g(o, "run")) && g(o, "hud_id") == hud_id.as_str() && g(o, "run") != run.as_str() => {
                now - py::f64_of(g(o, "at")) < FEED_QUIET
            }
            Some(o) => {
                now - py::f64_of(g(o, "at")) < FEED_HOLD
                    && if !hud_id.is_empty() && py::truthy(g(o, "hud_id")) { g(o, "hud_id") != hud_id.as_str() } else { g(o, "from") != client }
            }
            None => false,
        };
        if other {
            let o = old.as_ref().unwrap();
            let from = py::pystr(g(o, "from"));
            {
                let mut ta = self.turned_away.lock();
                let k = (name.clone(), client.to_string());
                if now - ta.get(&k).copied().unwrap_or(0.0) > 60.0 {
                    ta.insert(k, now);
                    crate::log().warn(format!("Turned away a second {} from {}: the one on {} is connected", name, client, from));
                }
            }
            let twin = !run.is_empty() && py::truthy(g(o, "run")) && g(o, "hud_id") == hud_id.as_str();
            return Err(Error::Paired(
                format!(
                    "This GFX Engine ({}) already has a {} connected, from {}{}",
                    self.name(),
                    name,
                    from,
                    if twin {
                        " (another copy of this same HUD: is SCC Broadcast Engine open twice on that PC? Close the extra one)."
                    } else {
                        ". Disconnect that one first."
                    }
                ),
                "taken".into(),
            ));
        }
        let protocol = if py::truthy(g(body, "protocol")) { py::pyint(g(body, "protocol")).unwrap_or(0) } else { 0 };
        if protocol != LINK_PROTOCOL && old.as_ref().map(|o| g(o, "protocol").as_i64()) != Some(Some(protocol)) {
            crate::log().warn(format!(
                "{} on {} runs {} version than this engine (link version {}, here {}): update SCC Broadcast Engine on both PCs",
                name,
                client,
                if protocol < LINK_PROTOCOL { "an older" } else { "a newer" },
                protocol,
                LINK_PROTOCOL
            ));
        }
        let cur = self.cur();
        let was_live = cur.stats.live();
        let game = py::or_str(g(body, "game"));
        let hud = self.hud_pages(&name, g(body, "hud"), client);
        let mut feed = json!({"rows": rows, "from": client, "game": game, "at": now, "hud": hud, "hud_id": hud_id,
                              "look_rev": fields.get("look_rev").cloned().unwrap_or(Value::Null), "protocol": protocol, "run": run});
        let old_bans = old.as_ref().map(|o| g(o, "map_bans").clone()).unwrap_or(Value::Null);
        // (VALORANT's map bans: the "VALORANT map bans" table, its map art at the HUD)
        let mut bump = 0;
        if let Some(bans) = mapbans::clean(g(body, "map_bans")) {
            let hudv = if g(body, "hud").is_object() { body["hud"].clone() } else { json!({}) };
            let host = if is_local(client) { "localhost".to_string() } else { client.to_string() };
            let port_s = py::or_str(g(&hudv, "port"));
            let base = if !port_s.is_empty() && port_s.chars().all(|c| c.is_ascii_digit()) {
                format!("http://{}:{}", host, port_s.parse::<i64>().unwrap_or(0))
            } else {
                String::new()
            };
            if !py::py_eq(&bans, g(&old_bans, "map_bans")) || g(&old_bans, "base") != base.as_str() {
                bump += 1;
            }
            feed["map_bans"] = json!({"map_bans": bans, "base": base});
        }
        let hud_changed = old.as_ref().map(|o| g(o, "hud")) != Some(&hud) && !(old.is_none() && hud.is_null());
        let rows_changed = old.as_ref().map_or(true, |o| o["rows"] != feed["rows"]);
        self.feeds.lock().insert(name.clone(), feed);
        if hud_changed {
            bump += 1;
            self.add_hud_graphics(&name, &hud);
        }
        if rows_changed {
            bump += 1;
            if old.is_none() {
                crate::log().info(format!("{} connected from {}", name, client));
            }
        }
        if cur.stats.update(&name, &game, &fields) || was_live != cur.stats.live() {
            bump += 1;
        }
        // (CoD: Hardpoint / Hijack's score over time, for the Game flow graphic)
        if body.get("gameflow").is_some() && cur.gameflow.update(g(body, "gameflow")) {
            bump += 1;
        }
        if bump > 0 {
            self.feeds_rev.fetch_add(bump, Ordering::SeqCst);
        }
        // The series score into Global: only a score the HUD changed while connected.
        let series = if py::truthy(g(body, "series")) { body["series"].clone() } else { json!({}) };
        let prev = old.as_ref().map(|o| g(o, "series").clone()).filter(py::truthy).unwrap_or_else(|| json!({}));
        if let Some(f) = self.feeds.lock().get_mut(&name) {
            f["series"] = series.clone();
        }
        if py::truthy(&series) {
            let gl = self.clean_global();
            let mut changes = Map::new();
            for side in ["left", "right"] {
                let team = if py::truthy(g(&series, side)) { series[side].clone() } else { json!({}) };
                let before = if py::truthy(g(&prev, side)) { prev[side].clone() } else { json!({}) };
                let Some(to) = team.as_object() else { continue };
                let score = to.get("score").cloned().unwrap_or(Value::Null);
                if score.is_null() || score == "" {
                    continue;
                }
                let Some(value) = (match &score {
                    Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.trunc() as i64)),
                    other => py::pyint(other),
                }) else {
                    continue;
                };
                let moved = before.get("score").is_some() && !py::py_eq(&before["score"], &score);
                if moved && Some(value) != gl[side]["score"].as_i64() {
                    changes.insert(side.into(), json!({"score": value}));
                }
            }
            let bo = g(&series, "best_of");
            if py::truthy(bo) {
                if let Some(b) = py::pyint(bo) {
                    if Some(b) != gl["best_of"].as_i64() && prev.get("best_of").is_some() && !py::py_eq(&prev["best_of"], bo) {
                        changes.insert("best_of".into(), json!(b));
                    }
                } else {
                    return Err(val(format!("invalid literal for int() with base 10: {}", py::repr_value(bo))));
                }
            }
            if !changes.is_empty() {
                self.set_global(&Value::Object(changes))?;
            }
        }
        // A game that ended: saved by itself (the same one is sent again and
        // again: only looked at when it's changed).
        let end = g(body, "game_end");
        if end.is_object() {
            let before = old.as_ref().map(|o| g(o, "game_end").clone()).unwrap_or(Value::Null);
            if let Some(f) = self.feeds.lock().get_mut(&name) {
                f["game_end"] = end.clone();
            }
            if before != *end {
                self.game_ended(&name, &game, end);
            }
        }
        self.changed();
        Ok(())
    }

    /// What a HUD says it can show -> its pages' addresses, as outputs reach them.
    fn hud_pages(&self, _name: &str, hud: &Value, client: &str) -> Value {
        if !hud.is_object() || !py::truthy(g(hud, "port")) {
            return Value::Null;
        }
        let host = if is_local(client) { "localhost".to_string() } else { client.to_string() };
        let port = py::pyint(g(hud, "port")).unwrap_or(0);
        let mut pages = vec![];
        for gr in list(g(hud, "graphics")) {
            if gr.is_object() && py::truthy(g(gr, "id")) && py::truthy(g(gr, "path")) {
                let id: String = py::str_any(&gr["id"]).chars().filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-').collect();
                let kind = g(gr, "kind").as_str().filter(|k| crate::live::KINDS.contains(k)).unwrap_or("overlay");
                let nm = if py::truthy(g(gr, "name")) { py::str_any(&gr["name"]) } else { py::str_any(&gr["id"]) };
                pages.push(json!({"id": py::cut(&id, 30), "name": py::cut(&nm, 40), "kind": kind,
                                  "url": format!("http://{}:{}/{}", host, port, py::str_any(&gr["path"]).trim_start_matches('/')),
                                  "backdrop": py::truthy(g(gr, "backdrop"))}));
            }
        }
        json!({"pages": pages, "remote": !is_local(client), "network": py::truthy(g(hud, "network"))})
    }

    /// Adds a graphic for each of a HUD's pages the first time the HUD offers it.
    fn add_hud_graphics(&self, name: &str, hud: &Value) {
        if !py::truthy(hud) {
            return;
        }
        let ws = self.ws();
        let _l = ws.hold();
        for p in list(g(hud, "pages")) {
            let k = format!("{}/{}", name, py::pystr(&p["id"]));
            let added = ws.with(|d| list(g(d, "hud_graphics")).iter().any(|x| x == k.as_str()));
            if added {
                // (one added before the HUD asked for the boards' backdrop: given it now)
                let need = ws.with(|d| {
                    list(g(d, "compositions")).iter().find(|c| g(c, "hud") == k.as_str()).is_some_and(|comp| {
                        py::truthy(g(p, "backdrop")) && !list(g(comp, "layers")).iter().any(|l| g(l, "name") == "Background loop")
                    })
                });
                if need {
                    let backdrop = self.board_backdrop(&ws);
                    ws.with_mut(|d| {
                        if let Some(comp) = d["compositions"].as_array_mut().and_then(|cs| cs.iter_mut().find(|c| g(c, "hud") == k.as_str())) {
                            if let Some(ls) = comp["layers"].as_array_mut() {
                                for (i, l) in backdrop.into_iter().enumerate() {
                                    ls.insert(i, l);
                                }
                            }
                        }
                    });
                    ws.changed();
                }
                continue;
            }
            ws.with_mut(|d| {
                if !d["hud_graphics"].is_array() {
                    d["hud_graphics"] = json!([]);
                }
                d["hud_graphics"].as_array_mut().unwrap().push(json!(k));
            });
            let pname = py::pystr(&p["name"]);
            let mut comp = blank_comp(&format!("{} ({})", pname, name));
            comp["kind"] = p["kind"].clone();
            comp["hud"] = json!(k);
            let mut layers = if py::truthy(g(p, "backdrop")) { self.board_backdrop(&ws) } else { vec![] };
            layers.push(blank_layer(
                "web",
                &[
                    ("name", json!(pname)),
                    ("x", json!(0)),
                    ("y", json!(0)),
                    ("w", json!(1920)),
                    ("h", json!(1080)),
                    ("src", json!(format!("{{{{HUDs!{} {}}}}}", name, pname))),
                ],
            ));
            comp["layers"] = Value::Array(layers);
            ws.add_comp(Some(comp), None);
            crate::log().info(format!("Added the {}'s {} to the graphics", name, pname));
        }
    }

    /// The boards' backdrop and background loop (as on Team stats).
    fn board_backdrop(&self, ws: &Workspace) -> Vec<Value> {
        let mut out: Vec<Value> = ws.with(|d| {
            for cname in ["Team stats", "Player stats", "Schedule"] {
                let comp = list(g(d, "compositions")).iter().find(|c| g(c, "name") == cname);
                let layers: Vec<&Value> = comp.map(|c| list(g(c, "layers")).iter().collect()).unwrap_or_default();
                let by = |n: &str| layers.iter().rev().find(|l| g(l, "name") == n).map(|l| (*l).clone());
                if by("Background loop").is_some() {
                    return ["Layer 1", "Background loop"].iter().filter_map(|n| by(n)).collect();
                }
            }
            vec![]
        });
        for l in out.iter_mut() {
            l["id"] = json!(new_id("l"));
        }
        if !out.iter().any(|l| g(l, "name") == "Background loop") {
            out.push(blank_layer(
                "video",
                &[
                    ("name", json!("Background loop")),
                    ("x", json!(0)),
                    ("y", json!(0)),
                    ("w", json!(1920)),
                    ("h", json!(1080)),
                    ("blend", json!("screen")),
                    ("fit", json!("cover")),
                    ("audio", json!(false)),
                    ("src", json!("{{Global!BG loop}}")),
                    ("tint", json!("{{Global!BG loop colour}}")),
                    ("brightness", json!("{{Global!BG loop brightness}}")),
                    ("speed", json!("{{Global!BG loop speed}}")),
                ],
            ));
        }
        out
    }

    // --- a graphic added to a game HUD ("Add to a HUD") ----------------------

    fn looks_dir(&self) -> PathBuf {
        self.ws().folder.join("hud_looks")
    }

    /// What's kept for that game's HUD, or null.
    pub fn hud_look(&self, game: &str) -> Value {
        if hud_look_name(game).is_none() {
            return Value::Null;
        }
        std::fs::read_to_string(self.looks_dir().join(format!("{}.json", game)))
            .ok()
            .and_then(|t| pyjson::loads(&t).ok())
            .unwrap_or(Value::Null)
    }

    pub fn hud_look_file(&self, game: &str) -> R<Vec<u8>> {
        let meta = self.hud_look(game);
        let path = self.looks_dir().join(format!("{}.zip", game));
        if !py::truthy(&meta) || !path.is_file() {
            return Err(key("Nothing has been added to that HUD yet"));
        }
        Ok(std::fs::read(path)?)
    }

    /// Composer's paste: layers copied in another workspace bring their files here.
    pub fn paste_layers(&self, from_wid: &str, layers: &Value) -> R<Value> {
        if !layers.is_array() {
            return Err(val("Nothing to paste"));
        }
        let cur = self.cur();
        let folder = if !from_wid.is_empty() && from_wid != cur.id { self.workspaces.path(from_wid) } else { None };
        let Some(folder) = folder else { return Ok(json!({"layers": layers, "assets": []})) };
        let (layers, added) = crate::share::bring_layers(&folder, &cur.ws, &cur.assets, layers)?;
        if !added.is_empty() {
            self.assets_rev.fetch_add(1, Ordering::SeqCst);
            self.changed();
        }
        Ok(json!({"layers": layers, "assets": added}))
    }

    /// Makes the graphic that game's HUD's overlay.
    pub fn add_to_hud(&self, comp_id: &str, game: &str) -> R<Value> {
        let Some(hud) = hud_look_name(game) else {
            let gname = stats::game_name(game).unwrap_or(game);
            return Err(val(format!("The {} HUD can't take a graphic yet", gname)));
        };
        let cur = self.cur();
        let comp = cur.ws.comp(comp_id).ok_or_else(|| key("No such graphic"))?;
        let data = self.data_snapshot();
        let text = pyjson::dumps(&comp);
        let re = regex::Regex::new(r"\{\{\s*([^!{}|]+)!").unwrap();
        let mut used: std::collections::HashSet<String> = re.captures_iter(&text).map(|m| m[1].trim().to_lowercase()).collect();
        if regex::Regex::new(r"(?i)\{\{\s*sponsors").unwrap().is_match(&text) {
            used.insert("sponsors".into());
        }
        let mut keep = Map::new();
        if let Some(t) = data["tables"].as_object() {
            for (k, v) in t {
                if used.contains(&k.to_lowercase()) || k == "Global" || k == "Sponsors" {
                    keep.insert(k.clone(), v.clone());
                }
            }
        }
        let blob = crate::export::build(&cur.ws, &cur.assets, &[comp_id.to_string()], &json!({}), &Value::Object(keep))?;
        let dir = self.looks_dir();
        std::fs::create_dir_all(&dir)?;
        let old = self.hud_look(game);
        let rev = py::int_or(g(&old, "rev"), 0).unwrap_or(0) + 1;
        let meta = json!({"game": game, "hud": hud, "name": comp["name"], "comp": comp_id, "at": scc_core::util::now(), "rev": rev, "size": blob.len()});
        let tmp = dir.join(format!("{}.zip.tmp", game));
        std::fs::write(&tmp, &blob)?;
        std::fs::rename(&tmp, dir.join(format!("{}.zip", game)))?;
        std::fs::write(dir.join(format!("{}.json", game)), pyjson::dumps(&meta))?;
        crate::log().info(format!(
            "Added \"{}\" to the {} ({} KB): it picks it up in a few seconds",
            py::pystr(&comp["name"]),
            hud,
            blob.len() / 1024
        ));
        self.changed();
        Ok(meta)
    }

    /// For Composer: each game a HUD can take a graphic for, what it has, and whether that HUD is connected.
    pub fn hud_looks(&self) -> Vec<Value> {
        let feeds = self.feeds.lock().clone();
        HUD_LOOK_GAMES
            .iter()
            .map(|(game, hud)| {
                let feed = feeds.get(*hud);
                json!({"game": game, "name": stats::game_name(game).unwrap_or(game), "hud": hud, "look": self.hud_look(game),
                       "connected": feed.is_some_and(|f| scc_core::util::now() - py::f64_of(&f["at"]) < 15.0),
                       "from": feed.map(|f| f["from"].clone()).unwrap_or(json!("")),
                       "took": feed.map(|f| g(f, "look_rev").clone()).unwrap_or(Value::Null)})
            })
            .collect()
    }

    fn hud_rows_of(&self, feeds: &Map<String, Value>) -> Vec<Vec<String>> {
        let mut out = vec![vec!["Field".to_string(), "Value".to_string()]];
        for (n, f) in feeds {
            for p in list(g(g(f, "hud"), "pages")) {
                out.push(vec![format!("{} {}", n, py::pystr(&p["name"])), py::pystr(&p["url"])]);
            }
        }
        out
    }

    /// The "HUDs" data table: each connected HUD's pages' addresses.
    pub fn hud_rows(&self) -> Vec<Vec<String>> {
        let feeds = self.feeds.lock().clone();
        self.hud_rows_of(&feeds)
    }

    // --- workspaces ------------------------------------------------------

    pub fn workspaces_info(&self) -> Value {
        json!({"workspaces": self.workspaces.list(), "current": self.workspace_id(), "deleted": self.workspaces.deleted()})
    }

    pub fn create_workspace(&self, name: &str, template: &str, open_it: bool) -> R<String> {
        let wid = self.workspaces.create(name, template)?;
        if open_it {
            self.open(&wid)?;
        }
        Ok(wid)
    }

    pub fn rename_workspace(&self, wid: &str, name: &Value) -> R<()> {
        if wid == self.workspace_id() {
            self.ws().rename(name);
        } else {
            self.workspaces.rename(wid, &py::str_or_blank(name))?;
        }
        self.changed();
        Ok(())
    }

    pub fn set_workspace_picture(&self, wid: &str, filename: &str, blob: &[u8]) -> R<String> {
        let pic = self.workspaces.set_picture(wid, filename, blob)?;
        if wid == self.workspace_id() {
            self.ws().set_picture(&pic);
        } else {
            self.workspaces.set_field(wid, "picture", json!(pic))?;
        }
        self.changed();
        Ok(pic)
    }

    pub fn delete_workspace(&self, wid: &str) -> R<()> {
        if wid == self.workspace_id() {
            return Err(val("Open another workspace before deleting this one"));
        }
        self.workspaces.delete(wid)?;
        self.changed();
        Ok(())
    }

    pub fn restore_workspace(&self, k: &str) -> R<String> {
        let wid = self.workspaces.restore(k)?;
        self.changed();
        Ok(wid)
    }

    /// A .sccws of the workspace (the open one as it is now): (temp file, name). The caller removes the file.
    pub fn export_workspace(&self, wid: &str) -> R<(PathBuf, String)> {
        let cur = self.cur();
        let (folder, project) = if wid == cur.id {
            (cur.ws.folder.clone(), cur.ws.get())
        } else {
            let f = self.workspaces.path(wid).ok_or_else(|| key("No such workspace"))?;
            let p = Workspaces::read(&f);
            (f, p)
        };
        let out = crate::util::mkstemp(None, crate::wsshare::EXT)?;
        if let Err(e) = crate::wsshare::build(&folder, &project, &self.library_dir, &self.teams.list(), &cur.assets.fonts(), &out) {
            let _ = std::fs::remove_file(&out);
            return Err(e);
        }
        let name = if py::truthy(g(&project, "name")) { py::str_any(&project["name"]) } else { wid.to_string() };
        crate::log().info(format!("Exported the workspace {}", name));
        Ok((out, name))
    }

    /// Brings in a .sccws as a NEW workspace. Never opens it, never changes one that's here.
    pub fn import_workspace(&self, _name: &str, body: &[u8], length: usize) -> R<Value> {
        let tmp_dir = self.workspaces.root.join(".uploads");
        std::fs::create_dir_all(&tmp_dir)?;
        let tmp = crate::util::mkstemp(Some(&tmp_dir), crate::wsshare::EXT)?;
        let r = (|| -> R<Value> {
            std::fs::write(&tmp, &body[..body.len().min(length)])?;
            if body.len() < length {
                return Err(val("The upload was cut short"));
            }
            if !crate::wsshare::is_package(&tmp) {
                return Err(val("That isn't a workspace file (.sccws): export one from Home on the other PC"));
            }
            crate::wsshare::import_package(&tmp, &self.workspaces, &self.library_dir, Some(&self.teams))
        })();
        let _ = std::fs::remove_file(&tmp);
        let result = r?;
        self.assets_rev.fetch_add(1, Ordering::SeqCst);
        self.changed();
        Ok(result)
    }

    pub fn send_workspace(&self, wid: &str, url: &str, key_: &str) -> R<Value> {
        let (path, name) = self.export_workspace(wid)?;
        let got = crate::wsshare::send(&path, url, &name, key_);
        let _ = std::fs::remove_file(&path);
        let got = got?;
        crate::log().info(format!("Sent the workspace {} to {}", name, url));
        Ok(got)
    }

    /// The SCC graphics that come with the engine, and which this workspace has.
    pub fn pack(&self) -> Vec<Value> {
        let have: std::collections::HashSet<String> =
            self.ws().with(|d| list(g(d, "compositions")).iter().map(|c| py::str_or_blank(g(c, "name"))).collect());
        list(g(&self.workspaces.starter_project(), "compositions"))
            .iter()
            .map(|c| {
                json!({"id": c["id"], "name": c["name"], "have": have.contains(&py::str_or_blank(g(c, "name"))),
                       "w": c.get("width").cloned().unwrap_or(json!(1920)), "h": c.get("height").cloned().unwrap_or(json!(1080))})
            })
            .collect()
    }

    /// Copies graphics from the SCC pack (all this workspace doesn't have, or ids) with their files.
    pub fn import_pack(&self, ids: &Value) -> Vec<Value> {
        let starter = self.workspaces.starter.clone();
        let project = self.workspaces.starter_project();
        let ws = self.ws();
        let have: std::collections::HashSet<String> = ws.with(|d| list(g(d, "compositions")).iter().map(|c| py::str_or_blank(g(c, "name"))).collect());
        let comps: Vec<Value> = list(g(&project, "compositions"))
            .iter()
            .filter(|c| if py::truthy(ids) { list(ids).contains(&c["id"]) } else { !have.contains(&py::str_or_blank(g(c, "name"))) })
            .cloned()
            .collect();
        for comp in &comps {
            if let Some(st) = &starter {
                crate::pack::copy_files(comp, st, &ws);
            }
            let mut c = comp.clone();
            c["id"] = json!(new_id("c"));
            ws.add_comp(Some(c), None);
        }
        if !comps.is_empty() {
            self.assets_rev.fetch_add(1, Ordering::SeqCst);
            crate::log().info(format!("Added {} graphic(s) from the SCC pack", comps.len()));
        }
        self.changed();
        comps.iter().map(|c| c["name"].clone()).collect()
    }

    // --- changes that touch several parts ----------------------------------

    /// "Save stats and export data": the match as it is now, kept on this PC.
    pub fn save_match(&self) -> R<Value> {
        let gl = self.global_config();
        let mut feeds = Map::new();
        for (n, f) in self.feeds.lock().iter() {
            feeds.insert(n.clone(), json!({"game": f.get("game").cloned().unwrap_or(json!("")), "rows": if py::truthy(g(f, "rows")) { f["rows"].clone() } else { json!([]) }}));
        }
        let cur = self.cur();
        let st = cur.stats.data();
        if !st.as_ref().is_some_and(py::truthy) && feeds.is_empty() && !(py::truthy(&gl["left"]["name"]) || py::truthy(&gl["right"]["name"])) {
            return Err(val("Nothing to save yet: set the teams on Global, or connect a game HUD for its stats"));
        }
        if let Some(rec) = self.already_saved(&gl, st.as_ref()) {
            // (saved by itself when it ended: not counted twice)
            let mut s = matchstats::summary(&rec);
            s["already"] = json!(true);
            return Ok(s);
        }
        let project = cur.ws.snapshot();
        let rec = self.matches.save(
            &gl,
            st.as_ref(),
            &feeds,
            &py::str_or_blank(g(&project, "name")),
            &tournaments::active_name(g(&project, "tournaments")),
        )?;
        crate::log().info(format!(
            "Saved the match stats: {} vs {} (map {})",
            py::pystr(&rec["left"]["name"]),
            py::pystr(&rec["right"]["name"]),
            py::pystr(&rec["map"])
        ));
        self.feeds_rev.fetch_add(1, Ordering::SeqCst);
        self.changed();
        Ok(matchstats::summary(&rec))
    }

    pub fn delete_match(&self, rid: &str) -> R<()> {
        self.forget_game(rid);
        self.matches.delete(rid)?;
        self.feeds_rev.fetch_add(1, Ordering::SeqCst);
        self.changed();
        Ok(())
    }

    pub fn clear_stats(&self) {
        self.cur().stats.clear();
        self.feeds_rev.fetch_add(1, Ordering::SeqCst);
        self.changed();
    }

    pub fn delete_comp(&self, cid: &str) {
        let cur = self.cur();
        cur.ws.delete_comp(cid);
        cur.live.forget(cid);
    }

    pub fn set_sources(&self, sources: &Value) -> R<()> {
        let Some(items) = sources.as_array() else { return Err(val("'sources' must be a list")) };
        let mut clean = vec![];
        let mut names = std::collections::HashSet::new();
        for s in items {
            let Some(so) = s.as_object() else { return Err(val("'str' object has no attribute 'items'")) };
            let mut s = Map::new();
            for (k, v) in so {
                if ["id", "name", "type", "url", "path", "sheet", "refresh"].contains(&k.as_str()) {
                    s.insert(k.clone(), v.clone());
                }
            }
            if !s.contains_key("id") {
                s.insert("id".into(), json!(new_id("s")));
            }
            let raw = s.get("name").filter(|v| py::truthy(v)).map(py::str_any).unwrap_or_else(|| "Data".into());
            let n: String = raw.chars().filter(|c| !"!{}#|".contains(*c)).collect();
            let n = n.trim().to_string();
            let mut name = if n.is_empty() { "Data".to_string() } else { n };
            let base = name.clone();
            let mut k = 2;
            while names.contains(&name.to_lowercase()) {
                name = format!("{} {}", base, k);
                k += 1;
            }
            names.insert(name.to_lowercase());
            s.insert("name".into(), json!(name));
            if !["gsheet", "file", "url"].contains(&g(&Value::Object(s.clone()), "type").as_str().unwrap_or("")) {
                return Err(val("A data source is a Google Sheet, a file or a web address"));
            }
            let r = s.get("refresh").cloned().unwrap_or(Value::Null);
            let f = if py::truthy(&r) {
                py::pyfloat(&r).ok_or_else(|| val(format!("could not convert string to float: {}", py::repr_value(&r))))?
            } else {
                5.0
            };
            s.insert("refresh".into(), py::clamp_py(f, &json!(1), &json!(3600)));
            clean.push(Value::Object(s));
        }
        let cur = self.cur();
        let old_ids: Vec<Value> = cur.ws.with(|d| list(g(d, "sources")).iter().map(|s| s["id"].clone()).collect());
        let new_ids: Vec<Value> = clean.iter().map(|s| s["id"].clone()).collect();
        cur.ws.set_sources(Value::Array(clean));
        for sid in old_ids.iter().filter(|i| !new_ids.contains(i)) {
            cur.sources.forget(&py::pystr(sid));
        }
        let src = cur.sources.clone();
        std::thread::Builder::new().name("gfx-sources-refresh".into()).spawn(move || src.refresh(None)).ok();
        Ok(())
    }

    pub fn add_sources(&self, new: &Value) -> R<()> {
        if py::truthy(new) {
            let mut all: Vec<Value> = self.ws().with(|d| list(g(d, "sources")).to_vec());
            all.extend(list(new).iter().cloned());
            self.set_sources(&Value::Array(all))?;
        }
        Ok(())
    }

    pub fn upload(&self, name: &str, body: &[u8], length: usize, fps: Option<f64>, graphic: bool, comp: Option<&str>) -> R<Value> {
        let name = py::basename(&name.replace('\\', "/")).to_string();
        if name.is_empty() {
            return Err(val("No file name"));
        }
        let cur = self.cur();
        let tmp_dir = cur.ws.folder.join(".uploads");
        std::fs::create_dir_all(&tmp_dir)?;
        let tmp = crate::util::mkstemp(Some(&tmp_dir), &py::splitext(&name).1)?;
        std::fs::write(&tmp, &body[..body.len().min(length)])?;
        if body.len() < length {
            let _ = std::fs::remove_file(&tmp);
            return Err(val("The upload was cut short"));
        }
        let result = cur.assets.add(&name, &tmp, fps, graphic, comp, None)?;
        self.add_sources(g(&result, "sources"))?;
        self.assets_rev.fetch_add(1, Ordering::SeqCst);
        self.changed();
        crate::log().info(format!("Added {}", name));
        Ok(result)
    }

    /// The file of a background loop ("assets/...", "library/..." or one in web/).
    pub fn loop_path(&self, src: &str) -> Option<PathBuf> {
        let src = src.split('?').next().unwrap_or("");
        if src.is_empty() || regex::Regex::new(r"^[a-z]+:").unwrap().is_match(src) {
            return None;
        }
        let p = if src.starts_with("assets/") || src.starts_with("library/") {
            self.cur().assets.path_of(src)
        } else {
            crate::config::safe_join(&crate::config::web_dir(), src)
        };
        p.filter(|p| p.is_file())
    }

    /// {"url"} of src in that colour, once it's made.
    pub fn coloured_loop(&self, src: &str, colour: &str, brightness: &str) -> Value {
        let b = py::parse_float(brightness).unwrap_or(1.6);
        let got = self.loops.get(self.loop_path(src).as_deref(), colour, b);
        match got.get("file") {
            Some(f) => json!({"url": format!("loops-coloured/{}", py::pystr(f))}),
            None => got,
        }
    }

    /// Starts making Global's background loop in its colour when that changes.
    fn colour_global_loop(&self, rows: &[Vec<String>]) {
        let d: HashMap<&str, &str> = rows.iter().skip(1).filter(|r| r.len() >= 2).map(|r| (r[0].as_str(), r[1].as_str())).collect();
        let pick = |k: &str, def: &str| d.get(k).filter(|v| !v.is_empty()).map(|v| v.to_string()).unwrap_or_else(|| def.to_string());
        let want = (pick("BG loop", ""), pick("BG loop colour", ""), pick("BG loop brightness", "1.6"));
        let mut w = self.loop_wanted.lock();
        if w.as_ref() == Some(&want) || want.0.is_empty() {
            return;
        }
        *w = Some(want.clone());
        let me = self.me.clone();
        std::thread::Builder::new()
            .name("gfx-loop-colour".into())
            .spawn(move || {
                if let Some(e) = me.upgrade() {
                    e.coloured_loop(&want.0, &want.1, &want.2);
                }
            })
            .ok();
    }

    pub fn stinger_cut(&self, src: &str) -> R<Option<i64>> {
        let path = self.cur().assets.path_of(src).filter(|p| p.is_file()).ok_or_else(|| val("No such video"))?;
        Ok(crate::media::stinger_cut(&path))
    }
}

/// `re.sub(r"[^\w\- ]+", "_", splitext(basename(filename))[0]) or fallback`.
pub fn safe_base(filename: &str, fallback: &str) -> String {
    let stem = py::stem(filename);
    let re = regex::Regex::new(r"[^\w\- ]+").unwrap();
    let b = re.replace_all(&stem, "_").to_string();
    if b.is_empty() {
        fallback.to_string()
    } else {
        b
    }
}

/// `platform.system()`.
pub fn platform() -> &'static str {
    if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "Darwin"
    } else {
        "Linux"
    }
}

/// Opens a folder in the PC's file browser.
pub fn open_folder(path: &Path) {
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}
