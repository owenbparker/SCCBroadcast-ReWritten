//! Port of apps/lolhud/lolhud/gold.py: team gold, and Data Dragon (item
//! prices, champions, summoner spells, runes, ultimates: the pictures).
//!
//! Riot's Live Client Data API does not report other players' gold, so the
//! HUD works it out one of three ways (set "gold_mode" in the control panel):
//!
//! - "estimate": models gold earned from game time, CS, kills, assists and
//!   objectives, never going below the value of the items a player holds.
//! - "items": the value of the items each player is holding (gold spent).
//! - "manual": numbers typed into the control panel.

use crate::net;
use parking_lot::{Mutex, RwLock};
use regex::Regex;
use scc_core::pyjson::{py_str, truthy};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

pub const DDRAGON: &str = "https://ddragon.leagueoflegends.com";
pub const CDRAGON: &str = "https://raw.communitydragon.org/latest";

fn cd_spells() -> String {
    format!("{}/game/data/spells/icons2d", CDRAGON)
}
fn cd_items() -> String {
    format!("{}/plugins/rcp-be-lol-game-data/global/default", CDRAGON)
}
pub const NOX_SPELLS: &str = "https://raw.githubusercontent.com/noxelisdev/LoL_DDragon/master/extras/summonerspells";

/// Summoner spells the live game can report that Data Dragon has no picture
/// for (upgraded forms).
pub fn special_spell(low: &str) -> Option<String> {
    Some(match low {
        "summonerteleportupgrade" => format!("{}/unleashed_teleport_new.png", cd_spells()),
        "summonersmiteavataroffensive" => format!("{}/1101_smite.png", NOX_SPELLS),
        "summonersmiteavatarutility" => format!("{}/1102_smite.png", NOX_SPELLS),
        "summonersmiteavatardefensive" => format!("{}/1103_smite.png", NOX_SPELLS),
        _ => return None,
    })
}

fn special_spell_name(display: &str) -> &'static str {
    match display {
        "unleashed teleport" => "summonerteleportupgrade",
        _ => "",
    }
}

/// Champions whose picture changes with a form the screen shows (see cooldowns.rs).
pub fn form_icon(key: &str, form: &str) -> Option<String> {
    if key == "Gnar" && form == "mega" {
        Some(format!("{}/game/assets/characters/gnarbig/hud/gnarbig_square.png", CDRAGON))
    } else {
        None
    }
}

pub const START_GOLD: f64 = 500.0;
pub const PASSIVE_PER_SEC: f64 = 2.04;
pub const PASSIVE_START: f64 = 35.0;
pub const GOLD_PER_CS: f64 = 21.0;
pub const GOLD_PER_KILL: f64 = 300.0;
pub const GOLD_PER_ASSIST: f64 = 75.0;
pub const TEAM_GOLD_PER_TURRET: f64 = 400.0;
pub const TEAM_GOLD_PER_BARON: f64 = 1500.0;

/// What Data Dragon told us (cached in ddragon_cache.json).
#[derive(Clone, Debug, Default)]
pub struct Dd {
    pub version: String,
    /// item id -> total price (a number, as Data Dragon has it)
    pub item_totals: Map<String, Value>,
    /// numeric key -> {"id": "MonkeyKing", "name": "Wukong"}
    pub champions: Map<String, Value>,
    /// numeric key -> image file name (SummonerFlash.png)
    pub spells: Map<String, Value>,
    /// rune id -> icon path
    pub runes: Map<String, Value>,
    /// champion id -> its R's image file name
    pub ults: Map<String, Value>,
    /// item id -> picture on CommunityDragon
    pub extra_items: Map<String, Value>,
}

/// `int(key or 0)` as a dict key (None for what int() would refuse).
pub fn int_key(v: &Value) -> Option<String> {
    match v {
        Value::Null => Some("0".into()),
        Value::Bool(b) => Some(if *b { "1" } else { "0" }.into()),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i.to_string())
            } else {
                n.as_f64().map(|f| (f.trunc() as i64).to_string())
            }
        }
        Value::String(s) if s.is_empty() => Some("0".into()),
        Value::String(s) => s.trim().parse::<i64>().ok().map(|i| i.to_string()),
        _ => None,
    }
}

/// `DataDragon`: item prices and the patch version for champion icons.
/// Downloaded in the background once at start-up and cached on disk.
pub struct DataDragon {
    pub dd: RwLock<Dd>,
    cache_path: PathBuf,
    ult_fetching: Mutex<HashSet<String>>,
    /// `{splitext(f).lower(): f}` of the spells (rebuilt when they change)
    known_spells: RwLock<Option<HashMap<String, String>>>,
    /// (id lower -> id, name -> id) for champion_key
    champ_index: RwLock<Option<(HashMap<String, String>, HashMap<String, String>)>>,
}

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

fn alnum_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| re("[^A-Za-z0-9]"))
}
fn alnum_low_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| re("[^a-z0-9]"))
}

impl DataDragon {
    /// Loads the cache; `refresh`: fetch Data Dragon in the background.
    pub fn new(cache_dir: &Path, refresh: bool) -> Arc<DataDragon> {
        let d = Arc::new(DataDragon {
            dd: RwLock::new(Dd { version: "15.20.1".into(), ..Default::default() }),
            cache_path: cache_dir.join("ddragon_cache.json"),
            ult_fetching: Mutex::new(HashSet::new()),
            known_spells: RwLock::new(None),
            champ_index: RwLock::new(None),
        });
        d.load_cache();
        if refresh {
            let w = Arc::downgrade(&d);
            let _ = std::thread::Builder::new().name("lol-ddragon".into()).spawn(move || {
                if let Some(d) = w.upgrade() {
                    d.refresh();
                }
            });
        }
        d
    }

    /// Data from memory (tests).
    pub fn with(dd: Dd) -> DataDragon {
        DataDragon {
            dd: RwLock::new(dd),
            cache_path: PathBuf::new(),
            ult_fetching: Mutex::new(HashSet::new()),
            known_spells: RwLock::new(None),
            champ_index: RwLock::new(None),
        }
    }

    fn load_cache(&self) {
        let Ok(text) = std::fs::read_to_string(&self.cache_path) else { return };
        let Ok(c) = scc_core::pyjson::loads(&text) else { return };
        // (a KeyError on "version" / "items" leaves everything as it was)
        let (Some(version), Some(items)) = (c.get("version"), c.get("items").and_then(Value::as_object)) else { return };
        let ints = |m: Option<&Value>| -> Option<Map<String, Value>> {
            let mut out = Map::new();
            for (k, v) in m.and_then(Value::as_object).cloned().unwrap_or_default() {
                out.insert(k.trim().parse::<i64>().ok()?.to_string(), v);
            }
            Some(out)
        };
        let Some(item_totals) = ints(Some(&Value::Object(items.clone()))) else { return };
        let (Some(champions), Some(spells), Some(runes), Some(extra)) =
            (ints(c.get("champions")), ints(c.get("spells")), ints(c.get("runes")), ints(c.get("extra_items")))
        else {
            return;
        };
        let mut dd = self.dd.write();
        dd.version = py_str(version);
        dd.item_totals = item_totals;
        dd.champions = champions;
        dd.spells = spells;
        dd.runes = runes;
        dd.ults = c.get("ults").and_then(Value::as_object).cloned().unwrap_or_default();
        dd.extra_items = extra;
        drop(dd);
        self.reindex();
    }

    fn reindex(&self) {
        *self.known_spells.write() = None;
        *self.champ_index.write() = None;
    }

    fn get_json(url: &str) -> Result<Value, net::NetErr> {
        net::loads(&net::get(net::web_agent(), url, &[], 10.0)?)
    }

    /// `_refresh()`: the latest patch's data, then saved.
    pub fn refresh(&self) {
        let got = (|| -> Option<(String, Map<String, Value>, Map<String, Value>, Map<String, Value>, Map<String, Value>)> {
            let version = py_str(Self::get_json(&format!("{}/api/versions.json", DDRAGON)).ok()?.get(0)?);
            let items = Self::get_json(&format!("{}/cdn/{}/data/en_US/item.json", DDRAGON, version)).ok()?;
            let mut totals = Map::new();
            for (k, v) in items.get("data")?.as_object()? {
                if !k.is_empty() && k.chars().all(|c| c.is_ascii_digit()) {
                    totals.insert(k.parse::<i64>().ok()?.to_string(), v.get("gold")?.get("total")?.clone());
                }
            }
            let champs = Self::get_json(&format!("{}/cdn/{}/data/en_US/champion.json", DDRAGON, version)).ok()?;
            let mut champions = Map::new();
            for c in champs.get("data")?.as_object()?.values() {
                let key = int_key(c.get("key")?)?;
                champions.insert(key, json!({"id": c.get("id")?, "name": c.get("name")?}));
            }
            let spells_j = Self::get_json(&format!("{}/cdn/{}/data/en_US/summoner.json", DDRAGON, version)).ok()?;
            let mut spells = Map::new();
            for sp in spells_j.get("data")?.as_object()?.values() {
                let k = sp.get("key").map(py_str).unwrap_or_default();
                if !k.is_empty() && k.chars().all(|c| c.is_ascii_digit()) {
                    spells.insert(k.parse::<i64>().ok()?.to_string(), sp.get("image")?.get("full")?.clone());
                }
            }
            let mut runes = Map::new();
            for tree in Self::get_json(&format!("{}/cdn/{}/data/en_US/runesReforged.json", DDRAGON, version)).ok()?.as_array()? {
                runes.insert(int_key(tree.get("id")?)?, tree.get("icon")?.clone());
                for slot in tree.get("slots").and_then(Value::as_array).cloned().unwrap_or_default() {
                    for r in slot.get("runes").and_then(Value::as_array).cloned().unwrap_or_default() {
                        runes.insert(int_key(r.get("id")?)?, r.get("icon")?.clone());
                    }
                }
            }
            Some((version, totals, champions, spells, runes))
        })();
        let Some((version, totals, champions, spells, runes)) = got else { return };
        let extra = (|| -> Option<Map<String, Value>> {
            let mut extra = Map::new();
            for it in Self::get_json(&format!("{}/v1/items.json", cd_items())).ok()?.as_array()? {
                let path = it.get("iconPath").map(|p| py_str(p).to_lowercase()).unwrap_or_default();
                let id = it.get("id").cloned().unwrap_or(Value::Null);
                let known = int_key(&id).map(|k| totals.contains_key(&k)).unwrap_or(false) && id.is_number();
                if !known && path.contains("/assets/") {
                    let rest = path.split_once("/assets/").map(|x| x.1).unwrap_or("");
                    extra.insert(int_key(&id)?, json!(format!("{}/assets/{}", cd_items(), rest)));
                }
            }
            Some(extra)
        })();
        {
            let mut dd = self.dd.write();
            if let Some(e) = extra {
                dd.extra_items = e;
            }
            if version != dd.version {
                dd.ults = Map::new();
            }
            dd.version = version;
            dd.item_totals = totals;
            dd.champions = champions;
            dd.spells = spells;
            dd.runes = runes;
        }
        self.reindex();
        self.save();
    }

    fn save(&self) {
        if self.cache_path.as_os_str().is_empty() {
            return;
        }
        let v = {
            let dd = self.dd.read();
            json!({"version": dd.version, "items": dd.item_totals, "champions": dd.champions, "spells": dd.spells,
                   "runes": dd.runes, "ults": dd.ults, "extra_items": dd.extra_items})
        };
        if let Some(p) = self.cache_path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let _ = std::fs::write(&self.cache_path, scc_core::pyjson::dumps(&v));
    }

    pub fn version(&self) -> String {
        self.dd.read().version.clone()
    }

    pub fn has_items(&self) -> bool {
        !self.dd.read().item_totals.is_empty()
    }

    /// The price Data Dragon has for an item (`item_totals.get(id)`).
    pub fn item_total(&self, id: &Value) -> Option<Value> {
        // (a dict lookup: only an int id matches)
        let k = match id {
            Value::Number(n) if n.as_i64().is_some() => n.as_i64().unwrap().to_string(),
            Value::Number(n) if n.as_f64().map(|f| f.fract() == 0.0).unwrap_or(false) => (n.as_f64().unwrap() as i64).to_string(),
            Value::Bool(b) => (*b as i64).to_string(),
            _ => return None,
        };
        self.dd.read().item_totals.get(&k).cloned()
    }

    /// `champion(key)`: name and images of a champion by its numeric id, or None.
    pub fn champion(&self, key: &Value) -> Option<Value> {
        let k = int_key(key)?;
        let dd = self.dd.read();
        let c = dd.champions.get(&k)?;
        if !truthy(c) {
            return None;
        }
        let cdn = format!("{}/cdn", DDRAGON);
        let id = py_str(c.get("id").unwrap_or(&Value::Null));
        Some(json!({"key": k.parse::<i64>().unwrap_or(0), "name": c.get("name").cloned().unwrap_or(Value::Null), "id": c.get("id").cloned().unwrap_or(Value::Null),
                    "square": format!("{}/{}/img/champion/{}.png", cdn, dd.version, id),
                    "loading": format!("{}/img/champion/loading/{}_0.jpg", cdn, id),
                    "splash": format!("{}/img/champion/splash/{}_0.jpg", cdn, id)}))
    }

    pub fn spell_icon(&self, key: &Value) -> String {
        let Some(k) = int_key(key) else { return String::new() };
        let dd = self.dd.read();
        match dd.spells.get(&k).filter(|v| truthy(v)) {
            Some(name) => format!("{}/cdn/{}/img/spell/{}", DDRAGON, dd.version, py_str(name)),
            None => String::new(),
        }
    }

    pub fn item_icon(&self, item_id: &Value) -> String {
        if !truthy(item_id) {
            return String::new();
        }
        let Some(k) = int_key(item_id) else { return String::new() };
        let dd = self.dd.read();
        if !dd.item_totals.is_empty() && !dd.item_totals.contains_key(&k) {
            if let Some(e) = dd.extra_items.get(&k) {
                return py_str(e);
            }
        }
        format!("{}/cdn/{}/img/item/{}.png", DDRAGON, dd.version, k)
    }

    fn known(&self) -> HashMap<String, String> {
        if let Some(k) = self.known_spells.read().as_ref() {
            return k.clone();
        }
        let dd = self.dd.read();
        let mut m = HashMap::new();
        for f in dd.spells.values() {
            let f = py_str(f);
            let stem = match f.rfind('.') {
                Some(i) if i > 0 => f[..i].to_string(),
                _ => f.clone(),
            };
            m.insert(stem.to_lowercase(), f);
        }
        *self.known_spells.write() = Some(m.clone());
        m
    }

    /// A summoner spell's icon from the live game's name for it.
    pub fn spell_icon_by_name(&self, raw: &str, display_name: &str) -> String {
        static R: OnceLock<Regex> = OnceLock::new();
        let r = R.get_or_init(|| re(r"(Summoner[A-Za-z0-9]+)_(?:DisplayName|Description)"));
        let name = match r.captures(raw) {
            Some(c) => c[1].to_string(),
            None => special_spell_name(&display_name.trim().to_lowercase()).to_string(),
        };
        if name.is_empty() {
            return String::new();
        }
        let low = name.to_lowercase();
        if let Some(s) = special_spell(&low) {
            return s;
        }
        let known = self.known();
        let version = self.version();
        if !known.is_empty() && !known.contains_key(&low) {
            for base in ["Teleport", "Smite", "Flash", "Heal", "Barrier", "Exhaust", "Dot", "Haste", "Boost", "Mana"] {
                let b = base.to_lowercase();
                if low.contains(&b) {
                    if let Some(f) = known.get(&format!("summoner{}", b)) {
                        return format!("{}/cdn/{}/img/spell/{}", DDRAGON, version, f);
                    }
                }
            }
        }
        let f = known.get(&low).cloned().unwrap_or_else(|| format!("{}.png", name));
        format!("{}/cdn/{}/img/spell/{}", DDRAGON, version, f)
    }

    pub fn rune_icon(&self, rune_id: &Value) -> String {
        let Some(k) = int_key(rune_id) else { return String::new() };
        let dd = self.dd.read();
        match dd.runes.get(&k).filter(|v| truthy(v)) {
            Some(icon) => format!("{}/cdn/img/{}", DDRAGON, py_str(icon)),
            None => String::new(),
        }
    }

    /// The champion's ultimate's icon; looked up in the background the first time ("" until then).
    pub fn ult_icon(self: &Arc<Self>, champ_key: &str) -> String {
        if champ_key.is_empty() {
            return String::new();
        }
        {
            let dd = self.dd.read();
            if let Some(name) = dd.ults.get(champ_key).filter(|v| truthy(v)) {
                return format!("{}/cdn/{}/img/spell/{}", DDRAGON, dd.version, py_str(name));
            }
        }
        let mut f = self.ult_fetching.lock();
        if !f.contains(champ_key) && !self.cache_path.as_os_str().is_empty() {
            f.insert(champ_key.to_string());
            let me = self.clone();
            let key = champ_key.to_string();
            let _ = std::thread::Builder::new().name("lol-ult".into()).spawn(move || me.fetch_ult(&key));
        }
        String::new()
    }

    fn fetch_ult(&self, key: &str) {
        let version = self.version();
        let got = (|| -> Option<Value> {
            let data = Self::get_json(&format!("{}/cdn/{}/data/en_US/champion/{}.json", DDRAGON, version, key)).ok()?;
            let first = data.get("data")?.as_object()?.values().next()?.clone();
            Some(first.get("spells")?.get(3)?.get("image")?.get("full")?.clone())
        })();
        if let Some(name) = got {
            self.dd.write().ults.insert(key.to_string(), name);
            self.save();
        }
        self.ult_fetching.lock().remove(key);
    }

    /// Data Dragon's id for a live player's champion (MonkeyKing for Wukong).
    pub fn champion_key(&self, player: &Value) -> String {
        let raw = player.get("rawChampionName").map(py_str_or).unwrap_or_default();
        let mut key = raw.rsplit('_').next().unwrap_or("").to_string();
        if key.is_empty() {
            key = player.get("championName").map(py_str).unwrap_or_default();
        }
        let key = alnum_re().replace_all(&key, "").to_string();
        let has = !self.dd.read().champions.is_empty();
        if has {
            let idx = {
                let cached = self.champ_index.read().clone();
                match cached {
                    Some(x) => x,
                    None => {
                        let dd = self.dd.read();
                        let mut ids = HashMap::new();
                        let mut names = HashMap::new();
                        for c in dd.champions.values() {
                            let id = py_str(c.get("id").unwrap_or(&Value::Null));
                            ids.insert(id.to_lowercase(), id.clone());
                            let n = py_str(c.get("name").unwrap_or(&Value::Null)).to_lowercase();
                            names.insert(alnum_low_re().replace_all(&n, "").to_string(), id);
                        }
                        drop(dd);
                        *self.champ_index.write() = Some((ids.clone(), names.clone()));
                        (ids, names)
                    }
                }
            };
            let name = player.get("championName").map(py_str_or).unwrap_or_default().to_lowercase();
            let name = alnum_low_re().replace_all(&name, "").to_string();
            if let Some(k) = idx.0.get(&key.to_lowercase()).filter(|s| !s.is_empty()) {
                return k.clone();
            }
            if let Some(k) = idx.1.get(&name).filter(|s| !s.is_empty()) {
                return k.clone();
            }
        }
        key
    }

    pub fn champion_icon(&self, player: &Value, form: Option<&str>) -> String {
        let key = self.champion_key(player);
        if let Some(f) = form.filter(|f| !f.is_empty()) {
            if let Some(i) = form_icon(&key, f) {
                return i;
            }
        }
        format!("{}/cdn/{}/img/champion/{}.png", DDRAGON, self.version(), key)
    }
}

/// `str(x or "")`.
fn py_str_or(v: &Value) -> String {
    if truthy(v) {
        py_str(v)
    } else {
        String::new()
    }
}

/// Python number arithmetic on JSON values: a number as f64 (bools count).
pub fn num(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::Bool(b) => *b as i64 as f64,
        _ => 0.0,
    }
}

/// `x or 0` for a JSON value, as a number.
pub fn num_or0(v: Option<&Value>) -> f64 {
    v.map(num).unwrap_or(0.0)
}

/// Whether a sum stays an int in Python (all ints).
fn is_int(v: &Value) -> bool {
    matches!(v, Value::Number(n) if n.is_i64() || n.is_u64()) || v.is_boolean()
}

/// `item_value(player, ddragon)`: what a player's items are worth. A number
/// (int when every price is an int, as in Python).
pub fn item_value(player: &Value, dd: Option<&DataDragon>) -> Value {
    let mut total_i: i64 = 0;
    let mut total_f: f64 = 0.0;
    let mut float = false;
    for item in player.get("items").and_then(Value::as_array).map(|a| a.as_slice()).unwrap_or(&[]) {
        let mut price = dd.and_then(|d| d.item_total(item.get("itemID").unwrap_or(&Value::Null)));
        if price.as_ref().map(Value::is_null).unwrap_or(true) {
            price = Some(item.get("price").filter(|p| truthy(p)).cloned().unwrap_or(json!(0)));
        }
        let price = price.unwrap();
        let count = item.get("count").filter(|c| truthy(c)).cloned().unwrap_or(json!(1));
        let count = if num(&count) >= 1.0 { count } else { json!(1) };
        if is_int(&price) && is_int(&count) && !float {
            total_i += num(&price) as i64 * num(&count) as i64;
        } else {
            if !float {
                total_f = total_i as f64;
                float = true;
            }
            total_f += num(&price) * num(&count);
        }
    }
    if float {
        json!(total_f)
    } else {
        json!(total_i)
    }
}

pub fn item_value_f(player: &Value, dd: Option<&DataDragon>) -> f64 {
    num(&item_value(player, dd))
}

/// `estimate_player(player, game_time, passive_start)`.
pub fn estimate_player(player: &Value, game_time: f64, passive_start: f64) -> f64 {
    let s = player.get("scores").cloned().unwrap_or(Value::Null);
    let g = |k: &str| num_or0(s.get(k));
    START_GOLD + PASSIVE_PER_SEC * (game_time - passive_start).max(0.0) + GOLD_PER_CS * g("creepScore") + GOLD_PER_KILL * g("kills")
        + GOLD_PER_ASSIST * g("assists")
}

/// `team_gold(...)`.
#[allow(clippy::too_many_arguments)]
pub fn team_gold(players: &[&Value], game_time: f64, mode: &str, turrets: f64, barons: f64, dd: Option<&DataDragon>, scale: f64, passive_start: f64) -> f64 {
    let held: f64 = players.iter().map(|p| item_value_f(p, dd)).sum();
    if mode == "items" {
        return held;
    }
    let per_player: f64 = players.iter().map(|p| estimate_player(p, game_time, passive_start).max(item_value_f(p, dd))).sum();
    let bonus = TEAM_GOLD_PER_TURRET * turrets + TEAM_GOLD_PER_BARON * barons;
    held.max((per_player + bonus) * scale)
}

/// `format_gold(amount, decimals, separator)`: 31.0K.
pub fn format_gold(amount: f64, decimals: i64, separator: &str) -> String {
    let d = decimals.max(0) as usize;
    let text = py_fixed(amount / 1000.0, d);
    text.replace('.', separator) + "K"
}

/// Python's `f"{x:.{d}f}"` (round half to even on the exact binary value,
/// which is what Rust's formatting does too).
pub fn py_fixed(x: f64, d: usize) -> String {
    let s = format!("{:.*}", d, x);
    if s.starts_with("-") && s[1..].chars().all(|c| c == '0' || c == '.') {
        // (Python keeps "-0.0")
        return s;
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format() {
        assert_eq!(format_gold(31000.0, 1, "."), "31.0K");
        assert_eq!(format_gold(31040.0, 1, ","), "31,0K");
        assert_eq!(format_gold(2500.0, 0, "."), "2K");
        assert_eq!(format_gold(12345.0, 2, "."), "12.35K");
    }

    // (test_hud.py GoldTests)
    #[test]
    fn early_game_matches_2026_passive_gold() {
        let p = json!({"scores": {"creepScore": 0, "kills": 0, "assists": 0}});
        let g = estimate_player(&p, 106.0, PASSIVE_START);
        assert!((g - (500.0 + 2.04 * 71.0)).abs() < 1e-9);
        assert_eq!(estimate_player(&p, 20.0, PASSIVE_START), 500.0);
    }

    fn dd() -> DataDragon {
        let mut d = Dd { version: "16.24.1".into(), ..Default::default() };
        d.spells.insert("4".into(), json!("SummonerFlash.png"));
        d.spells.insert("12".into(), json!("SummonerTeleport.png"));
        d.spells.insert("11".into(), json!("SummonerSmite.png"));
        d.champions.insert("56".into(), json!({"id": "Nocturne", "name": "Nocturne"}));
        d.champions.insert("9".into(), json!({"id": "Fiddlesticks", "name": "Fiddlesticks"}));
        d.champions.insert("62".into(), json!({"id": "MonkeyKing", "name": "Wukong"}));
        d.champions.insert("150".into(), json!({"id": "Gnar", "name": "Gnar"}));
        DataDragon::with(d)
    }

    // (test_cooldowns.py SpellIcons)
    #[test]
    fn spell_icons() {
        let d = dd();
        assert_eq!(
            d.spell_icon_by_name("GeneratedTip_SummonerSpell_S12_SummonerTeleportUpgrade_DisplayName", ""),
            special_spell("summonerteleportupgrade").unwrap()
        );
        assert_eq!(d.spell_icon_by_name("", "Unleashed Teleport"), special_spell("summonerteleportupgrade").unwrap());
        assert!(d.spell_icon_by_name("GeneratedTip_SummonerSpell_SummonerSmite_DisplayName", "").ends_with("/img/spell/SummonerSmite.png"));
        assert_eq!(
            d.spell_icon_by_name("GeneratedTip_SummonerSpell_SummonerSmiteAvatarOffensive_DisplayName", ""),
            special_spell("summonersmiteavataroffensive").unwrap()
        );
        assert!(d.spell_icon_by_name("GeneratedTip_SummonerSpell_S5_SummonerSmitePlayerGanker_DisplayName", "").ends_with("SummonerSmite.png"));
        assert_eq!(d.spell_icon_by_name("", ""), "");
    }

    #[test]
    fn champion_key_case() {
        let d = dd();
        assert_eq!(d.champion_key(&json!({"rawChampionName": "game_character_displayname_FiddleSticks", "championName": "Fiddlesticks"})), "Fiddlesticks");
        assert_eq!(d.champion_key(&json!({"rawChampionName": "game_character_displayname_MonkeyKing", "championName": "Wukong"})), "MonkeyKing");
        assert_eq!(d.champion_icon(&json!({"championName": "Gnar"}), Some("mega")), form_icon("Gnar", "mega").unwrap());
        assert_eq!(d.champion(&json!(62)).unwrap()["square"], "https://ddragon.leagueoflegends.com/cdn/16.24.1/img/champion/MonkeyKing.png");
        assert!(d.champion(&json!(0)).is_none());
    }

    // (test_cooldowns.py SpellIcons, as the Python asserts them)
    #[test]
    fn plain_and_upgraded_smite() {
        let d = dd();
        assert!(d.spell_icon_by_name("GeneratedTip_SummonerSpell_SummonerFlash_DisplayName", "").ends_with("/16.24.1/img/spell/SummonerFlash.png"));
        assert!(d.spell_icon_by_name("GeneratedTip_SummonerSpell_SummonerSmiteAvatarOffensive_DisplayName", "").contains("1101_smite"));
        assert!(d.spell_icon_by_name("GeneratedTip_SummonerSpell_S5_SummonerSmiteDuel_DisplayName", "").ends_with("/SummonerSmite.png"));
    }

    #[test]
    fn mega_gnar_picture() {
        let d = dd();
        let p = json!({"rawChampionName": "game_character_displayname_Gnar", "championName": "Gnar"});
        assert!(d.champion_icon(&p, Some("mega")).contains("gnarbig"));
        assert!(d.champion_icon(&p, None).ends_with("/champion/Gnar.png"));
        let f = json!({"rawChampionName": "game_character_displayname_FiddleSticks", "championName": "Fiddlesticks"});
        assert!(d.champion_icon(&f, None).ends_with("/champion/Fiddlesticks.png"));
    }

    #[test]
    fn item_values() {
        let p = json!({"items": [{"itemID": 1, "price": 300, "count": 2}, {"itemID": 2, "price": 0}]});
        assert_eq!(item_value(&p, None), json!(600));
        let p = json!({"items": [{"itemID": 1, "price": 30.5}]});
        assert_eq!(item_value(&p, None), json!(30.5));
    }
}
