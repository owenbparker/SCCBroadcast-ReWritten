//! What migrate.rs needs of apps/gfxengine/gfxengine/teams.py: reading a
//! team list (library/teams.csv) and writing one, the same columns and
//! clean-up rules (so an old GFX Engine's teams come in as the engine reads
//! them). Reading never writes anything (the old app's folder is only read).

use regex::Regex;
use scc_core::pyjson::py_str;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const COLUMNS: [&str; 7] = ["Name", "Short name", "Logo", "Colour", "Game", "Overlay name", "Secondary colour"];
pub const PLAYER_COLUMNS: [&str; 5] = ["Player {n}", "Player {n} ID", "Player {n} country", "Player {n} headshot", "Player {n} agent"];
pub const PLAYER_KEYS: [&str; 5] = ["name", "ign", "country", "photo", "main"];
pub const MAX_PLAYERS: usize = 10;
pub const MAX: usize = 1000;

const ALIASES: [(&str, &[&str]); 7] = [
    ("name", &["name", "team", "team name", "school"]),
    ("short", &["short name", "short", "abbreviation", "abbr", "tag", "code"]),
    ("logo", &["logo", "logo path", "image", "picture", "logo url"]),
    ("color", &["colour", "color", "team colour", "team color"]),
    ("game", &["game", "title", "esport", "division"]),
    ("overlay", &["overlay name", "overlay", "broadcast name", "on-air name", "on air name", "display name"]),
    ("color2", &["secondary colour", "secondary color", "second colour", "second color", "colour 2", "color 2",
                 "team secondary colour", "team secondary color"]),
];
const PLAYER_ALIASES: [(&str, &[&str]); 5] = [
    ("name", &["", " name"]),
    ("ign", &[" id", " ign", " in-game id", " gamertag", " tag"]),
    ("country", &[" country", " flag", " region", " country/region"]),
    ("photo", &[" headshot", " photo", " picture", " avatar"]),
    ("main", &[" agent", " main", " most played", " most played agent"]),
];

/// stats.GAMES
const GAMES: [(&str, &str); 7] = [
    ("lol", "League of Legends"),
    ("valorant", "VALORANT"),
    ("rl", "Rocket League"),
    ("cod", "Call of Duty"),
    ("smash", "Super Smash Bros. Ultimate"),
    ("overwatch", "Overwatch"),
    ("r6", "Rainbow Six Siege"),
];

fn engine_web() -> PathBuf {
    scc_core::paths::part_web("gfxengine")
}

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn s(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::Bool(false)) => String::new(),
        Some(x) => {
            if !scc_core::pyjson::truthy(x) {
                return String::new();
            }
            py_str(x)
        }
    }
}

fn countries() -> &'static std::collections::HashMap<String, String> {
    static C: OnceLock<std::collections::HashMap<String, String>> = OnceLock::new();
    C.get_or_init(|| {
        let mut m = std::collections::HashMap::new();
        if let Ok(t) = std::fs::read_to_string(engine_web().join("flags").join("countries.json")) {
            if let Ok(Value::Array(list)) = scc_core::pyjson::loads(&t) {
                for c in list {
                    let code = py_str(&c["code"]);
                    m.insert(code.clone(), code.clone());
                    m.insert(py_str(&c["name"]).to_lowercase(), code);
                }
            }
        }
        for (k, v) in [("usa", "us"), ("uk", "gb"), ("united states", "us"), ("england", "gb-eng"), ("scotland", "gb-sct"),
                       ("wales", "gb-wls"), ("korea", "kr"), ("south korea", "kr")] {
            m.insert(k.into(), v.into());
        }
        m
    })
}

pub fn country_code(v: Option<&Value>) -> String {
    let v = s(v).trim().to_lowercase();
    countries().get(&v).cloned().unwrap_or_default()
}

fn mains() -> &'static Vec<String> {
    static M: OnceLock<Vec<String>> = OnceLock::new();
    M.get_or_init(|| {
        let mut agents: Vec<String> = match std::fs::read_dir(engine_web().join("agents").join("bust")) {
            Ok(rd) => rd
                .flatten()
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().into_owned();
                    n.strip_suffix(".png").map(str::to_string)
                })
                .collect(),
            Err(_) => vec![],
        };
        agents.sort();
        agents
    })
}

fn alnum_low(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

pub fn main_name(v: Option<&Value>) -> String {
    let v = cut(s(v).trim(), 40);
    let low = alnum_low(&v);
    for a in mains() {
        if alnum_low(a) == low {
            return a.clone();
        }
    }
    v
}

fn picture_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^(https?:|assets/|library/|flags/)").unwrap())
}

pub fn picture(p: Option<&Value>) -> String {
    let p = cut(s(p).trim(), 300);
    if p.is_empty() || picture_re().is_match(&p) {
        return p;
    }
    let base = p.rsplit(['/', '\\']).next().unwrap_or("");
    // (os.path.basename: on Windows both slashes, elsewhere "/")
    let base = if cfg!(windows) { base.to_string() } else { p.rsplit('/').next().unwrap_or("").to_string() };
    format!("library/teams/{}", base)
}

fn player(p: &Value) -> Value {
    let e = Value::Object(Map::new());
    let p = if p.is_object() { p } else { &e };
    json!({"name": cut(s(p.get("name")).trim(), 80), "ign": cut(s(p.get("ign")).trim(), 80),
           "country": country_code(p.get("country")), "photo": picture(p.get("photo")),
           "main": main_name(p.get("main"))})
}

pub fn game_name(g: Option<&Value>) -> String {
    let g = cut(s(g).trim(), 60);
    let low = g.to_lowercase();
    for (code, name) in GAMES {
        if low == code || low == name.to_lowercase() {
            return name.to_string();
        }
    }
    let name = |k: &str| GAMES.iter().find(|(c, _)| *c == k).map(|(_, n)| n.to_string()).unwrap();
    match low.replace(' ', "").as_str() {
        "league" => name("lol"),
        "cod" | "callofduty" => name("cod"),
        "rocketleague" => name("rl"),
        "ssbu" | "smash" | "smashultimate" | "smashbros" => name("smash"),
        "val" => name("valorant"),
        "ow" | "ow2" | "overwatch2" => name("overwatch"),
        "rainbowsix" | "siege" | "rainbowsixsiege" | "r6siege" | "rainbow6" => name("r6"),
        _ => g,
    }
}

fn colour(v: Option<&Value>) -> String {
    static A: OnceLock<Regex> = OnceLock::new();
    static B: OnceLock<Regex> = OnceLock::new();
    let a = A.get_or_init(|| Regex::new(r"^#[0-9a-fA-F]{6}$").unwrap());
    let b = B.get_or_init(|| Regex::new(r"^[0-9a-fA-F]{6}$").unwrap());
    let v = s(v).trim().to_string();
    if !v.is_empty() && !a.is_match(&v) {
        return if b.is_match(&v) { format!("#{}", v) } else { String::new() };
    }
    v
}

/// `_clean(t)`.
pub fn clean(t: &Value) -> Value {
    let players: Vec<Value> = t
        .get("players")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(player).take(MAX_PLAYERS).collect())
        .unwrap_or_default();
    let players: Vec<Value> = players
        .into_iter()
        .filter(|p| p.as_object().map(|o| o.values().any(scc_core::pyjson::truthy)).unwrap_or(false))
        .collect();
    json!({"name": cut(s(t.get("name")).trim(), 120), "short": cut(s(t.get("short")).trim(), 12),
           "logo": cut(s(t.get("logo")).trim(), 300), "color": colour(t.get("color")),
           "game": game_name(t.get("game")),
           "overlay": cut(s(t.get("overlay")).trim(), 60), "color2": colour(t.get("color2")),
           "players": players})
}

/// `key(t)`: (name, game) lower-cased.
pub fn key(t: &Value) -> (String, String) {
    (py_str(&t["name"]).to_lowercase(), s(t.get("game")).to_lowercase())
}

/// Python's `csv.reader` over text.
pub fn csv_rows(text: &str) -> Vec<Vec<String>> {
    let mut rows = vec![];
    let mut row: Vec<String> = vec![];
    let mut field = String::new();
    let mut in_q = false;
    let mut started = false; // (a field or row has begun)
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if in_q {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    in_q = false;
                }
            } else {
                field.push(c);
            }
            continue;
        }
        match c {
            '"' if field.is_empty() => {
                in_q = true;
                started = true;
            }
            ',' => {
                row.push(std::mem::take(&mut field));
                started = true;
            }
            '\r' | '\n' => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                if started || !field.is_empty() || !row.is_empty() {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                } else {
                    rows.push(vec![]);
                }
                started = false;
            }
            _ => {
                field.push(c);
                started = true;
            }
        }
    }
    if started || !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// Python's `csv.writer` (QUOTE_MINIMAL, `\n`) for one row.
pub fn csv_line(row: &[String]) -> String {
    let cells: Vec<String> = row
        .iter()
        .map(|c| {
            if c.contains([',', '"', '\n', '\r']) {
                format!("\"{}\"", c.replace('"', "\"\""))
            } else {
                c.clone()
            }
        })
        .collect();
    let mut line = cells.join(",");
    // (a row of one empty cell is written as "")
    if row.len() == 1 && row[0].is_empty() {
        line = "\"\"".into();
    }
    line.push('\n');
    line
}

/// `Teams.parse(text)`.
pub fn parse(text: &str) -> Vec<Value> {
    let rows: Vec<Vec<String>> = csv_rows(text).into_iter().filter(|r| r.iter().any(|c| !c.trim().is_empty())).collect();
    if rows.is_empty() {
        return vec![];
    }
    let head: Vec<String> = rows[0].iter().map(|c| c.trim().to_lowercase()).collect();
    let idx = |a: &str| head.iter().position(|h| h == a);
    let mut cols: Vec<(&str, Option<usize>)> =
        ALIASES.iter().map(|(k, names)| (*k, names.iter().find_map(|a| idx(a)))).collect();
    let mut pcols: Vec<Vec<(&str, Option<usize>)>> = vec![];
    let body: &[Vec<String>] = if cols[0].1.is_none() {
        cols = vec![("name", Some(0)), ("short", Some(1)), ("logo", Some(2)), ("color", Some(3)), ("game", Some(4)),
                    ("overlay", Some(5)), ("color2", Some(6))];
        &rows[..]
    } else {
        for n in 1..=MAX_PLAYERS {
            let found: Vec<(&str, Option<usize>)> = PLAYER_ALIASES
                .iter()
                .map(|(k, names)| (*k, names.iter().find_map(|a| idx(&format!("player {}{}", n, a)))))
                .collect();
            if found.iter().any(|(_, i)| i.is_some()) {
                pcols.push(found);
            }
        }
        &rows[1..]
    };
    let cell = |r: &Vec<String>, i: Option<usize>| -> Value {
        match i {
            Some(i) if i < r.len() => Value::String(r[i].clone()),
            _ => Value::String(String::new()),
        }
    };
    let mut out = vec![];
    for r in body {
        let mut t = Map::new();
        for (k, i) in &cols {
            t.insert(k.to_string(), cell(r, *i));
        }
        let players: Vec<Value> = pcols
            .iter()
            .map(|pc| Value::Object(pc.iter().map(|(k, i)| (k.to_string(), cell(r, *i))).collect()))
            .collect();
        t.insert("players".into(), Value::Array(players));
        let mut t = clean(&Value::Object(t));
        if py_str(&t["name"]).is_empty() {
            continue;
        }
        let logo = picture(t.get("logo"));
        t["logo"] = Value::String(logo);
        out.push(t);
    }
    out.truncate(MAX);
    out
}

/// `Teams.csv_text(teams)`.
pub fn csv_text(teams: &[Value]) -> String {
    let n = teams.iter().map(|t| t["players"].as_array().map(|a| a.len()).unwrap_or(0)).max().unwrap_or(0).max(5);
    let mut head: Vec<String> = COLUMNS.iter().map(|c| c.to_string()).collect();
    for i in 1..=n {
        for c in PLAYER_COLUMNS {
            head.push(c.replace("{n}", &i.to_string()));
        }
    }
    let mut out = csv_line(&head);
    for t in teams {
        let mut row: Vec<String> = ["name", "short", "logo", "color", "game"].iter().map(|k| s(t.get(*k))).collect();
        row.push(s(t.get("overlay")));
        row.push(s(t.get("color2")));
        let players = t["players"].as_array().cloned().unwrap_or_default();
        for i in 0..n {
            let p = players.get(i).cloned().unwrap_or(json!({}));
            for k in PLAYER_KEYS {
                row.push(s(p.get(k)));
            }
        }
        out.push_str(&csv_line(&row));
    }
    out
}

/// The teams in `<library>/teams.csv` (none when it's missing or unreadable).
pub fn read(library: &Path) -> Vec<Value> {
    match std::fs::read(library.join("teams.csv")) {
        Ok(b) => {
            let text = String::from_utf8_lossy(&b);
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
            parse(text)
        }
        Err(_) => vec![],
    }
}

/// `Teams.save(teams)`: the whole list, cleaned, written safely.
pub fn save(library: &Path, teams: &[Value]) -> std::io::Result<()> {
    let clean: Vec<Value> = teams
        .iter()
        .filter(|t| t.is_object())
        .map(clean)
        .filter(|t| !py_str(&t["name"]).is_empty())
        .take(MAX)
        .collect();
    std::fs::create_dir_all(library)?;
    scc_core::safefile::write_text(&library.join("teams.csv"), &csv_text(&clean), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_both_ways() {
        let text = "Name,Short name,Logo,Colour,Game,Player 1,Player 1 headshot\n\"A, b\",AB,x.png,112233,valorant,\"P \"\"Q\"\"\",library/teams/p.png\n";
        let t = parse(text);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0]["name"], "A, b");
        assert_eq!(t[0]["color"], "#112233");
        assert_eq!(t[0]["game"], "VALORANT");
        assert_eq!(t[0]["logo"], "library/teams/x.png");
        assert_eq!(t[0]["players"][0]["name"], "P \"Q\"");
        let out = csv_text(&t);
        assert!(out.starts_with("Name,Short name,Logo,Colour,Game,Overlay name,Secondary colour,Player 1,Player 1 ID"));
        assert!(out.contains("\"A, b\",AB,library/teams/x.png,#112233,VALORANT,,,\"P \"\"Q\"\"\","));
        assert_eq!(parse(&out), t);
    }
}
