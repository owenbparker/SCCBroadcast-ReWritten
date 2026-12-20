//! Port of apps/lolhud/lolhud/state.py: turns raw Live Client data into the
//! numbers the HUD shows (`build_state` -> {"fields": flat dict for
//! CSV/vMix, "detail": extra structure}).

use crate::config::Dirs;
use crate::cooldowns::CooldownTracker;
use crate::gold::{self, DataDragon};
use crate::py::{fnum, int, round0, round_v, PyNum};
use regex::Regex;
use scc_core::pyjson::{py_str, truthy};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

pub const SIDES: [&str; 2] = ["left", "right"];

fn position_order(p: &str) -> i64 {
    match p {
        "TOP" => 0,
        "JUNGLE" => 1,
        "MIDDLE" => 2,
        "BOTTOM" => 3,
        "UTILITY" => 4,
        _ => 9,
    }
}

pub fn dragon_name(t: &str) -> String {
    match t {
        "Fire" => "Infernal",
        "Water" => "Ocean",
        "Earth" => "Mountain",
        "Air" => "Cloud",
        other => other,
    }
    .to_string()
}

/// Events known about but not needed.
pub const IGNORED_EVENTS: [&str; 10] = [
    "GameStart", "GameEnd", "MinionsSpawning", "FirstBlood", "FirstBrick", "ChampionKill", "Multikill", "Ace",
    "InhibRespawningSoon", "InhibRespawned",
];

/// `fmt_clock(seconds)`: "MM:SS".
pub fn fmt_clock(seconds: f64) -> String {
    let s = if seconds.is_nan() { 0 } else { (seconds.trunc() as i64).max(0) };
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// 'Turret_T1_L_03_A' / 'Barracks_T2_R1' -> the team that owned it.
fn structure_owner(name: &str) -> Option<&'static str> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r"(?i)_T(1|2|Order|Chaos)_").unwrap());
    let c = r.captures(name)?;
    let g = c[1].to_lowercase();
    Some(if g == "1" || g == "order" { "ORDER" } else { "CHAOS" })
}

fn other(team: &str) -> &'static str {
    if team == "ORDER" {
        "CHAOS"
    } else {
        "ORDER"
    }
}

fn team_static(t: &str) -> Option<&'static str> {
    match t {
        "ORDER" => Some("ORDER"),
        "CHAOS" => Some("CHAOS"),
        _ => None,
    }
}

/// `NameIndex`: any name a player can appear under in events -> their team.
pub struct NameIndex {
    team: HashMap<String, Value>,
}

impl NameIndex {
    pub fn new(players: &[Value]) -> NameIndex {
        let mut team = HashMap::new();
        for p in players {
            for key in ["riotIdGameName", "summonerName", "riotId"] {
                if let Some(v) = p.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    let t = p.get("team").cloned().unwrap_or(Value::Null);
                    team.insert(v.to_lowercase(), t.clone());
                    team.insert(v.split('#').next().unwrap_or("").to_lowercase(), t);
                }
            }
        }
        NameIndex { team }
    }

    /// The team ("ORDER" / "CHAOS" or whatever the game called it), or None.
    pub fn team_of(&self, name: Option<&Value>) -> Option<String> {
        let name = name.and_then(Value::as_str).filter(|s| !s.is_empty())?;
        let hit = self
            .team
            .get(&name.to_lowercase())
            .filter(|v| truthy(v))
            .or_else(|| self.team.get(&name.split('#').next().unwrap_or("").to_lowercase()).filter(|v| truthy(v)));
        if let Some(h) = hit {
            return Some(py_str(h));
        }
        if name.contains("T100") || name.contains("Order") {
            return Some("ORDER".into());
        }
        if name.contains("T200") || name.contains("Chaos") {
            return Some("CHAOS".into());
        }
        None
    }
}

#[derive(Clone, Debug, Default)]
pub struct Objectives {
    pub turrets: Value,
    pub inhibs: i64,
    pub grubs: Value,
    pub heralds: Value,
    pub barons: i64,
    pub atakhans: i64,
    pub dragons: Vec<String>,
    pub elders: i64,
    /// (the events' count, when the top bar's replaced it)
    pub turrets_events: Option<Value>,
}

impl Objectives {
    fn blank() -> Objectives {
        Objectives { turrets: json!(0), grubs: json!(0), heralds: json!(0), ..Default::default() }
    }
}

fn incr(v: &mut Value) {
    *v = json!(v.as_i64().unwrap_or(0) + 1);
}

#[derive(Clone, Debug, Default)]
pub struct Last {
    pub dragon: Option<f64>,
    pub baron: Option<f64>,
    pub elder: Option<f64>,
    pub herald: Option<f64>,
    pub grubs: Vec<f64>,
    /// (time as the event had it, team) of the game's first champion kill
    pub first_blood: Option<(Value, String)>,
    pub dragon_types: Vec<String>,
}

pub struct Tally {
    /// "ORDER", "CHAOS" (and any other team name the events credit)
    pub obj: Vec<(String, Objectives)>,
    pub last: Last,
    pub last_baron_team: Option<String>,
    pub last_elder_team: Option<String>,
    pub unknown: BTreeSet<String>,
}

impl Tally {
    pub fn get(&self, team: &str) -> &Objectives {
        &self.obj.iter().find(|(t, _)| t == team).expect("team").1
    }
    fn get_mut(&mut self, team: &str) -> Option<&mut Objectives> {
        self.obj.iter_mut().find(|(t, _)| t == team).map(|x| &mut x.1)
    }
}

fn event_time(ev: &Value) -> (f64, Value) {
    match ev.get("EventTime") {
        Some(v) if truthy(v) => (PyNum::of(v).f(), v.clone()),
        _ => (0.0, fnum(0.0)),
    }
}

/// `tally_events(events, names)`.
pub fn tally_events(events: &[Value], names: &NameIndex) -> Tally {
    let mut t = Tally {
        obj: vec![("ORDER".into(), Objectives::blank()), ("CHAOS".into(), Objectives::blank())],
        last: Last::default(),
        last_baron_team: None,
        last_elder_team: None,
        unknown: BTreeSet::new(),
    };
    let mut seen_ids: HashSet<String> = HashSet::new();
    for ev in events {
        if let Some(id) = ev.get("EventID").filter(|v| !v.is_null()) {
            if !seen_ids.insert(scc_core::pyjson::dumps(id)) {
                continue;
            }
        }
        let kind = ev.get("EventName").and_then(Value::as_str).unwrap_or("");
        let low = kind.to_lowercase();
        let (tm, traw) = event_time(ev);
        let killer_team = names.team_of(ev.get("KillerName"));

        if (kind == "FirstBlood" || kind == "ChampionKill") && t.last.first_blood.is_none() {
            let team = if kind == "FirstBlood" { names.team_of(ev.get("Recipient")) } else { killer_team.clone() };
            if let Some(team) = team {
                t.last.first_blood = Some((traw.clone(), team));
            }
        }
        let credit = |t: &mut Tally, team: &Option<String>, f: &dyn Fn(&mut Objectives)| {
            if let Some(team) = team {
                if t.get_mut(team).is_none() {
                    // (a team name the game made up: Python's dict KeyError would stop here)
                    return;
                }
                f(t.get_mut(team).unwrap());
            }
        };
        if kind == "TurretKilled" {
            let owner = structure_owner(ev.get("TurretKilled").and_then(Value::as_str).unwrap_or(""));
            let team = owner.map(|o| other(o).to_string()).or(killer_team.clone());
            credit(&mut t, &team, &|o| incr(&mut o.turrets));
        } else if kind == "InhibKilled" {
            let owner = structure_owner(ev.get("InhibKilled").and_then(Value::as_str).unwrap_or(""));
            let team = owner.map(|o| other(o).to_string()).or(killer_team.clone());
            credit(&mut t, &team, &|o| o.inhibs += 1);
        } else if kind == "DragonKill" {
            let dtype = ev.get("DragonType").map(|v| if v.is_string() { py_str(v) } else { py_str(v) }).unwrap_or_default();
            if dtype == "Elder" {
                t.last.elder = Some(tm);
                t.last_elder_team = killer_team.clone();
                credit(&mut t, &killer_team, &|o| o.elders += 1);
            } else {
                let name = dragon_name(&dtype);
                t.last.dragon_types.push(name.clone());
                credit(&mut t, &killer_team, &|o| o.dragons.push(name.clone()));
            }
            t.last.dragon = Some(tm);
        } else if kind == "BaronKill" {
            t.last.baron = Some(tm);
            t.last_baron_team = killer_team.clone();
            credit(&mut t, &killer_team, &|o| o.barons += 1);
        } else if kind == "HeraldKill" {
            t.last.herald = Some(tm);
            credit(&mut t, &killer_team, &|o| incr(&mut o.heralds));
        } else if low.contains("horde") || low.contains("grub") {
            t.last.grubs.push(tm);
            credit(&mut t, &killer_team, &|o| incr(&mut o.grubs));
        } else if low.contains("atakhan") {
            credit(&mut t, &killer_team, &|o| o.atakhans += 1);
        } else if !IGNORED_EVENTS.contains(&kind) {
            t.unknown.insert(kind.to_string());
            continue;
        } else {
            continue;
        }
        if (kind == "DragonKill"
            || kind == "BaronKill"
            || kind == "HeraldKill"
            || low.contains("horde")
            || low.contains("grub")
            || low.contains("atakhan"))
            && killer_team.is_none()
        {
            t.unknown.insert(format!(
                "{} by {} (team unknown)",
                kind,
                crate::py::repr(ev.get("KillerName").unwrap_or(&Value::Null))
            ));
        }
    }
    t
}

fn countdown(spawn_at: Option<f64>, now: f64) -> String {
    match spawn_at {
        None => String::new(),
        Some(s) => {
            let remaining = s - now;
            if remaining <= 0.0 {
                "LIVE".into()
            } else {
                fmt_clock(remaining + 0.999)
            }
        }
    }
}

fn tnum(timers: &Value, k: &str) -> f64 {
    timers.get(k).map(|v| PyNum::of(v).f()).unwrap_or(0.0)
}

fn grubs_spawn(kills: &[f64], now: f64, timers: &Value) -> Option<f64> {
    let per_wave = 3usize;
    let waves = int(timers.get("grubs_waves")).max(0) as usize;
    let n = kills.len();
    if n >= per_wave * waves || now >= tnum(timers, "grubs_despawn") {
        return None;
    }
    let wave_start = (n / per_wave) * per_wave;
    Some(if wave_start == 0 { tnum(timers, "grubs_first") } else { kills[wave_start - 1] + tnum(timers, "grubs_respawn") })
}

/// `asset_path(rel)`: absolute path on disk for vMix; leaves absolute paths and URLs alone.
pub fn asset_path(dirs: &Dirs, rel: &str) -> String {
    if rel.is_empty() || rel.starts_with("http://") || rel.starts_with("https://") || std::path::Path::new(rel).is_absolute() {
        return rel.to_string();
    }
    match dirs.web_file(rel) {
        Some(p) => p.to_string_lossy().into_owned(),
        None => crate::py::normpath(&dirs.web.join(rel).to_string_lossy()),
    }
}

pub fn screen_team(team: &str) -> &'static str {
    if team == "ORDER" {
        "blue"
    } else {
        "red"
    }
}

fn role_key(p: &str) -> Option<&'static str> {
    match p {
        "TOP" => Some("top"),
        "JUNGLE" => Some("jg"),
        "MIDDLE" => Some("mid"),
        "BOTTOM" => Some("adc"),
        "UTILITY" => Some("supp"),
        _ => None,
    }
}

pub const SEAT_ROLES: [&str; 5] = ["top", "jg", "mid", "adc", "supp"];
pub const TRINKETS: [i64; 5] = [3340, 3363, 3364, 3330, 3348];

fn is_trinket(id: Option<&Value>) -> bool {
    match id {
        Some(Value::Number(n)) => n.as_f64().map(|f| TRINKETS.iter().any(|t| *t as f64 == f)).unwrap_or(false),
        Some(Value::Bool(b)) => TRINKETS.contains(&(*b as i64)),
        _ => false,
    }
}

static EMPTY: OnceLock<Value> = OnceLock::new();
fn empty() -> &'static Value {
    EMPTY.get_or_init(|| json!({}))
}

fn g<'a>(v: &'a Value, k: &str) -> Option<&'a Value> {
    v.get(k)
}

/// `(x.get(k) or {})`.
fn sub<'a>(v: &'a Value, k: &str) -> &'a Value {
    match v.get(k) {
        Some(x) if truthy(x) => x,
        _ => empty(),
    }
}

/// `f"{s.get('kills', 0)}/{s.get('deaths', 0)}/{s.get('assists', 0)}"`.
fn kda(s: &Value) -> String {
    let p = |k: &str| s.get(k).map(py_str).unwrap_or_else(|| "0".into());
    format!("{}/{}/{}", p("kills"), p("deaths"), p("assists"))
}

pub type DD<'a> = Option<&'a Arc<DataDragon>>;

/// `scoreboard(team_players, game_time, ddragon, cfg, bars, side_team, tracker)`.
pub fn scoreboard(
    team_players: &[(&str, Vec<&Value>); 2],
    game_time: f64,
    dd: DD,
    cfg: &Value,
    bars: Option<&Value>,
    side_team: &[(&str, &str); 2],
    mut tracker: Option<&mut CooldownTracker>,
) -> Value {
    let mut players = Vec::new();
    let mut gold: Vec<Vec<f64>> = Vec::new();
    let passive = cfg.get("passive_gold_start").map(|v| PyNum::of(v).f()).unwrap_or(gold::PASSIVE_START);
    let items_mode = cfg.get("gold_mode").and_then(Value::as_str) == Some("items");
    for (si, (side, tp_all)) in team_players.iter().enumerate() {
        let st = side_team.iter().find(|(s, _)| s == side).map(|x| x.1).unwrap_or("ORDER");
        let colour = screen_team(st);
        let seen: Vec<Value> = bars
            .and_then(|b| b.get(colour))
            .filter(|v| truthy(v))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut tp: Vec<&Value> = tp_all.iter().take(5).copied().collect();
        while tp.len() < 5 {
            tp.push(empty());
        }
        let mut gs = Vec::new();
        for (seat, p) in tp.iter().enumerate() {
            let present = truthy(p);
            let s = sub(p, "scores");
            let gv = if present && items_mode {
                gold::item_value_f(p, dd.map(|d| &**d))
            } else if present {
                gold::estimate_player(p, game_time, passive).max(gold::item_value_f(p, dd.map(|d| &**d)))
            } else {
                0.0
            };
            gs.push(gv);
            let mut items = vec![String::new(); 6];
            let mut trinket = String::new();
            for it in g(p, "items").and_then(Value::as_array).map(|a| a.as_slice()).unwrap_or(&[]) {
                let icon = dd.map(|d| d.item_icon(it.get("itemID").unwrap_or(&Value::Null))).unwrap_or_default();
                let slot = it.get("slot");
                let slot_i = slot.and_then(|v| if v.is_i64() || v.is_u64() { v.as_i64() } else { None });
                let slot6 = slot.map(|v| v.as_f64() == Some(6.0)).unwrap_or(false);
                if slot6 || is_trinket(it.get("itemID")) {
                    trinket = icon;
                } else if let Some(si) = slot_i.filter(|s| (0..6).contains(s)).filter(|s| items[*s as usize].is_empty()) {
                    items[si as usize] = icon;
                } else if let Some(i) = items.iter().position(String::is_empty) {
                    items[i] = icon;
                }
            }
            let spells = sub(p, "summonerSpells");
            let spell = |k: &str| -> String {
                let Some(d) = dd else { return String::new() };
                let sp = sub(spells, k);
                let raw = match sp.get("rawDisplayName") {
                    Some(v) if truthy(v) => v.as_str().unwrap_or(""),
                    _ => sp.get("rawDescription").filter(|v| truthy(v)).and_then(Value::as_str).unwrap_or(""),
                };
                let disp = sp.get("displayName").and_then(Value::as_str).unwrap_or("");
                d.spell_icon_by_name(raw, disp)
            };
            let key = match dd {
                Some(d) if present => d.champion_key(p),
                _ => String::new(),
            };
            let spell_icons =
                if present { vec![spell("summonerSpellOne"), spell("summonerSpellTwo")] } else { vec![String::new(), String::new()] };
            let ult_icon = match dd {
                Some(d) if present => d.ult_icon(&key),
                _ => String::new(),
            };
            let icons = if present && seat < seen.len() {
                seen[seat].get("icons").filter(|v| truthy(v)).cloned().unwrap_or(json!({}))
            } else {
                json!({})
            };
            let who = (colour.to_string(), seat);
            let mut cds = json!({"spells": [null, null], "ult": null});
            let mut form: Option<String> = None;
            if let Some(tr) = tracker.as_deref_mut() {
                if truthy(&icons) {
                    let at = icons.get("at").and_then(Value::as_f64);
                    let sl = icons.get("spells").filter(|v| truthy(v));
                    let s0 = tr.cooldown(&who, 0, &spell_icons[0], sl.and_then(|v| v.get(0)), at, false);
                    let s1 = tr.cooldown(&who, 1, &spell_icons[1], sl.and_then(|v| v.get(1)), at, false);
                    cds["spells"] = json!([s0, s1]);
                    if int(p.get("level")) >= 6 {
                        cds["ult"] = tr.cooldown(&who, 2, &ult_icon, icons.get("ult"), at, true);
                    }
                    let version = dd.map(|d| d.version()).unwrap_or_else(|| "16.24.1".into());
                    form = tr.form(&who, &key, icons.get("face"), game_time, truthy(g(p, "isDead").unwrap_or(&Value::Null)), &version);
                }
            }
            let name = match g(p, "riotIdGameName") {
                Some(v) if truthy(v) => v.clone(),
                _ => json!(crate::py::s(g(p, "summonerName")).split('#').next().unwrap_or("").to_string()),
            };
            let dead = truthy(g(p, "isDead").unwrap_or(&Value::Null));
            let pos = g(p, "position").and_then(Value::as_str).unwrap_or("");
            let keystone = match dd {
                Some(d) => d.rune_icon(sub(sub(p, "runes"), "keystone").get("id").unwrap_or(&Value::Null)),
                None => String::new(),
            };
            let bar = |k: &str| -> Value {
                if present && seat < seen.len() {
                    seen[seat].get(k).cloned().unwrap_or(Value::Null)
                } else {
                    Value::Null
                }
            };
            players.push(json!({
                "name": name,
                "champion": g(p, "championName").cloned().unwrap_or(json!("")),
                "icon": match dd { Some(d) if present => d.champion_icon(p, form.as_deref()), _ => String::new() },
                "form": form,
                "ult": ult_icon,
                "cooldowns": cds,
                "level": int(g(p, "level")),
                "kda": if present { json!(kda(s)) } else { json!("") },
                "cs": if present { json!(int(g(s, "creepScore"))) } else { json!("") },
                "vision": if present { json!(int(g(s, "wardScore"))) } else { json!("") },
                "dead": dead,
                "respawn": if dead { round0(crate::py::float(g(p, "respawnTimer"))) } else { 0 },
                "items": items, "trinket": trinket,
                "spells": spell_icons,
                "keystone": keystone,
                "role": role_key(pos).unwrap_or(SEAT_ROLES[seat]),
                "gold": gv.trunc() as i64,
                "hp": bar("hp"),
                "mana": bar("mana"),
                "present": present,
            }));
        }
        let _ = si;
        gold.push(gs);
    }
    let diff: Vec<i64> = (0..5).map(|i| (gold[0][i] - gold[1][i]).trunc() as i64).collect();
    json!({"players": players, "gold_diff": diff})
}

/// `SeenObjectives`: when the top bar's dragon / grub / herald counters went
/// up (the game's events miss objectives now and then; the counters on
/// screen don't). A count that was already there when reading began has no
/// known time (None).
#[derive(Clone, Debug, Default)]
pub struct SeenObjectives {
    pub counts: HashMap<&'static str, Option<i64>>,
    pub times: HashMap<&'static str, Vec<Option<f64>>>,
    pub game_time: Option<f64>,
    /// (element, game time) from the "Dragon has spawned!" banner
    pub spawned: Option<(Option<String>, f64)>,
}

pub const SEEN_KEYS: [&str; 3] = ["dragons", "grubs", "heralds"];

impl SeenObjectives {
    pub fn new() -> SeenObjectives {
        let mut s = SeenObjectives::default();
        s.reset();
        s
    }

    pub fn reset(&mut self) {
        self.counts = SEEN_KEYS.iter().map(|k| (*k, None)).collect();
        self.times = SEEN_KEYS.iter().map(|k| (*k, Vec::new())).collect();
        self.game_time = None;
        self.spawned = None;
    }

    pub fn update(&mut self, screen_counts: &Value, game_time: f64) {
        if let Some(gt) = self.game_time {
            if game_time < gt - 5.0 {
                self.reset();
            }
        }
        self.game_time = Some(game_time.max(self.game_time.unwrap_or(0.0)));
        for key in SEEN_KEYS {
            let values: Vec<Option<i64>> = ["blue", "red"]
                .iter()
                .map(|c| sub(screen_counts, c).get(key).filter(|v| !v.is_null()).map(|v| int(Some(v))))
                .collect();
            if values.iter().any(Option::is_none) {
                continue;
            }
            let total: i64 = values.iter().map(|v| v.unwrap()).sum();
            let before = self.counts[key];
            let times = self.times.get_mut(key).unwrap();
            match before {
                None => *times = vec![None; total.max(0) as usize],
                Some(b) if total > b => times.extend(std::iter::repeat_n(Some(game_time), (total - b) as usize)),
                Some(b) if total < b => times.truncate(total.max(0) as usize),
                _ => {}
            }
            self.counts.insert(key, Some(total));
        }
    }

    /// When the last one went up, if known.
    pub fn latest(&self, key: &str) -> Option<f64> {
        self.times.get(key).and_then(|t| t.last().copied().flatten())
    }
}

/// What `build_state` reads besides the raw game and the settings.
#[derive(Default)]
pub struct Extra<'a> {
    pub ddragon: DD<'a>,
    pub screen_gold: Option<&'a Value>,
    pub screen_counts: Option<&'a Value>,
    pub seen_objectives: Option<&'a mut SeenObjectives>,
    pub screen_bars: Option<&'a Value>,
    pub cooldowns: Option<&'a mut CooldownTracker>,
}

fn add_obj_value(v: &Value) -> i64 {
    int(Some(v))
}

/// `build_state(raw, cfg, ddragon, screen_gold, screen_counts,
/// seen_objectives, screen_bars, cooldowns)`.
pub fn build_state(raw: Option<&Value>, cfg: &Value, dirs: &Dirs, mut x: Extra) -> Value {
    let connected = raw.is_some();
    let raw = raw.unwrap_or_else(|| empty());
    let players: Vec<Value> = raw.get("allPlayers").filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default();
    let events: Vec<Value> =
        sub(raw, "events").get("Events").filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default();
    let game_time = crate::py::float(sub(raw, "gameData").get("gameTime"));
    let dd = x.ddragon;

    let swap = truthy(cfg.get("swap_sides").unwrap_or(&Value::Null));
    let side_team: [(&str, &str); 2] = if swap { [("left", "CHAOS"), ("right", "ORDER")] } else { [("left", "ORDER"), ("right", "CHAOS")] };
    let team_of_side = |s: &str| side_team.iter().find(|(a, _)| *a == s).unwrap().1;

    let names = NameIndex::new(&players);
    let mut tally = tally_events(&events, &names);
    let timers = cfg.get("timers").cloned().unwrap_or(json!({}));
    let mut dragon_count: Vec<(String, Value)> = tally.obj.iter().map(|(t, o)| (t.clone(), json!(o.dragons.len()))).collect();
    if let (Some(counts), true) = (x.screen_counts, connected) {
        for (team, colour) in [("ORDER", "blue"), ("CHAOS", "red")] {
            let seen = sub(counts, colour);
            let o = tally.get_mut(team).unwrap();
            if let Some(v) = seen.get("grubs").filter(|v| !v.is_null()) {
                o.grubs = v.clone();
            }
            if let Some(v) = seen.get("heralds").filter(|v| !v.is_null()) {
                o.heralds = v.clone();
            }
            if let Some(v) = seen.get("dragons").filter(|v| !v.is_null()) {
                dragon_count.iter_mut().find(|(t, _)| t == team).unwrap().1 = v.clone();
            }
            if let Some(v) = seen.get("towers").filter(|v| !v.is_null()) {
                o.turrets_events = Some(o.turrets.clone());
                o.turrets = v.clone();
            }
        }
        if let Some(memo) = x.seen_objectives.as_deref_mut() {
            memo.update(counts, game_time);
        }
        let memo = x.seen_objectives.as_deref();
        let grubs_seen: i64 = tally.obj.iter().map(|(_, o)| add_obj_value(&o.grubs)).sum();
        let missing = grubs_seen - tally.last.grubs.len() as i64;
        if missing > 0 {
            let m = missing as usize;
            let times: Vec<Option<f64>> = memo.map(|mm| mm.times["grubs"].clone()).unwrap_or_default();
            let tail = &times[times.len().saturating_sub(m)..];
            let mut extra: Vec<f64> = tail.iter().filter_map(|t| *t).collect();
            extra.extend(std::iter::repeat_n(game_time, m));
            extra.truncate(m);
            tally.last.grubs.extend(extra);
            tally.last.grubs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        }
        let dragons_seen: i64 = dragon_count.iter().map(|(_, v)| int(Some(v))).sum();
        let events_dragons = tally.last.dragon_types.len() as i64;
        if dragons_seen > events_dragons {
            if let Some(l) = memo.and_then(|m| m.latest("dragons")) {
                tally.last.dragon = Some(tally.last.dragon.unwrap_or(0.0).max(l));
            }
        }
        if tally.last.herald.is_none() && tally.obj.iter().any(|(_, o)| truthy(&o.heralds)) {
            let l = memo.and_then(|m| m.latest("heralds")).filter(|v| *v != 0.0);
            tally.last.herald = Some(l.unwrap_or(game_time));
        }
    }

    let mut f = Map::new();
    f.insert("STATUS".into(), json!(if connected { "LIVE" } else { "WAITING" }));
    f.insert("TIMER".into(), json!(fmt_clock(game_time)));
    f.insert("GAME TIME SECONDS".into(), json!(game_time.trunc() as i64));

    let passive = cfg.get("passive_gold_start").map(|v| PyNum::of(v).f()).unwrap_or(gold::PASSIVE_START);
    let gold_mode = cfg.get("gold_mode").and_then(Value::as_str).unwrap_or("");
    let decimals = int(cfg.get("gold_decimals"));
    let sep = cfg.get("decimal_separator").and_then(Value::as_str).unwrap_or(".").to_string();
    let fmt_gold = |v: f64| gold::format_gold(v, decimals, &sep);
    let mut team_players: Vec<(&str, Vec<&Value>)> = Vec::new();
    let mut gold_raw: HashMap<&str, f64> = HashMap::new();
    for side in SIDES {
        let team = team_of_side(side);
        let mut tp: Vec<&Value> = players.iter().filter(|p| p.get("team").and_then(Value::as_str) == Some(team)).collect();
        tp.sort_by_key(|p| position_order(p.get("position").and_then(Value::as_str).unwrap_or("")));
        let o = tally.get(team).clone();
        let gr = if gold_mode == "manual" {
            crate::py::float(sub(cfg, "manual_gold").get(side))
        } else if let (true, Some(sg), true) = (gold_mode == "screen", x.screen_gold, connected) {
            crate::py::float(sg.get(screen_team(team)))
        } else {
            let estimate_mode = if gold_mode == "items" { "items" } else { "estimate" };
            let scale = cfg.get("gold_estimate_scale").map(|v| PyNum::of(v).f()).unwrap_or(1.0);
            gold::team_gold(&tp, game_time, estimate_mode, PyNum::of(&o.turrets).f(), o.barons as f64, dd.map(|d| &**d), scale, passive)
        };
        gold_raw.insert(side, gr);
        let team_cfg = sub(cfg, side);
        let s = side.to_uppercase();
        let tc = |k: &str| team_cfg.get(k).cloned().unwrap_or(Value::Null);
        f.insert(format!("TRI-CODE {}", s), tc("tricode"));
        f.insert(format!("TEAM NAME {}", s), tc("name"));
        f.insert(format!("LOGO {}", s), json!(asset_path(dirs, &crate::py::s(team_cfg.get("logo")))));
        f.insert(format!("COLOR {}", s), tc("color"));
        let kills = tp.iter().fold(PyNum::I(0), |acc, p| acc.add(PyNum::or0(sub(p, "scores").get("kills"))));
        f.insert(format!("KILLS {}", s), kills.to_value());
        f.insert(format!("TURRETS {}", s), o.turrets.clone());
        f.insert(format!("GOLD {}", s), json!(fmt_gold(gr)));
        f.insert(format!("GOLD RAW {}", s), json!(gr.trunc() as i64));
        f.insert(format!("VOID GRUB {}", s), o.grubs.clone());
        f.insert(format!("DRAGONS {}", s), dragon_count.iter().find(|(t, _)| t == team).unwrap().1.clone());
        f.insert(format!("DRAGON TYPES {}", s), json!(o.dragons.join(",")));
        f.insert(format!("ELDERS {}", s), json!(o.elders));
        f.insert(format!("HERALDS {}", s), o.heralds.clone());
        f.insert(format!("BARONS {}", s), json!(o.barons));
        f.insert(format!("ATAKHANS {}", s), json!(o.atakhans));
        f.insert(format!("INHIBS {}", s), json!(o.inhibs));
        f.insert(format!("SERIES WINS {}", s), tc("wins"));
        let best_of = cfg.get("best_of").cloned().unwrap_or(json!(3));
        let wins_needed = int(Some(&best_of)).div_euclid(2) + 1;
        let wins = PyNum::of(&tc("wins")).f();
        for i in 1..=wins_needed {
            let won = wins >= i as f64;
            f.insert(format!("BO{} {} {} WIN", py_str(&best_of), i, s), json!(won as i64));
            f.insert(
                format!("BO{} {} {}", py_str(&best_of), i, s),
                json!(asset_path(dirs, &format!("assets/pip_{}{}.png", side, if won { "_win" } else { "" }))),
            );
        }
        team_players.push((side, tp));
    }

    let diff = gold_raw["left"] - gold_raw["right"];
    let diff_text = format!("+{}", fmt_gold(diff.abs()));
    f.insert("GOLD DIFF LEFT".into(), json!(if diff >= 100.0 { diff_text.clone() } else { String::new() }));
    f.insert("GOLD DIFF RIGHT".into(), json!(if diff <= -100.0 { diff_text } else { String::new() }));

    let last = &tally.last;
    let mut next_dragon: Option<String> = last.dragon_types.get(2).cloned();
    let spawned = x.seen_objectives.as_deref().and_then(|m| m.spawned.clone());
    if next_dragon.is_none() {
        if let Some((Some(el), at)) = &spawned {
            if !el.is_empty() && el != "Elder" && *at >= last.dragon.unwrap_or(-1.0) {
                next_dragon = Some(el.clone());
            }
        }
    }
    let soul_taken = dragon_count.iter().any(|(_, v)| PyNum::of(v).f() >= 4.0);
    let dragon_spawn = match last.dragon {
        None => tnum(&timers, "dragon_first"),
        Some(d) => d + if soul_taken { tnum(&timers, "elder_respawn") } else { tnum(&timers, "dragon_respawn") },
    };
    let herald_gone = last.herald.is_some() || game_time >= tnum(&timers, "herald_despawn");
    let spawns: [(&str, Option<f64>); 5] = [
        ("grubs", grubs_spawn(&last.grubs, game_time, &timers)),
        ("dragon", if soul_taken { None } else { Some(dragon_spawn) }),
        ("herald", if herald_gone { None } else { Some(tnum(&timers, "herald_first")) }),
        ("elder", if soul_taken { Some(dragon_spawn) } else { None }),
        ("baron", Some(match last.baron { None => tnum(&timers, "baron_first"), Some(b) => b + tnum(&timers, "baron_respawn") })),
    ];
    let shown = cfg.get("objective_timers").cloned().unwrap_or(json!({}));
    let shown_on = |n: &str| shown.get(n).map(truthy).unwrap_or(true);
    let mut auto_hidden: Vec<&str> = Vec::new();
    if truthy(cfg.get("objective_timers_auto").unwrap_or(&Value::Null)) {
        let count = match cfg.get("objective_timers_auto_count") {
            Some(v) if truthy(v) => crate::py::int_strict(v).map(|c| c.clamp(1, 3)).unwrap_or(2),
            _ => 2,
        };
        let upcoming: Vec<&str> = ["grubs", "herald", "baron"]
            .into_iter()
            .filter(|n| spawns.iter().find(|(k, _)| k == n).unwrap().1.is_some() && shown_on(n))
            .collect();
        auto_hidden = upcoming.into_iter().skip(count as usize).collect();
    }
    for (name, spawn_at) in spawns {
        let on = connected && shown_on(name) && !auto_hidden.contains(&name);
        f.insert(format!("NEXT {}", name.to_uppercase()), json!(if on { countdown(spawn_at, game_time) } else { String::new() }));
    }
    f.insert("NEXT DRAGON IS ELDER".into(), json!(soul_taken as i64));

    let team_side = |team: &str| side_team.iter().find(|(_, t)| *t == team).map(|x| x.0);
    for (buff, at, holder_team, length) in [
        ("baron", last.baron, tally.last_baron_team.clone(), tnum(&timers, "baron_buff")),
        ("elder", last.elder, tally.last_elder_team.clone(), tnum(&timers, "elder_buff")),
    ] {
        let active = at.map(|a| game_time - a < length).unwrap_or(false);
        let holder = if active { holder_team.as_deref().and_then(team_side) } else { None };
        let u = buff.to_uppercase();
        f.insert(format!("{} BUFF SIDE", u), json!(holder.map(|h| h.to_uppercase()).unwrap_or_default()));
        f.insert(
            format!("{} BUFF TIME", u),
            json!(if holder.is_some() { fmt_clock(at.unwrap() + length - game_time) } else { String::new() }),
        );
    }

    // Players: 1-5 left, 6-10 right.
    let mut n = 0;
    for (side, tps) in &team_players {
        let est: Vec<f64> = tps.iter().map(|p| gold::estimate_player(p, game_time, passive).max(gold::item_value_f(p, dd.map(|d| &**d)))).collect();
        let total: f64 = est.iter().sum();
        let share = if total != 0.0 { gold_raw[side] / total } else { 0.0 };
        for i in 0..5 {
            n += 1;
            let p: &Value = tps.get(i).copied().unwrap_or_else(|| empty());
            let present = truthy(p);
            let s = sub(p, "scores");
            let name = match g(p, "riotIdGameName") {
                Some(v) if truthy(v) => v.clone(),
                _ => match g(p, "summonerName") {
                    Some(v) if truthy(v) => v.clone(),
                    _ => json!(""),
                },
            };
            f.insert(format!("P{} NAME", n), name);
            f.insert(format!("P{} CHAMPION", n), g(p, "championName").cloned().unwrap_or(json!("")));
            f.insert(format!("P{} CHAMPION ICON", n), json!(match dd { Some(d) if present => d.champion_icon(p, None), _ => String::new() }));
            f.insert(format!("P{} LEVEL", n), g(p, "level").cloned().unwrap_or(json!("")));
            f.insert(format!("P{} KDA", n), json!(if present { kda(s) } else { String::new() }));
            f.insert(format!("P{} CS", n), if present { g(s, "creepScore").cloned().unwrap_or(json!("")) } else { json!("") });
            f.insert(
                format!("P{} VISION", n),
                if present { json!(round0(PyNum::or0(g(s, "wardScore").filter(|v| truthy(v))).f())) } else { json!("") },
            );
            let gv = if present && i < est.len() { est[i] * share } else { 0.0 };
            f.insert(format!("P{} GOLD RAW", n), if present { json!(gv.trunc() as i64) } else { json!("") });
            f.insert(format!("P{} GOLD", n), json!(if present { fmt_gold(gv) } else { String::new() }));
            let dead = truthy(g(p, "isDead").unwrap_or(&Value::Null));
            f.insert(format!("P{} DEAD", n), json!(dead as i64));
            f.insert(format!("P{} RESPAWN", n), if dead { json!(int(g(p, "respawnTimer"))) } else { json!("") });
        }
    }

    // Who's in each seat (1 top ... 5 support), for the webcams, and the
    // players in the latest kill.
    let mut seat_of: HashMap<String, (&str, usize)> = HashMap::new();
    let mut roster = Map::new();
    for (side, tps) in &team_players {
        let mut list = Vec::new();
        for (i, p) in tps.iter().take(5).enumerate() {
            let i = i + 1;
            let raw_names: Vec<String> = ["riotIdGameName", "summonerName", "riotId"]
                .iter()
                .filter_map(|k| p.get(*k).filter(|v| truthy(v)).map(py_str))
                .collect();
            let mut nm: Vec<String> = Vec::new();
            for n in raw_names.iter().map(|n| n.split('#').next().unwrap_or("").to_string()).chain(raw_names.iter().cloned()) {
                if !nm.contains(&n) {
                    nm.push(n);
                }
            }
            for n in &nm {
                seat_of.insert(n.to_lowercase(), (side, i));
            }
            let rawc = p.get("rawChampionName").and_then(Value::as_str).unwrap_or("").replace("game_character_displayname_", "");
            let champion = if !rawc.is_empty() { json!(rawc) } else { p.get("championName").cloned().unwrap_or(json!("")) };
            list.push(json!({"slot": i, "name": nm.first().cloned().unwrap_or_default(), "names": nm,
                             "champion": champion,
                             "champion_name": p.get("championName").cloned().unwrap_or(json!("")),
                             "dead": truthy(p.get("isDead").unwrap_or(&Value::Null))}));
        }
        roster.insert(side.to_string(), Value::Array(list));
    }
    let mut fight = Value::Null;
    for e in events.iter().rev() {
        if e.get("EventName").and_then(Value::as_str) == Some("ChampionKill") {
            let mut fo = json!({"time": crate::py::float(e.get("EventTime")), "left": null, "right": null});
            for key in ["VictimName", "KillerName"] {
                let name = crate::py::s(e.get(key));
                let seat = seat_of.get(&name.to_lowercase()).or_else(|| seat_of.get(&name.split('#').next().unwrap_or("").to_lowercase()));
                if let Some((sd, sl)) = seat {
                    fo[*sd] = json!(sl);
                }
            }
            fight = fo;
            break;
        }
    }

    let sb_bars = if connected { x.screen_bars } else { None };
    let tracker = if connected { x.cooldowns.as_deref_mut() } else { None };
    let tp_arr: [(&str, Vec<&Value>); 2] = [team_players[0].clone(), team_players[1].clone()];
    let sb = scoreboard(&tp_arr, game_time, dd, cfg, sb_bars, &side_team, tracker);
    let first_blood = match &last.first_blood {
        Some((t, team)) => match team_side(team) {
            Some(side) => json!({"side": side, "time": round_v(t, 1)}),
            None => Value::Null,
        },
        None => Value::Null,
    };
    let mut tower_check = Map::new();
    for (t, o) in &tally.obj {
        if let Some(ev) = &o.turrets_events {
            tower_check.insert(screen_team(t).into(), json!([ev, o.turrets]));
        }
    }
    let gold_source = if gold_mode == "screen" && x.screen_gold.is_some() && connected {
        "screen".to_string()
    } else if gold_mode == "screen" {
        "estimate".to_string()
    } else {
        gold_mode.to_string()
    };
    let mut dragons = Map::new();
    for side in SIDES {
        dragons.insert(side.into(), json!(tally.get(team_of_side(side)).dragons));
    }
    let detail = json!({
        "connected": connected,
        "scoreboard": sb,
        "roster": roster,
        "fight": fight,
        "game_time": fnum(game_time),
        "side_team": {"left": team_of_side("left"), "right": team_of_side("right")},
        "dragons": dragons,
        "next_dragon": next_dragon,
        "first_blood": first_blood,
        "unknown_events": tally.unknown.iter().cloned().collect::<Vec<_>>(),
        "tower_check": tower_check,
        "turret_events": events.iter().filter(|e| e.get("EventName").and_then(Value::as_str) == Some("TurretKilled"))
            .map(|e| e.get("TurretKilled").cloned().unwrap_or(Value::Null)).collect::<Vec<_>>(),
        "gold_source": gold_source,
    });
    // Mega Gnar's picture, and cooldowns (seconds left, "" when up or unknown).
    if let Some(ps) = detail["scoreboard"]["players"].as_array() {
        for (i, sp) in ps.iter().enumerate() {
            let n = i + 1;
            if truthy(sp.get("form").unwrap_or(&Value::Null)) {
                f.insert(format!("P{} CHAMPION ICON", n), sp["icon"].clone());
            }
            let cds = sub(sp, "cooldowns");
            let spells = cds.get("spells").filter(|v| truthy(v)).cloned().unwrap_or(json!([null, null]));
            for (name, cd) in [("SPELL 1", spells.get(0).cloned()), ("SPELL 2", spells.get(1).cloned()), ("ULT", cds.get("ult").cloned())] {
                let cd = cd.unwrap_or(Value::Null);
                let v = if truthy(&cd) { cd.get("secs").filter(|s| truthy(s)).cloned().unwrap_or(json!("")) } else { json!("") };
                f.insert(format!("P{} {} COOLDOWN", n, name), v);
            }
        }
    }
    let _ = team_static;
    json!({"fields": f, "detail": detail})
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::config::defaults;

    pub fn load() -> Value {
        let p = scc_core::paths::resource_root().join("apps/lolhud/tests/fixtures/allgamedata.json");
        scc_core::pyjson::loads(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    pub fn cfg(changes: Value) -> Value {
        let mut c = defaults();
        for (k, v) in changes.as_object().unwrap() {
            c[k] = v.clone();
        }
        c
    }

    pub fn dirs() -> Dirs {
        Dirs::new(std::env::temp_dir().join("lolhud-test-none"), crate::config::web_dir())
    }

    fn fields(raw: Option<&Value>, c: &Value) -> Value {
        build_state(raw, c, &dirs(), Extra::default())["fields"].clone()
    }

    fn st(raw: Option<&Value>, c: &Value, x: Extra) -> Value {
        build_state(raw, c, &dirs(), x)
    }

    fn events_without(raw: &mut Value, names: &[&str]) {
        let ev: Vec<Value> = raw["events"]["Events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| !names.contains(&e["EventName"].as_str().unwrap_or("")))
            .cloned()
            .collect();
        raw["events"]["Events"] = json!(ev);
    }

    // (test_hud.py StateTests)
    #[test]
    fn top_bar_numbers() {
        let f = fields(Some(&load()), &cfg(json!({})));
        assert_eq!(f["TIMER"], "16:14");
        assert_eq!(f["KILLS LEFT"], 6);
        assert_eq!(f["KILLS RIGHT"], 3);
        assert_eq!(f["TURRETS LEFT"], 1);
        assert_eq!(f["TURRETS RIGHT"], 1);
        assert_eq!(f["VOID GRUB LEFT"], 2);
        assert_eq!(f["VOID GRUB RIGHT"], 1);
        assert_eq!(f["DRAGON TYPES LEFT"], "Infernal");
        assert_eq!(f["DRAGON TYPES RIGHT"], "Ocean");
        assert_eq!(f["HERALDS RIGHT"], 1);
    }

    #[test]
    fn swap_sides_puts_red_on_left() {
        let f = fields(Some(&load()), &cfg(json!({"swap_sides": true})));
        assert_eq!(f["KILLS LEFT"], 3);
        assert_eq!(f["VOID GRUB LEFT"], 1);
    }

    #[test]
    fn players_sorted_by_role() {
        let f = fields(Some(&load()), &cfg(json!({})));
        assert_eq!(f["P1 CHAMPION"], "Gnar");
        assert_eq!(f["P1 DEAD"], 1);
        assert_eq!(f["P1 RESPAWN"], 12);
        assert_eq!(f["P2 CHAMPION"], "Wukong");
        assert_eq!(f["P6 CHAMPION"], "K'Sante");
    }

    #[test]
    fn scoreboard_lines() {
        let mut d = gold::Dd { version: "15.20.1".into(), ..Default::default() };
        d.runes.insert("8010".into(), json!("perk-images/Styles/Precision/Conqueror/Conqueror.png"));
        for k in ["Gnar", "MonkeyKing", "KSante"] {
            d.ults.insert(k.into(), json!(format!("{}R.png", k)));
        }
        let dd = Arc::new(DataDragon::with(d));
        let mut raw = load();
        let p = &mut raw["allPlayers"][0];
        p["items"] = json!([{"itemID": 3071, "slot": 2, "price": 3000, "count": 1}, {"itemID": 3340, "slot": 6, "price": 0, "count": 1}]);
        p["summonerSpells"] = json!({"summonerSpellOne": {"rawDisplayName": "GeneratedTip_SummonerSpell_SummonerFlash_DisplayName"},
                                     "summonerSpellTwo": {"rawDisplayName": "GeneratedTip_SummonerSpell_SummonerSmite_DisplayName"}});
        p["runes"] = json!({"keystone": {"id": 8010}});
        let sb = st(Some(&raw), &cfg(json!({})), Extra { ddragon: Some(&dd), ..Default::default() })["detail"]["scoreboard"].clone();
        let ps = sb["players"].as_array().unwrap();
        assert_eq!(ps.len(), 10);
        let (top, jungle) = (&ps[0], &ps[1]);
        assert_eq!((top["champion"].as_str().unwrap(), top["dead"].as_bool().unwrap(), top["respawn"].as_i64().unwrap()), ("Gnar", true, 12));
        assert_eq!(top["role"], "top");
        assert!(top["ult"].as_str().unwrap().ends_with("/img/spell/GnarR.png"));
        assert_eq!(jungle["champion"], "Wukong");
        assert!(jungle["items"][2].as_str().unwrap().ends_with("/img/item/3071.png"));
        assert_eq!(jungle["items"][0], "");
        assert!(jungle["trinket"].as_str().unwrap().ends_with("/img/item/3340.png"));
        assert!(jungle["spells"][1].as_str().unwrap().ends_with("/img/spell/SummonerSmite.png"));
        assert!(jungle["keystone"].as_str().unwrap().ends_with("/cdn/img/perk-images/Styles/Precision/Conqueror/Conqueror.png"));
        assert_eq!((jungle["kda"].clone(), jungle["cs"].clone(), jungle["vision"].clone()), (json!("2/1/3"), json!(110), json!(10)));
        assert_eq!(sb["gold_diff"].as_array().unwrap().len(), 5);
        assert_eq!(sb["gold_diff"][1].as_i64().unwrap(), jungle["gold"].as_i64().unwrap() - ps[6]["gold"].as_i64().unwrap());
    }

    #[test]
    fn timers() {
        let f = fields(Some(&load()), &cfg(json!({})));
        assert_eq!(f["NEXT DRAGON"], "01:26");
        assert_eq!(f["NEXT BARON"], "03:46");
    }

    #[test]
    fn objectives_the_events_missed_start_their_timers() {
        let mut raw = load();
        events_without(&mut raw, &["DragonKill", "HordeKill", "HeraldKill"]);
        let mut seen = SeenObjectives::new();
        let c = cfg(json!({}));
        let at = |raw: &mut Value, seen: &mut SeenObjectives, t: f64, red_dragons: i64, blue_grubs: i64| -> Value {
            raw["gameData"]["gameTime"] = json!(t);
            let counts = json!({"blue": {"dragons": 0, "heralds": 0, "grubs": blue_grubs, "towers": null},
                                "red": {"dragons": red_dragons, "heralds": 0, "grubs": 0, "towers": null}});
            st(Some(raw), &c, Extra { screen_counts: Some(&counts), seen_objectives: Some(seen), ..Default::default() })["fields"].clone()
        };
        at(&mut raw, &mut seen, 600.0, 0, 0);
        at(&mut raw, &mut seen, 610.0, 1, 3);
        let f = at(&mut raw, &mut seen, 700.0, 1, 3);
        assert_eq!(f["NEXT DRAGON"], "03:30");
        assert_eq!(f["DRAGONS RIGHT"], 1);
        let first = at(&mut raw, &mut seen, 700.0, 1, 3)["NEXT GRUBS"].clone();
        let later = at(&mut raw, &mut seen, 710.0, 1, 3)["NEXT GRUBS"].clone();
        if truthy(&first) {
            assert_ne!(first, later);
        }
        let mut fresh = SeenObjectives::new();
        raw["gameData"]["gameTime"] = json!(700.0);
        let counts = json!({"blue": {"dragons": 0, "heralds": 0, "grubs": 0}, "red": {"dragons": 1, "heralds": 0, "grubs": 0}});
        let f = st(Some(&raw), &c, Extra { screen_counts: Some(&counts), seen_objectives: Some(&mut fresh), ..Default::default() })["fields"].clone();
        assert_eq!(f["NEXT DRAGON"], "LIVE");
        at(&mut raw, &mut seen, 100.0, 0, 0);
        assert!(seen.times["dragons"].is_empty());
    }

    #[test]
    fn dragon_from_its_spawn_banner_state() {
        let mut raw = load();
        events_without(&mut raw, &["DragonKill"]);
        let mut seen = SeenObjectives::new();
        seen.spawned = Some((Some("Infernal".into()), 300.0));
        raw["gameData"]["gameTime"] = json!(301.0);
        let c = cfg(json!({}));
        assert_eq!(st(Some(&raw), &c, Extra { seen_objectives: Some(&mut seen), ..Default::default() })["detail"]["next_dragon"], "Infernal");
        raw["events"]["Events"].as_array_mut().unwrap().push(
            json!({"EventID": 9999, "EventName": "DragonKill", "EventTime": 320.0, "DragonType": "Fire", "KillerName": "x"}),
        );
        raw["gameData"]["gameTime"] = json!(330.0);
        assert!(st(Some(&raw), &c, Extra { seen_objectives: Some(&mut seen), ..Default::default() })["detail"]["next_dragon"].is_null());
    }

    #[test]
    fn auto_objective_timers_show_the_next_two() {
        let mut raw = load();
        events_without(&mut raw, &["HordeKill", "HeraldKill", "BaronKill", "DragonKill"]);
        let events = raw["events"]["Events"].as_array().unwrap().clone();
        let mut c = cfg(json!({"objective_timers_auto": true}));
        let despawn = c["timers"]["grubs_despawn"].as_f64().unwrap();
        let shown = |raw: &mut Value, c: &Value, t: f64, extra: Vec<Value>| -> (Vec<&'static str>, bool) {
            raw["gameData"]["gameTime"] = json!(t);
            let mut ev = events.clone();
            ev.extend(extra);
            raw["events"]["Events"] = json!(ev);
            let f = fields(Some(raw), c);
            (["GRUBS", "HERALD", "BARON"].into_iter().filter(|n| truthy(&f[format!("NEXT {}", n)])).collect(), f["NEXT DRAGON"] != "")
        };
        assert_eq!(shown(&mut raw, &c, 120.0, vec![]), (vec!["GRUBS", "HERALD"], true));
        assert_eq!(shown(&mut raw, &c, despawn + 5.0, vec![]), (vec!["HERALD", "BARON"], true));
        let herald = vec![json!({"EventID": 9001, "EventName": "HeraldKill", "EventTime": 900.0, "KillerName": "x"})];
        assert_eq!(shown(&mut raw, &c, despawn + 30.0, herald), (vec!["BARON"], true));
        c["objective_timers_auto_count"] = json!(1);
        assert_eq!(shown(&mut raw, &c, 120.0, vec![]), (vec!["GRUBS"], true));
        c["objective_timers_auto_count"] = json!(3);
        assert_eq!(shown(&mut raw, &c, 120.0, vec![]), (vec!["GRUBS", "HERALD", "BARON"], true));
        c["objective_timers_auto_count"] = json!(2);
        c["objective_timers_auto"] = json!(false);
        assert_eq!(shown(&mut raw, &c, 120.0, vec![]), (vec!["GRUBS", "HERALD", "BARON"], true));
    }

    #[test]
    fn grubs_and_herald_timers() {
        let mut raw = load();
        raw["gameData"]["gameTime"] = json!(300.0);
        let two: Vec<Value> = raw["events"]["Events"].as_array().unwrap()[..2].to_vec();
        raw["events"]["Events"] = json!(two);
        let f = fields(Some(&raw), &cfg(json!({})));
        assert_eq!(f["NEXT GRUBS"], "03:00");
        assert_eq!(f["NEXT HERALD"], "10:00");
        assert_eq!(f["NEXT ELDER"], "");
        let f = fields(Some(&load()), &cfg(json!({})));
        assert_eq!(f["NEXT GRUBS"], "");
        assert_eq!(f["NEXT HERALD"], "");
    }

    #[test]
    fn elder_takes_over_after_soul() {
        let mut raw = load();
        for t in [300, 600, 900, 950] {
            raw["events"]["Events"].as_array_mut().unwrap().push(
                json!({"EventName": "DragonKill", "EventTime": t, "DragonType": "Fire", "KillerName": "DSG Aelune"}),
            );
        }
        raw["events"]["Events"].as_array_mut().unwrap().sort_by(|a, b| a["EventTime"].as_f64().partial_cmp(&b["EventTime"].as_f64()).unwrap());
        let f = fields(Some(&raw), &cfg(json!({})));
        assert_eq!(f["NEXT DRAGON"], "");
        assert_eq!(f["NEXT ELDER"], "05:36");
    }

    #[test]
    fn timers_can_be_switched_off() {
        let f = fields(Some(&load()), &cfg(json!({"objective_timers": {"baron": false}})));
        assert_eq!(f["NEXT BARON"], "");
        assert_eq!(f["NEXT DRAGON"], "01:26");
    }

    #[test]
    fn first_blood() {
        let d = st(Some(&load()), &cfg(json!({})), Extra::default())["detail"].clone();
        assert_eq!(d["first_blood"], json!({"side": "left", "time": 300.1}));
        let d = st(Some(&load()), &cfg(json!({"swap_sides": true})), Extra::default())["detail"].clone();
        assert_eq!(d["first_blood"]["side"], "right");
        let mut raw = load();
        events_without(&mut raw, &["FirstBlood", "ChampionKill"]);
        assert!(st(Some(&raw), &cfg(json!({})), Extra::default())["detail"]["first_blood"].is_null());
    }

    #[test]
    fn next_dragon_known_once_the_rift_forms() {
        let mut raw = load();
        events_without(&mut raw, &["DragonKill"]);
        let base = raw["events"]["Events"].as_array().unwrap().clone();
        let mut kills = Vec::new();
        for (i, kind) in ["Fire", "Water", "Chemtech", "Chemtech"].iter().enumerate() {
            kills.push(json!({"EventID": 900 + i, "EventName": "DragonKill", "EventTime": 400.0 + i as f64 * 300.0,
                              "DragonType": kind, "KillerName": "DSG Aelune"}));
            let mut ev = base.clone();
            ev.extend(kills.clone());
            raw["events"]["Events"] = json!(ev);
            let expected = if i < 2 { Value::Null } else { json!("Chemtech") };
            assert_eq!(st(Some(&raw), &cfg(json!({})), Extra::default())["detail"]["next_dragon"], expected);
        }
    }

    #[test]
    fn unknown_events_reported() {
        let d = st(Some(&load()), &cfg(json!({})), Extra::default())["detail"].clone();
        assert_eq!(d["unknown_events"], json!(["SomeFutureEvent"]));
    }

    #[test]
    fn gold_fields() {
        let f = fields(Some(&load()), &cfg(json!({})));
        assert!(f["GOLD RAW LEFT"].as_i64() > f["GOLD RAW RIGHT"].as_i64());
        assert!(f["GOLD DIFF LEFT"].as_str().unwrap().starts_with('+'));
        assert_eq!(f["GOLD DIFF RIGHT"], "");
        let m = fields(Some(&load()), &cfg(json!({"gold_mode": "manual", "manual_gold": {"left": 31012, "right": 28100}})));
        assert_eq!(m["GOLD LEFT"], "31.0K");
        assert_eq!(m["GOLD DIFF LEFT"], "+2.9K");
    }

    #[test]
    fn series_pips() {
        let mut c = cfg(json!({}));
        c["left"]["wins"] = json!(1);
        let f = fields(Some(&load()), &c);
        assert_eq!(f["BO3 1 LEFT WIN"], 1);
        assert_eq!(f["BO3 2 LEFT WIN"], 0);
        assert!(f["BO3 1 LEFT"].as_str().unwrap().ends_with("pip_left_win.png"));
    }

    #[test]
    fn waiting_when_no_game() {
        let f = fields(None, &cfg(json!({})));
        assert_eq!(f["STATUS"], "WAITING");
        assert_eq!(f["TIMER"], "00:00");
    }

    // (GoldTests)
    #[test]
    fn early_game_matches_2026_passive_gold() {
        let mut raw = load();
        raw["gameData"]["gameTime"] = json!(106.0);
        raw["events"]["Events"] = json!([]);
        for p in raw["allPlayers"].as_array_mut().unwrap() {
            p["scores"] = json!({"kills": 0, "deaths": 0, "assists": 0, "creepScore": 0});
            p["items"] = json!([]);
        }
        assert_eq!(fields(Some(&raw), &cfg(json!({})))["GOLD LEFT"], "3.2K");
    }

    // (SidebarTests.test_scoreboard_takes_the_bars_by_team)
    #[test]
    fn scoreboard_takes_the_bars_by_team() {
        let bars = json!({"blue": vec![json!({"hp": 0.5, "mana": 0.25}); 5], "red": vec![json!({"hp": 0.75, "mana": null}); 5]});
        let sb = st(Some(&load()), &cfg(json!({})), Extra { screen_bars: Some(&bars), ..Default::default() })["detail"]["scoreboard"]["players"].clone();
        assert_eq!((sb[0]["hp"].clone(), sb[0]["mana"].clone(), sb[5]["hp"].clone(), sb[5]["mana"].clone()), (json!(0.5), json!(0.25), json!(0.75), Value::Null));
        let sb = st(Some(&load()), &cfg(json!({"swap_sides": true})), Extra { screen_bars: Some(&bars), ..Default::default() })["detail"]["scoreboard"]["players"].clone();
        assert_eq!(sb[0]["hp"], 0.75);
        let sb = st(Some(&load()), &cfg(json!({})), Extra::default())["detail"]["scoreboard"]["players"].clone();
        assert!(sb[0]["hp"].is_null());
    }

    // (ScreenGoldTests)
    #[test]
    fn screen_values_used_by_team() {
        let sg = json!({"blue": 8000, "red": 8900});
        let f = st(Some(&load()), &cfg(json!({})), Extra { screen_gold: Some(&sg), ..Default::default() })["fields"].clone();
        assert_eq!((f["GOLD LEFT"].clone(), f["GOLD RIGHT"].clone(), f["GOLD DIFF RIGHT"].clone()), (json!("8.0K"), json!("8.9K"), json!("+0.9K")));
        let f = st(Some(&load()), &cfg(json!({"swap_sides": true})), Extra { screen_gold: Some(&sg), ..Default::default() })["fields"].clone();
        assert_eq!(f["GOLD RIGHT"], "8.0K");
    }

    #[test]
    fn player_gold_adds_up_to_the_team() {
        let sg = json!({"blue": 8000, "red": 8900});
        let f = st(Some(&load()), &cfg(json!({})), Extra { screen_gold: Some(&sg), ..Default::default() })["fields"].clone();
        let total: i64 = (1..=5).map(|n| f[format!("P{} GOLD RAW", n)].as_i64().unwrap()).sum();
        assert!((total - 8000).abs() <= 5);
        assert!(f["P1 GOLD"].as_str().unwrap().ends_with('K'));
        assert!(f["P1 VISION"].is_i64());
    }

    #[test]
    fn falls_back_to_estimate() {
        let s = st(Some(&load()), &cfg(json!({})), Extra::default());
        assert_eq!(s["detail"]["gold_source"], "estimate");
        assert!(s["fields"]["GOLD RAW LEFT"].as_i64().unwrap() > 0);
    }

    #[test]
    fn screen_counters_override_events() {
        let mut counts = json!({"blue": {"dragons": 2, "heralds": 1, "grubs": 0}, "red": {"dragons": 0, "heralds": 0, "grubs": 3}});
        let f = st(Some(&load()), &cfg(json!({})), Extra { screen_counts: Some(&counts), ..Default::default() })["fields"].clone();
        assert_eq!((f["DRAGONS LEFT"].clone(), f["HERALDS LEFT"].clone(), f["VOID GRUB LEFT"].clone()), (json!(2), json!(1), json!(0)));
        assert_eq!((f["DRAGONS RIGHT"].clone(), f["HERALDS RIGHT"].clone(), f["VOID GRUB RIGHT"].clone()), (json!(0), json!(0), json!(3)));
        counts["red"]["grubs"] = Value::Null;
        let f = st(Some(&load()), &cfg(json!({})), Extra { screen_counts: Some(&counts), ..Default::default() })["fields"].clone();
        assert_eq!(f["VOID GRUB RIGHT"], 1);
    }

    #[test]
    fn screen_towers_override_events() {
        let counts = json!({"blue": {"towers": 1}, "red": {"towers": 0}});
        let s = st(Some(&load()), &cfg(json!({})), Extra { screen_counts: Some(&counts), ..Default::default() });
        assert_eq!((s["fields"]["TURRETS LEFT"].clone(), s["fields"]["TURRETS RIGHT"].clone()), (json!(1), json!(0)));
        assert_eq!(s["detail"]["tower_check"], json!({"blue": [1, 1], "red": [1, 0]}));
    }

    #[test]
    fn repeated_events_count_once() {
        let mut raw = load();
        let again: Vec<Value> = raw["events"]["Events"].as_array().unwrap().iter().filter(|e| e["EventName"] == "TurretKilled").cloned().collect();
        raw["events"]["Events"].as_array_mut().unwrap().extend(again);
        let f = fields(Some(&raw), &cfg(json!({})));
        assert_eq!((f["TURRETS LEFT"].clone(), f["TURRETS RIGHT"].clone()), (json!(1), json!(1)));
    }

    #[test]
    fn screen_counters_end_timers() {
        let mut raw = load();
        let two: Vec<Value> = raw["events"]["Events"].as_array().unwrap()[..2].to_vec();
        raw["events"]["Events"] = json!(two);
        raw["gameData"]["gameTime"] = json!(950.0);
        let counts = json!({"blue": {"dragons": 0, "heralds": 1, "grubs": 0}, "red": {"dragons": 0, "heralds": 0, "grubs": 3}});
        let f = st(Some(&raw), &cfg(json!({})), Extra { screen_counts: Some(&counts), ..Default::default() })["fields"].clone();
        assert_eq!((f["NEXT GRUBS"].clone(), f["NEXT HERALD"].clone()), (json!(""), json!("")));
    }

    // (test_hud.py DemoTests)
    #[test]
    fn demo_estimate_is_close() {
        use crate::source::Source;
        let mut demo = crate::source::DemoSource::new(0.0, 1500.0, Some(4));
        let raw = demo.fetch().unwrap();
        let f = fields(Some(&raw), &cfg(json!({})));
        for (side, truth) in [("LEFT", demo.true_gold.0), ("RIGHT", demo.true_gold.1)] {
            let est = f[format!("GOLD RAW {}", side)].as_f64().unwrap();
            assert!((est - truth as f64).abs() / (truth as f64) < 0.15, "{} {} {}", side, est, truth);
        }
    }
}
