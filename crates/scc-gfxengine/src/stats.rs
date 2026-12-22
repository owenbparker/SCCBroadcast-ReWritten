//! Port of apps/gfxengine/gfxengine/stats.py: the game's stats, the same way
//! whatever the game (the "Stats" data source), and the latest game's stats
//! kept in the workspace's stats.json.

use crate::py::{self, g, list};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::path::PathBuf;

pub const SIDES: [&str; 2] = ["left", "right"];
pub const LIVE_FOR: f64 = 10.0;

/// Each game's three numbers every player has.
pub fn base(game: &str) -> Option<[&'static str; 3]> {
    Some(match game {
        "lol" | "valorant" | "overwatch" | "cod" | "r6" | "cs2" => ["kills", "deaths", "assists"],
        "rl" => ["goals", "saves", "score"],
        _ => return None,
    })
}

/// (Team stats columns, Player stats rows) for a game.
pub fn layout(game: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match game {
        "lol" => (&["kda", "cs", "dmg"], &["kda", "cs", "dmg", "gold"]),
        "rl" => (&["goals", "saves", "score"], &["goals", "saves", "assists", "score"]),
        "overwatch" => (&["dmg", "kills", "deaths"], &["dmg", "kills", "deaths", "healing"]),
        "cod" => (&["kda", "dmg", "kd"], &["kills", "deaths", "assists", "dmg"]),
        "r6" => (&["eps", "kdl", "kost"], &["eps", "kdl", "entry", "kost"]),
        "cs2" => (&["kda", "adr", "kd"], &["kda", "adr", "hs", "kd"]),
        _ => (&["kills", "deaths", "assists"], &["kills", "deaths", "assists", "fk"]),
    }
}

pub fn name_of(k: &str) -> Option<&'static str> {
    Some(match k {
        "acs" => "ACS",
        "adr" => "ADR",
        "hs" => "HS%",
        "kda" => "K/D/A",
        "kd" => "K/D",
        "cs" => "CS",
        "vision" => "VISION",
        "gold" => "GOLD",
        "dmg" => "DMG",
        "healing" => "HEALING",
        "ntk" => "NON-TRADED KILLS",
        "streak" => "HIGHEST STREAK",
        "fk" => "FIRST KILLS",
        "eps" => "EPS",
        "kdl" => "K/D",
        "entry" => "ENTRY",
        "kost" => "KOST",
        "kpr" => "KPR",
        "plants" => "PLANT",
        _ => return None,
    })
}

/// The games there are HUDs for (code, name), in the Python's order.
pub const GAMES: [(&str, &str); 9] = [
    ("lol", "League of Legends"),
    ("valorant", "VALORANT"),
    ("rl", "Rocket League"),
    ("cod", "Call of Duty"),
    ("smash", "Super Smash Bros. Ultimate"),
    ("overwatch", "Overwatch"),
    ("r6", "Rainbow Six Siege"),
    ("cs2", "Counter-Strike 2"),
    ("eafc", "EA SPORTS FC"),
];

pub fn game_name(code: &str) -> Option<&'static str> {
    GAMES.iter().find(|(c, _)| *c == code).map(|(_, n)| *n)
}

fn int(v: &Value) -> i64 {
    py::int_loose(v)
}

fn get<'a>(f: &'a Value, k: &str) -> &'a Value {
    g(f, k)
}

/// `f.get(k) or d`.
fn or<'a>(v: &'a Value, d: &'a Value) -> Value {
    if py::truthy(v) {
        v.clone()
    } else {
        d.clone()
    }
}

/// `f.get(k, default)` (only a missing key takes the default).
fn get_or(f: &Value, k: &str, d: Value) -> Value {
    f.get(k).cloned().unwrap_or(d)
}

fn blank(v: &Value) -> bool {
    // str(v or "") == ""
    py::or_str(v).is_empty()
}

fn empty() -> Value {
    json!("")
}

fn lol(f: &Value) -> Map<String, Value> {
    let mut teams = Map::new();
    for (i, side) in SIDES.iter().enumerate() {
        let mut players = vec![];
        for n in 1..=5 {
            let p = n + i * 5;
            let kda = py::or_str(get(f, &format!("P{} KDA", p)));
            let mut parts: Vec<String> = kda.split('/').map(str::to_string).collect();
            parts.extend(["".into(), "".into(), "".into()]);
            let dmg_v = get(f, &format!("P{} DMG", p));
            players.push(json!({"name": or(get(f, &format!("P{} NAME", p)), &empty()),
                "character": or(get(f, &format!("P{} CHAMPION", p)), &empty()),
                "icon": py::or_str(get(f, &format!("P{} CHAMPION ICON", p))),
                "stats": [int(&json!(parts[0])), int(&json!(parts[1])), int(&json!(parts[2]))],
                "extra": get_or(f, &format!("P{} CS", p), empty()),
                "values": {"cs": int(get(f, &format!("P{} CS", p))), "vision": int(get(f, &format!("P{} VISION", p))),
                           "gold": int(get(f, &format!("P{} GOLD RAW", p))),
                           "dmg": if blank(dmg_v) { Value::Null } else { json!(int(dmg_v)) }}}));
        }
        teams.insert(side.to_string(), json!({"score": int(get(f, &format!("KILLS {}", side.to_uppercase()))), "players": players}));
    }
    teams
}

pub fn agent_icon(agent: &Value) -> String {
    let a = py::or_str(agent).trim().to_string();
    if !a.is_empty() && crate::config::web_dir().join("agents").join(format!("{}.png", a)).is_file() {
        format!("agents/{}.png", a)
    } else {
        String::new()
    }
}

/// A player's champion / agent picture.
pub fn icon(game: &str, p: &Value) -> String {
    let i = py::or_str(g(p, "icon"));
    if !i.is_empty() {
        return i;
    }
    if game == "valorant" {
        agent_icon(g(p, "character"))
    } else {
        String::new()
    }
}

/// Average combat score, estimated (a kill ~200, an assist 25, over the rounds).
pub fn acs_estimate(k: i64, a: i64, rounds: i64) -> i64 {
    if rounds != 0 {
        py::round0((200 * k + 25 * a) as f64 / rounds as f64)
    } else {
        0
    }
}

fn valorant(f: &Value) -> Map<String, Value> {
    let mut teams = Map::new();
    let rounds = int(get(f, "SCORE LEFT")) + int(get(f, "SCORE RIGHT"));
    for side in SIDES {
        let s = side.to_uppercase();
        let mut players = vec![];
        for n in 1..=5 {
            let k = int(get(f, &format!("{} P{} K", s, n)));
            let d = int(get(f, &format!("{} P{} D", s, n)));
            let a = int(get(f, &format!("{} P{} A", s, n)));
            let acs = get(f, &format!("{} P{} ACS", s, n));
            let fk_key = format!("{} P{} FK", s, n);
            let adr = get(f, &format!("{} P{} ADR", s, n));
            players.push(json!({"name": or(get(f, &format!("{} P{} NAME", s, n)), &empty()),
                "character": or(get(f, &format!("{} P{} AGENT", s, n)), &empty()),
                "icon": agent_icon(get(f, &format!("{} P{} AGENT", s, n))), "stats": [k, d, a],
                "extra": get_or(f, &format!("{} P{} CREDITS", s, n), empty()),
                "values": {"acs": if blank(acs) { json!(acs_estimate(k, a, rounds)) } else { json!(int(acs)) },
                           "fk": if f.get(&fk_key).is_some() { json!(int(&f[&fk_key])) } else { Value::Null },
                           "adr": if blank(adr) { Value::Null } else { json!(int(adr)) }}}));
        }
        teams.insert(side.into(), json!({"score": int(get(f, &format!("SCORE {}", s))), "players": players}));
    }
    teams
}

/// Assists, and the numbers only newer HUDs send (shots, demos, touches).
fn rl_values(f: &Value, k: &dyn Fn(&str) -> String) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("assists".into(), json!(int(get(f, &k("assists")))));
    for x in ["shots", "demos", "touches"] {
        let v = get(f, &k(x));
        if !v.is_null() && !blank_num(v) {
            m.insert(x.into(), json!(int(v)));
        }
    }
    m
}

fn rl(f: &Value) -> Map<String, Value> {
    let mut teams = Map::new();
    for side in SIDES {
        let players: Vec<Value> = (1..=4)
            .map(|n| {
                let k = |x: &str| format!("{}_p{}_{}", side, n, x);
                let name = or(get(f, &k("ign")), &or(get(f, &k("name")), &empty()));
                json!({"name": name, "character": "",
                    "stats": [int(get(f, &k("goals"))), int(get(f, &k("saves"))), int(get(f, &k("score")))],
                    "extra": get_or(f, &k("assists"), empty()), "values": Value::Object(rl_values(f, &k))})
            })
            .collect();
        teams.insert(side.into(), json!({"score": int(get(f, &format!("{}_goals", side))), "players": players}));
    }
    teams
}

fn overwatch(f: &Value) -> Map<String, Value> {
    let mut teams = Map::new();
    for side in SIDES {
        let players: Vec<Value> = (1..=5)
            .map(|n| {
                let k = |x: &str| format!("{}_p{}_{}", side, n, x);
                json!({"name": or(get(f, &k("name")), &empty()), "character": or(get(f, &k("hero")), &empty()),
                    "icon": py::or_str(get(f, &k("hero_icon"))),
                    "stats": [int(get(f, &k("kills"))), int(get(f, &k("deaths"))), int(get(f, &k("assists")))],
                    "extra": "", "values": {"dmg": int(get(f, &k("damage"))), "healing": int(get(f, &k("healing")))}})
            })
            .collect();
        teams.insert(side.into(), json!({"score": int(get(f, &format!("{}_score", side))), "players": players}));
    }
    teams
}

fn cod(f: &Value) -> Map<String, Value> {
    let mut teams = Map::new();
    let post = py::truthy(get(f, "postgame"));
    for side in SIDES {
        let players: Vec<Value> = (1..=5)
            .map(|n| {
                let k = |x: &str| format!("{}_p{}_{}", side, n, x);
                let name = if post { or(get(f, &k("ign")), &or(get(f, &k("name")), &empty())) } else { empty() };
                json!({"name": name, "character": "",
                    "stats": [int(get(f, &k("kills"))), int(get(f, &k("deaths"))), int(get(f, &k("assists")))],
                    "extra": "", "values": {"dmg": int(get(f, &k("damage"))), "ntk": int(get(f, &k("ntk"))),
                                            "streak": int(get(f, &k("streak")))}})
            })
            .collect();
        teams.insert(side.into(), json!({"score": int(get(f, &format!("{}_wins", side))), "players": players}));
    }
    teams
}

fn cs2(f: &Value) -> Map<String, Value> {
    let mut teams = Map::new();
    for side in SIDES {
        let players: Vec<Value> = (1..=5)
            .map(|n| {
                let k = |x: &str| format!("{}_p{}_{}", side, n, x);
                let opt = |x: &str| {
                    let v = get(f, &k(x));
                    if blank_num(v) { Value::Null } else { json!(int(v)) }
                };
                json!({"name": or(get(f, &k("name")), &empty()), "character": "", "steamid": py::or_str(get(f, &k("steamid"))),
                    "stats": [int(get(f, &k("kills"))), int(get(f, &k("deaths"))), int(get(f, &k("assists")))],
                    "extra": "", "values": {"adr": opt("adr"), "hs": opt("hs_pct"), "mvps": opt("mvps")}})
            })
            .collect();
        teams.insert(side.into(), json!({"score": int(get(f, &format!("{}_score", side))), "players": players}));
    }
    teams
}

/// Not there, or sent blank: a number the HUD couldn't read (a 0 is a number).
fn blank_num(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        _ => false,
    }
}

/// The names of the HUD's fields behind a player's three main numbers and
/// the game's own, for telling the ones it couldn't read.
fn number_fields(game: &str, side: usize, n: usize) -> Vec<(&'static str, String)> {
    let s = SIDES[side];
    let at = |pairs: &[(&'static str, &str)]| -> Vec<(&'static str, String)> { pairs.iter().map(|(k, x)| (*k, format!("{}_p{}_{}", s, n, x))).collect() };
    match game {
        "lol" => {
            let p = n + side * 5;
            vec![("kda", format!("P{} KDA", p)), ("cs", format!("P{} CS", p)), ("vision", format!("P{} VISION", p)), ("gold", format!("P{} GOLD RAW", p))]
        }
        "valorant" => ["K", "D", "A"].iter().zip(["kills", "deaths", "assists"]).map(|(x, k)| (k, format!("{} P{} {}", s.to_uppercase(), n, x))).collect(),
        "rl" => at(&[("goals", "goals"), ("saves", "saves"), ("score", "score"), ("assists", "assists")]),
        "overwatch" => at(&[("kills", "kills"), ("deaths", "deaths"), ("assists", "assists"), ("dmg", "damage"), ("healing", "healing")]),
        "cod" => at(&[("kills", "kills"), ("deaths", "deaths"), ("assists", "assists"), ("dmg", "damage"), ("ntk", "ntk"), ("streak", "streak")]),
        "r6" | "cs2" => at(&[("kills", "kills"), ("deaths", "deaths"), ("assists", "assists")]),
        _ => vec![],
    }
}

/// `read`, with each named player's numbers the HUD couldn't read listed in
/// "missing" (only on a player missing some): averages leave those out,
/// where the graphics count them as 0.
pub fn read_marked(game: &str, fields: &Value) -> Option<Value> {
    let mut st = read(game, fields)?;
    for (i, side) in SIDES.iter().enumerate() {
        let Some(players) = st[*side]["players"].as_array_mut() else { continue };
        for (n, p) in players.iter_mut().enumerate() {
            if !py::truthy(&p["name"]) {
                continue;
            }
            let mut missing: Vec<&str> = vec![];
            for (k, field) in number_fields(game, i, n + 1) {
                if blank_num(g(fields, &field)) {
                    if k == "kda" {
                        missing.extend(["kills", "deaths", "assists"]);
                    } else {
                        missing.push(k);
                    }
                }
            }
            if !missing.is_empty() {
                p["missing"] = json!(missing);
            }
        }
    }
    Some(st)
}

/// Was this number of a saved player's never read?
pub fn is_missing(p: &Value, key: &str) -> bool {
    list(g(p, "missing")).iter().any(|k| k == key)
}

fn op_icon(name: &str) -> String {
    let low = name.to_lowercase().replace(['ä', 'ã'], "a");
    let s: String = low.chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect();
    if !s.is_empty() && crate::config::web_dir().join("ops").join(format!("{}.png", s)).is_file() {
        format!("ops/{}.png", s)
    } else {
        String::new()
    }
}

fn r6(f: &Value) -> Map<String, Value> {
    let mut teams = Map::new();
    let secs = match int(get(f, "ops_secs")) {
        0 => 5,
        n => n,
    };
    for side in SIDES {
        let mut players = vec![];
        for n in 1..=5 {
            let k = format!("{}_p{}", side, n);
            let kk = |x: &str| format!("{}_{}", k, x);
            let ops: Vec<String> =
                py::or_str(get(f, &kk("ops"))).split(',').map(|o| o.trim().to_string()).filter(|o| !o.is_empty()).collect();
            let icons: Vec<String> = ops.iter().map(|o| op_icon(o)).filter(|i| !i.is_empty()).collect();
            let icon = if icons.len() == 1 {
                icons[0].clone()
            } else if !icons.is_empty() {
                format!("cycle:{}:{}", secs, icons.join("|"))
            } else {
                String::new()
            };
            let (kills, deaths) = (int(get(f, &kk("kills"))), int(get(f, &kk("deaths"))));
            players.push(json!({"name": or(get(f, &kk("ign")), &empty()), "character": ops.join(", "), "icon": icon,
                "stats": [kills, deaths, int(get(f, &kk("assists")))], "extra": "",
                "values": {"eps": int(get(f, &kk("eps"))), "kdl": format!("{}-{}", kills, deaths),
                           "entry": format!("{}/{}", int(get(f, &kk("entry_kills"))), int(get(f, &kk("entry_deaths")))),
                           "kost": or(get(f, &kk("kost")), &json!("0%")), "kpr": or(get(f, &kk("kpr")), &json!("0.00")),
                           "plants": int(get(f, &kk("plants"))),
                           "_ek": int(get(f, &kk("entry_kills"))), "_ed": int(get(f, &kk("entry_deaths"))),
                           "_kost": int(get(f, &kk("kost_rounds"))), "_rounds": int(get(f, &kk("rounds")))}}));
        }
        teams.insert(side.into(), json!({"score": int(get(f, &format!("{}_wins", side))), "players": players}));
    }
    teams
}

/// A HUD's fields -> {"game", "titles", "left"/"right": {"score", "players"}}, or
/// None if they have no players.
pub fn read(game: &str, fields: &Value) -> Option<Value> {
    let e = py::obj();
    let f = if fields.is_object() { fields } else { &e };
    let teams = match game {
        "lol" => lol(f),
        "valorant" => valorant(f),
        "rl" => rl(f),
        "overwatch" => overwatch(f),
        "cod" => cod(f),
        "r6" => r6(f),
        "cs2" => cs2(f),
        _ => return None,
    };
    if !SIDES.iter().any(|s| list(&teams[*s]["players"]).iter().any(|p| py::truthy(&p["name"]))) {
        return None;
    }
    let mut out = Map::new();
    out.insert("game".into(), json!(game));
    out.insert("titles".into(), json!(base(game).unwrap().iter().map(|k| k.to_uppercase()).collect::<Vec<_>>()));
    for (k, v) in teams {
        out.insert(k, v);
    }
    Some(Value::Object(out))
}

/// `_kd(k, d)`.
pub fn kd(k: i64, d: i64) -> String {
    if d != 0 {
        format!("{:.2}", k as f64 / d as f64)
    } else if k != 0 {
        format!("{:.2}", k as f64)
    } else {
        "0.00".into()
    }
}

fn gold(v: i64) -> String {
    if v != 0 {
        format!("{:.1}K", v as f64 / 1000.0)
    } else {
        "0".into()
    }
}

pub fn pstat(p: &Value, i: usize) -> i64 {
    p["stats"].get(i).and_then(Value::as_i64).unwrap_or_else(|| py::int_loose(p["stats"].get(i).unwrap_or(&Value::Null)))
}

/// A player's numbers by name: the three every game has, and the game's own.
pub fn values(game: &str, p: &Value) -> Map<String, Value> {
    let mut v = Map::new();
    let keys = base(game).unwrap_or(["kills", "deaths", "assists"]);
    for (k, x) in keys.iter().zip(list(&p["stats"])) {
        v.insert(k.to_string(), x.clone());
    }
    if let Some(vals) = p.get("values").and_then(Value::as_object) {
        for (k, x) in vals {
            v.insert(k.clone(), x.clone());
        }
    }
    if game == "lol" && p.get("values").is_none() {
        v.insert("cs".into(), json!(py::int_loose(g(p, "extra"))));
        v.insert("dmg".into(), Value::Null);
    }
    let (k, d, a) = (pstat(p, 0), pstat(p, 1), pstat(p, 2));
    v.insert("kda".into(), json!(format!("{}/{}/{}", k, d, a)));
    v.insert("kd".into(), json!(kd(k, d)));
    v
}

pub fn is_int(v: &Value) -> bool {
    v.is_i64() || v.is_u64()
}

/// `_show(key, v)`.
pub fn show(key: &str, v: Option<&Value>) -> String {
    let v = match v {
        None | Some(Value::Null) => return "–".into(),
        Some(v) => v,
    };
    if key == "dmg" && v.as_str() == Some("") {
        return "–".into();
    }
    if let Value::Bool(b) = v {
        // (isinstance(True, int): str of it)
        return if *b { "True".into() } else { "False".into() };
    }
    if !is_int(v) {
        return py::pystr(v);
    }
    let n = v.as_i64().unwrap_or(0);
    match key {
        "gold" => gold(n),
        "dmg" | "healing" => py::thousands(n),
        _ => n.to_string(),
    }
}

fn vint(x: &Map<String, Value>, k: &str) -> i64 {
    // int(x.get(k) or 0)
    match x.get(k) {
        Some(v) if py::truthy(v) => py::pyint(v).unwrap_or(0),
        _ => 0,
    }
}

/// Rates, where a team's number is its players' average.
pub fn per_player(key: &str) -> bool {
    matches!(key, "adr" | "hs" | "acs")
}

pub fn total(key: &str, players: &[Value], game: &str) -> String {
    let vals: Vec<Map<String, Value>> = players.iter().filter(|p| py::truthy(&p["name"])).map(|p| values(game, p)).collect();
    let sum = |i: usize| players.iter().map(|p| pstat(p, i)).sum::<i64>();
    if game == "r6" && ["eps", "kdl", "entry", "kost", "kpr"].contains(&key) {
        let rounds: i64 = vals.iter().map(|x| vint(x, "_rounds")).sum();
        return match key {
            "kdl" => format!("{}-{}", sum(0), sum(1)),
            "entry" => format!("{}/{}", vals.iter().map(|x| vint(x, "_ek")).sum::<i64>(), vals.iter().map(|x| vint(x, "_ed")).sum::<i64>()),
            "kost" => {
                if !vals.is_empty() && vals.iter().all(|x| x.get("kost").map(py::pystr).as_deref() == Some("-")) {
                    "-".into()
                } else if rounds != 0 {
                    format!("{}%", py::round0(100.0 * vals.iter().map(|x| vint(x, "_kost")).sum::<i64>() as f64 / rounds as f64))
                } else {
                    "0%".into()
                }
            }
            "kpr" => {
                if rounds != 0 {
                    format!("{:.2}", sum(0) as f64 / rounds as f64 * vals.len() as f64)
                } else {
                    "0.00".into()
                }
            }
            _ => {
                if rounds != 0 {
                    py::round0(vals.iter().map(|x| vint(x, "eps") * vint(x, "_rounds")).sum::<i64>() as f64 / rounds as f64).to_string()
                } else {
                    "0".into()
                }
            }
        };
    }
    if key == "kda" {
        return format!("{}/{}/{}", sum(0), sum(1), sum(2));
    }
    if key == "kd" {
        return kd(sum(0), sum(1));
    }
    if !vals.is_empty() && vals.iter().all(|x| x.get(key).map(Value::is_null).unwrap_or(true)) {
        return show(key, None);
    }
    let sum_v = vals.iter().map(|x| vint(x, key)).sum::<i64>();
    if per_player(key) {
        // (a rate: the team's is its players' average, not their sum)
        let n = vals.iter().filter(|x| x.get(key).is_some_and(|v| !v.is_null())).count().max(1);
        return show(key, Some(&json!(py::round0(sum_v as f64 / n as f64))));
    }
    show(key, Some(&json!(sum_v)))
}

/// A League champion's small square icon (Data Dragon) -> its big square art.
pub fn champion_art(icon: &str) -> String {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = R.get_or_init(|| regex::Regex::new(r"^(https?://[^/]+)/cdn/[^/]+/img/champion/([^/.]+)\.png$").unwrap());
    match re.captures(icon) {
        Some(m) => format!("{}/cdn/img/champion/tiles/{}_0.jpg", &m[1], &m[2]),
        None => String::new(),
    }
}

pub fn title(k: &str) -> String {
    name_of(k).map(str::to_string).unwrap_or_else(|| k.to_uppercase())
}

fn row(a: impl Into<String>, b: impl Into<String>) -> Vec<String> {
    vec![a.into(), b.into()]
}

/// lookup(side, in-game name) -> that player in the team's roster.
pub type Lookup<'a> = &'a dyn Fn(&str, &str) -> Option<Value>;

/// The "Stats" table (see the Python).
pub fn rows(stats: Option<&Value>, live: bool, names: &Map<String, Value>, pick: &str, lookup: Option<Lookup>, pictures: &Value) -> Vec<Vec<String>> {
    let mut pictures = pictures.clone();
    if pictures.get("left").is_some() || pictures.get("right").is_some() {
        pictures = json!({"team": pictures.clone(), "player": pictures});
    }
    let team_pics = g(&pictures, "team").clone();
    let player_pics = g(&pictures, "player").clone();
    let mut out = vec![row("Field", "Value")];
    let Some(stats) = stats.filter(|s| py::truthy(s)) else {
        out.push(row("Status", ""));
        out.push(row("Game", ""));
        for (i, t) in ["KILLS", "DEATHS", "ASSISTS"].iter().enumerate() {
            out.push(row(format!("Stat {} title", i + 1), *t));
        }
        for (i, t) in ["KILLS", "DEATHS", "K/D", "ASSISTS"].iter().enumerate() {
            out.push(row(format!("Row {} title", i + 1), *t));
        }
        out.push(row("Left kills", "0"));
        out.push(row("Right kills", "0"));
        for side in SIDES {
            for n in 1..=5 {
                let k = format!("{} player {}", py::title(side), n);
                out.push(row(k.clone(), ""));
                out.push(row(format!("{} ID", k), ""));
                out.push(row(format!("{} character", k), ""));
                for i in 1..=3 {
                    out.push(row(format!("{} stat {}", k, i), ""));
                }
                for x in ["K/D", "K/D/A", "kills", "deaths", "assists", "headshot", "champion"] {
                    out.push(row(format!("{} {}", k, x), ""));
                }
            }
        }
        out.push(row("MVP headshot shown", "1"));
        out.push(row("MVP flag shown", "1"));
        return out;
    };
    let game = py::pystr(&stats["game"]);
    let (cols, lrows) = layout(&game);
    let at = py::pyfloat(g(stats, "at")).unwrap_or(0.0);
    out.push(row("Status", if live { "LIVE" } else { "FINAL" }));
    out.push(row("Game", game_name(&game).map(str::to_string).unwrap_or_else(|| game.clone())));
    out.push(row("From", py::str_or_blank(stats.get("source").unwrap_or(&json!("")))));
    out.push(row("Updated", local_hm(at)));
    for (i, k) in cols.iter().enumerate() {
        out.push(row(format!("Stat {} title", i + 1), title(k)));
    }
    for (i, k) in lrows.iter().enumerate() {
        out.push(row(format!("Row {} title", i + 1), title(k)));
    }
    type Ranked<'a> = Option<((i64, i64, i64, i64), &'a str, Value)>;
    let mut best: Ranked = None;
    let mut picked: Ranked = None;
    let kda_game = base(&game).map(|b| b[0] == "kills").unwrap_or(true);
    let name_of_side = |side: &str| names.get(side).map(py::str_or_blank).unwrap_or_default();
    for side in SIDES {
        let s = py::title(side);
        let team = &stats[side];
        let players = list(&team["players"]);
        let kills: i64 = players.iter().map(|p| pstat(p, 0)).sum();
        out.push(row(format!("{} name", s), name_of_side(side)));
        out.push(row(format!("{} score", s), py::pystr(&team["score"])));
        out.push(row(format!("{} kills", s), if game == "valorant" { py::pystr(&team["score"]) } else { kills.to_string() }));
        out.push(row(format!("{} total kills", s), kills.to_string()));
        for (i, k) in cols.iter().enumerate() {
            out.push(row(format!("{} stat {}", s, i + 1), total(k, players, &game)));
        }
        if kda_game {
            out.push(row(
                format!("{} K/D/A", s),
                format!("{}/{}/{}", players.iter().map(|p| pstat(p, 0)).sum::<i64>(), players.iter().map(|p| pstat(p, 1)).sum::<i64>(), players.iter().map(|p| pstat(p, 2)).sum::<i64>()),
            ));
        }
        for (ni, p) in players.iter().enumerate() {
            let n = ni + 1;
            let k = format!("{} player {}", s, n);
            let v = values(&game, p);
            let named = py::truthy(&p["name"]);
            let pname = py::str_or_blank(&p["name"]);
            let r = if named { lookup.and_then(|f| f(side, &pname)) } else { None }.unwrap_or_else(py::obj);
            let rname = py::or_str(g(&r, "name"));
            out.push(row(k.clone(), if rname.is_empty() { pname.clone() } else { rname }));
            out.push(row(format!("{} ID", k), pname.clone()));
            out.push(row(format!("{} character", k), py::str_or_blank(&p["character"])));
            for (i, c) in cols.iter().enumerate() {
                out.push(row(format!("{} stat {}", k, i + 1), if named { show(c, Some(v.get(*c).unwrap_or(&json!("")))) } else { String::new() }));
            }
            out.push(row(format!("{} K/D", k), if named { py::pystr(&v["kd"]) } else { String::new() }));
            if kda_game {
                out.push(row(format!("{} K/D/A", k), if named { py::pystr(&v["kda"]) } else { String::new() }));
                for (i, c) in ["kills", "deaths", "assists"].iter().enumerate() {
                    if i < list(&p["stats"]).len() {
                        out.push(row(format!("{} {}", k, c), if named { py::pystr(&p["stats"][i]) } else { String::new() }));
                    }
                }
            }
            let photo = py::or_str(g(&r, "photo"));
            let champ = g(&team_pics, side) == "champion" || photo.is_empty();
            out.push(row(format!("{} headshot", k), if champ { String::new() } else { py::str_or_blank(r.get("photo").unwrap_or(&json!(""))) }));
            out.push(row(format!("{} champion", k), if champ && named { icon(&game, p) } else { String::new() }));
            let first = v.get(lrows[0]);
            let f0 = match first {
                Some(x) if is_int(x) => x.as_i64().unwrap_or(0),
                _ => pstat(p, 0),
            };
            let rank = (f0, pstat(p, 0), pstat(p, 2), -pstat(p, 1));
            if named && best.as_ref().map(|b| rank > b.0).unwrap_or(true) {
                best = Some((rank, side, p.clone()));
            }
            if named && pick == format!("{} {}", side, n) {
                picked = Some((rank, side, p.clone()));
            }
        }
    }
    let was_picked = picked.is_some();
    let best = picked.or(best);
    if let Some((_, side, p)) = best {
        let pname = py::str_or_blank(&p["name"]);
        let r = lookup.and_then(|f| f(side, &pname)).unwrap_or_else(py::obj);
        let v = values(&game, &p);
        let photo = py::or_str(g(&r, "photo"));
        let pp_champ = g(&player_pics, side) == "champion";
        let champ = if pp_champ || photo.is_empty() {
            let ic = icon(&game, &p);
            let art = champion_art(&ic);
            if art.is_empty() {
                ic
            } else {
                art
            }
        } else {
            String::new()
        };
        let rname = py::or_str(g(&r, "name"));
        let rign = py::or_str(g(&r, "ign"));
        let country = py::or_str(g(&r, "country"));
        let team_name = names.get(side).map(py::str_or_blank).unwrap_or_else(|| py::title(side));
        out.push(row("MVP", pname.clone()));
        out.push(row("MVP team", team_name));
        out.push(row("MVP character", py::str_or_blank(&p["character"])));
        out.push(row("MVP picked", if was_picked { "manual" } else { "auto" }));
        out.push(row("MVP side", side));
        out.push(row("MVP name", if !rname.is_empty() { rname } else if !rign.is_empty() { rign.clone() } else { pname.clone() }));
        out.push(row("MVP ID", if !rign.is_empty() { rign } else { pname.clone() }));
        out.push(row("MVP country", py::str_or_blank(r.get("country").unwrap_or(&json!("")))));
        out.push(row("MVP flag", if country.is_empty() { String::new() } else { format!("flags/{}.svg", country) }));
        out.push(row("MVP headshot", if pp_champ { String::new() } else { py::str_or_blank(r.get("photo").unwrap_or(&json!(""))) }));
        out.push(row("MVP champion", champ));
        out.push(row("MVP headshot shown", if !photo.is_empty() && !pp_champ { "1" } else { "" }));
        out.push(row("MVP flag shown", if country.is_empty() { "" } else { "1" }));
        for (i, c) in cols.iter().enumerate() {
            out.push(row(format!("MVP stat {}", i + 1), show(c, Some(v.get(*c).unwrap_or(&json!(""))))));
        }
        for (i, c) in lrows.iter().enumerate() {
            out.push(row(format!("MVP row {}", i + 1), show(c, Some(v.get(*c).unwrap_or(&json!(""))))));
        }
        out.push(row("MVP K/D", py::pystr(&v["kd"])));
        if kda_game {
            out.push(row("MVP K/D/A", py::pystr(&v["kda"])));
            for (i, c) in ["kills", "deaths", "assists"].iter().enumerate() {
                if i < list(&p["stats"]).len() {
                    out.push(row(format!("MVP {}", c), py::pystr(&p["stats"][i])));
                }
            }
        }
    }
    out
}

/// `time.strftime("%H:%M", time.localtime(at))`.
pub fn local_hm(at: f64) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_opt(at.floor() as i64, 0) {
        chrono::LocalResult::Single(t) | chrono::LocalResult::Ambiguous(t, _) => t.format("%H:%M").to_string(),
        _ => "00:00".into(),
    }
}

/// The latest game's stats, kept on disk.
pub struct Stats {
    pub path: PathBuf,
    data: Mutex<Option<Value>>,
    heard: Mutex<f64>,
}

impl Stats {
    pub fn open(folder: &std::path::Path) -> Stats {
        let path = folder.join("stats.json");
        let log = crate::log();
        let data = scc_core::safefile::read_json_with(
            &path,
            None,
            &scc_core::safefile::ReadOpts { what: Some("The latest game's stats (stats.json)"), log: Some(&log), ..Default::default() },
        );
        Stats { path, data: Mutex::new(data), heard: Mutex::new(0.0) }
    }

    pub fn data(&self) -> Option<Value> {
        self.data.lock().clone()
    }

    pub fn with<T>(&self, f: impl FnOnce(Option<&Value>) -> T) -> T {
        f(self.data.lock().as_ref())
    }

    /// Returns true if the stats changed.
    pub fn update(&self, source: &str, game: &str, fields: &Value) -> bool {
        let Some(mut new) = read_marked(game, fields) else { return false };
        if !py::truthy(g(fields, "stats_final")) {
            *self.heard.lock() = scc_core::util::now();
        }
        new["source"] = json!(source);
        let mut d = self.data.lock();
        if let Some(old) = d.as_ref() {
            if py::truthy(old) {
                let mut o = old.clone();
                if let Some(m) = o.as_object_mut() {
                    m.remove("at");
                }
                if o == new {
                    return false;
                }
            }
        }
        new["at"] = json!(scc_core::util::now());
        *d = Some(new);
        self.save(&d);
        true
    }

    pub fn clear(&self) {
        let mut d = self.data.lock();
        *d = None;
        self.save(&d);
    }

    fn save(&self, d: &Option<Value>) {
        match d {
            None => {
                if self.path.exists() {
                    let _ = std::fs::remove_file(&self.path);
                }
            }
            Some(v) => {
                let _ = scc_core::safefile::write_json(&self.path, v, false, None);
            }
        }
    }

    pub fn live(&self) -> bool {
        scc_core::util::now() - *self.heard.lock() < LIVE_FOR
    }

    pub fn rows(&self, names: &Map<String, Value>, pick: &str, lookup: Option<Lookup>, pictures: &Value) -> Vec<Vec<String>> {
        let data = self.data();
        rows(data.as_ref(), self.live(), names, pick, lookup, pictures)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valorant_read_and_rows() {
        let f = json!({"SCORE LEFT": "7", "SCORE RIGHT": "5", "LEFT P1 NAME": "Ace", "LEFT P1 K": "10", "LEFT P1 D": "4",
                       "LEFT P1 A": "3", "LEFT P1 AGENT": "Jett", "RIGHT P2 NAME": "Bee", "RIGHT P2 K": "12", "RIGHT P2 D": "8"});
        let st = read("valorant", &f).unwrap();
        assert_eq!(st["titles"], json!(["KILLS", "DEATHS", "ASSISTS"]));
        assert_eq!(st["left"]["players"][0]["values"]["acs"], json!(py::round0((2000.0 + 75.0) / 12.0)));
        assert_eq!(st["left"]["players"][0]["values"]["fk"], Value::Null);
        let r = rows(Some(&st), true, &Map::new(), "auto", None, &json!({}));
        let d: std::collections::HashMap<_, _> = r.iter().map(|x| (x[0].clone(), x[1].clone())).collect();
        assert_eq!(d["Status"], "LIVE");
        assert_eq!(d["Left kills"], "7");
        assert_eq!(d["Left total kills"], "10");
        assert_eq!(d["MVP"], "Bee"); // (Python: the most kills)
        assert_eq!(d["Left player 1 K/D"], "2.50");
        assert_eq!(d["MVP row 4"], "–");
        assert!(read("valorant", &json!({})).is_none());
        let empty = rows(None, false, &Map::new(), "auto", None, &json!({}));
        assert_eq!(empty.last().unwrap(), &vec!["MVP flag shown".to_string(), "1".into()]);
    }

    #[test]
    fn shows() {
        assert_eq!(show("dmg", Some(&json!(12345))), "12,345");
        assert_eq!(show("gold", Some(&json!(12345))), "12.3K");
        assert_eq!(show("dmg", None), "–");
        assert_eq!(show("kost", Some(&json!("55%"))), "55%");
        assert_eq!(kd(5, 0), "5.00");
        assert_eq!(kd(0, 0), "0.00");
        assert_eq!(champion_art("https://ddragon.leagueoflegends.com/cdn/14.1.1/img/champion/Ahri.png"),
                   "https://ddragon.leagueoflegends.com/cdn/img/champion/tiles/Ahri_0.jpg");
    }
}
