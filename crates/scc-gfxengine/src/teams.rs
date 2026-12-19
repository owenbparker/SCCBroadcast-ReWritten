//! Port of apps/gfxengine/gfxengine/teams.py: the team database every
//! workspace shares (library/teams.csv): each team's name, short name, logo,
//! colour, game, overlay name, second colour and roster; the team logos and
//! headshots in library/teams/.

use crate::csvpy;
use crate::error::{val, R};
use crate::py::{self, g, list};
use parking_lot::Mutex;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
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

fn re(cell: &'static OnceLock<Regex>, p: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(p).unwrap())
}

/// [{"code", "name"}] of the flags that come with the engine.
pub fn countries() -> Value {
    std::fs::read_to_string(crate::config::web_dir().join("flags").join("countries.json"))
        .ok()
        .and_then(|t| scc_core::pyjson::loads(&t).ok())
        .unwrap_or_else(|| json!([]))
}

/// "de", "DE" or "Germany" -> "de" ("" if it isn't one).
pub fn country_code(v: &Value) -> String {
    static C: OnceLock<HashMap<String, String>> = OnceLock::new();
    let map = C.get_or_init(|| {
        let mut m = HashMap::new();
        for c in list(&countries()) {
            let code = py::pystr(&c["code"]);
            m.insert(code.clone(), code.clone());
            m.insert(py::pystr(&c["name"]).to_lowercase(), code);
        }
        for (k, v) in [("usa", "us"), ("uk", "gb"), ("united states", "us"), ("england", "gb-eng"), ("scotland", "gb-sct"),
            ("wales", "gb-wls"), ("korea", "kr"), ("south korea", "kr")] {
            m.insert(k.into(), v.into());
        }
        m
    });
    map.get(&py::or_str(v).trim().to_lowercase()).cloned().unwrap_or_default()
}

pub fn flag(code: &str) -> String {
    if code.is_empty() {
        String::new()
    } else {
        format!("flags/{}.svg", code)
    }
}

fn picture(p: &Value) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let p = py::cut(py::or_str(p).trim(), 300);
    if p.is_empty() || re(&R, r"^(https?:|assets/|library/|flags/)").is_match(&p) {
        p
    } else {
        format!("library/teams/{}", basename_os(&p))
    }
}

/// `os.path.basename` as on Windows (either slash).
fn basename_os(p: &str) -> &str {
    p.rsplit(['/', '\\']).next().unwrap_or(p)
}

fn player(p: &Value) -> Value {
    let e = py::obj();
    let p = if p.is_object() { p } else { &e };
    json!({"name": py::clean_str(g(p, "name"), 80), "ign": py::clean_str(g(p, "ign"), 80),
           "country": country_code(g(p, "country")), "photo": picture(g(p, "photo")),
           "main": main_name(g(p, "main"))})
}

/// {game: [agent names]} of the games a player's most played can be picked for.
pub fn mains() -> &'static Value {
    static M: OnceLock<Value> = OnceLock::new();
    M.get_or_init(|| {
        let dir = crate::config::web_dir().join("agents").join("bust");
        let mut agents: Vec<String> = crate::util::listdir(&dir)
            .into_iter()
            .filter(|f| f.ends_with(".png"))
            .map(|f| py::splitext(&f).0)
            .collect();
        agents.sort();
        if agents.is_empty() {
            json!({})
        } else {
            json!({"VALORANT": agents})
        }
    })
}

fn alnum_low(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

/// An agent as it's kept: its own spelling ("jett" -> "Jett").
pub fn main_name(v: &Value) -> String {
    let v = py::cut(py::or_str(v).trim(), 40);
    let low = alnum_low(&v);
    for agents in mains().as_object().map(|m| m.values().collect::<Vec<_>>()).unwrap_or_default() {
        for a in list(agents) {
            let a = py::pystr(a);
            if alnum_low(&a) == low {
                return a;
            }
        }
    }
    v
}

/// The picture of a player's most played agent, "" if there isn't one.
pub fn main_picture(game: &str, main: &Value) -> String {
    let main = py::or_str(main).trim().to_string();
    if main.is_empty() {
        return String::new();
    }
    let gn = game_name(&json!(game));
    let has = list(g(mains(), &gn)).iter().any(|a| a == main.as_str());
    if has {
        format!("agents/bust/{}.png", main)
    } else {
        String::new()
    }
}

/// A player's picture on the graphics: their headshot, else their most played agent, else "".
pub fn player_picture(p: &Value, game: &str) -> String {
    let photo = py::or_str(g(p, "photo"));
    if !photo.is_empty() {
        photo
    } else {
        main_picture(game, g(p, "main"))
    }
}

/// A game as the HUDs name it -> VALORANT, League of Legends...; another kept as written.
pub fn game_name(gv: &Value) -> String {
    let gs = py::cut(py::or_str(gv).trim(), 60);
    let low = gs.to_lowercase();
    for (code, name) in crate::stats::GAMES {
        if low == code || low == name.to_lowercase() {
            return name.into();
        }
    }
    let n = |c: &str| crate::stats::game_name(c).unwrap().to_string();
    match low.replace(' ', "").as_str() {
        "league" => n("lol"),
        "cod" | "callofduty" => n("cod"),
        "rocketleague" => n("rl"),
        "ssbu" | "smash" | "smashultimate" | "smashbros" => n("smash"),
        "val" => n("valorant"),
        "ow" | "ow2" | "overwatch2" => n("overwatch"),
        "rainbowsix" | "siege" | "rainbowsixsiege" | "r6siege" | "rainbow6" => n("r6"),
        _ => gs,
    }
}

/// "#1a2b3c" or "1a2b3c" -> "#1a2b3c"; anything else "".
fn colour(v: &Value) -> String {
    static A: OnceLock<Regex> = OnceLock::new();
    static B: OnceLock<Regex> = OnceLock::new();
    let v = py::or_str(v).trim().to_string();
    if !v.is_empty() && !re(&A, r"^#[0-9a-fA-F]{6}$").is_match(&v) {
        return if re(&B, r"^[0-9a-fA-F]{6}$").is_match(&v) { format!("#{}", v) } else { String::new() };
    }
    v
}

/// `_clean(t)`.
pub fn clean_team(t: &Value) -> Value {
    let players: Vec<Value> = list(g(t, "players")).iter().map(player).take(MAX_PLAYERS).collect();
    let players: Vec<Value> = players.into_iter().filter(|p| p.as_object().unwrap().values().any(py::truthy)).collect();
    json!({"name": py::clean_str(g(t, "name"), 120), "short": py::clean_str(g(t, "short"), 12),
           "logo": py::clean_str(g(t, "logo"), 300), "color": colour(g(t, "color")),
           "game": game_name(g(t, "game")),
           "overlay": py::clean_str(g(t, "overlay"), 60), "color2": colour(g(t, "color2")),
           "players": players})
}

pub fn key(t: &Value) -> (String, String) {
    (py::str_or_blank(&t["name"]).to_lowercase(), py::or_str(g(t, "game")).to_lowercase())
}

pub struct Teams {
    pub keep_copy: bool,
    pub folder: PathBuf,
    pub path: PathBuf,
    inner: Mutex<(u64, std::sync::Arc<Vec<Value>>)>,
}

impl Teams {
    pub fn open(library_dir: &Path, keep_copy: bool) -> Teams {
        let t = Teams {
            keep_copy,
            folder: library_dir.join("teams"),
            path: library_dir.join("teams.csv"),
            inner: Mutex::new((0, std::sync::Arc::new(vec![]))),
        };
        let teams = t.read();
        t.inner.lock().1 = std::sync::Arc::new(teams);
        t
    }

    pub fn rev(&self) -> u64 {
        self.inner.lock().0
    }

    /// teams.csv read (an empty or broken one set aside and a good copy put back: see safefile).
    fn read(&self) -> Vec<Value> {
        read_file(&self.path, self.keep_copy, "The teams list (teams.csv)")
    }

    pub fn list(&self) -> Vec<Value> {
        (*self.inner.lock().1).clone()
    }

    /// The list, shared (never changed in place).
    pub fn shared(&self) -> std::sync::Arc<Vec<Value>> {
        self.inner.lock().1.clone()
    }

    /// The whole list (as edited in the Teams tab).
    pub fn save(&self, teams: &[Value]) -> R<Vec<Value>> {
        let clean: Vec<Value> = teams.iter().filter(|t| t.is_object()).map(clean_team).filter(|t| t["name"] != "").take(MAX).collect();
        let mut inner = self.inner.lock();
        if let Some(p) = self.path.parent() {
            std::fs::create_dir_all(p)?;
        }
        scc_core::safefile::write_text(&self.path, &csv_text(&clean), true)?;
        inner.1 = std::sync::Arc::new(clean);
        inner.0 += 1;
        drop(inner);
        Ok(self.list())
    }

    /// Adds teams, or updates the ones with the same name (and game). Returns how many.
    pub fn merge(&self, teams: &[Value]) -> R<usize> {
        let mut current = self.list();
        let mut index: HashMap<(String, String), usize> = current.iter().enumerate().map(|(i, t)| (key(t), i)).collect();
        for t in teams {
            let t = clean_team(t);
            match index.get(&key(&t)) {
                None => {
                    index.insert(key(&t), current.len());
                    current.push(t);
                }
                Some(&i) => {
                    for (k, v) in t.as_object().unwrap() {
                        if py::truthy(v) {
                            current[i][k] = v.clone();
                        }
                    }
                }
            }
        }
        self.save(&current)?;
        Ok(teams.len())
    }

    pub fn import_csv(&self, text: &str) -> R<usize> {
        let teams = parse(text);
        if teams.is_empty() {
            return Err(val("No teams in that file: it needs a Name column (and Short name, Logo, Colour, Game, Player 1...)"));
        }
        self.merge(&teams)
    }

    fn store(&self, base: &str, filename: &str, blob: &[u8], sub: &str) -> R<String> {
        static W: OnceLock<Regex> = OnceLock::new();
        let ext = py::ext_lower(filename);
        if ![".png", ".jpg", ".jpeg", ".webp", ".svg", ".gif"].contains(&ext.as_str()) {
            return Err(val("The picture must be a PNG, JPG, WEBP, SVG or GIF"));
        }
        let b = re(&W, r"[^\w\- ]+").replace_all(base, "_").trim().to_string();
        let base = if b.is_empty() { "team".to_string() } else { b };
        let folder = if sub.is_empty() { self.folder.clone() } else { self.folder.join(sub) };
        std::fs::create_dir_all(&folder)?;
        let (mut n, mut file) = (2, format!("{}{}", base, ext));
        while folder.join(&file).exists() {
            file = format!("{} {}{}", base, n, ext);
            n += 1;
        }
        std::fs::write(folder.join(&file), blob)?;
        Ok(format!("library/teams/{}{}", if sub.is_empty() { String::new() } else { format!("{}/", sub) }, file))
    }

    /// A logo for a team (added to the list if it isn't there).
    pub fn save_logo(&self, name: &str, filename: &str, blob: &[u8], game: &str) -> R<String> {
        let name = name.trim();
        let base = if name.is_empty() { py::stem(filename) } else { name.to_string() };
        let logo = self.store(&base, filename, blob, "")?;
        if !name.is_empty() {
            self.merge(&[json!({"name": name, "game": game, "logo": logo})])?;
        }
        Ok(logo)
    }

    /// A player's headshot: where it's kept.
    pub fn save_photo(&self, name: &str, filename: &str, blob: &[u8]) -> R<String> {
        let n = name.trim();
        let base = if n.is_empty() { py::stem(filename) } else { n.to_string() };
        let rel = self.store(&base, filename, blob, "players")?;
        trim_photo(&self.folder.join("players").join(py::basename(&rel)));
        Ok(rel)
    }

    /// Trims the headshots already kept. Returns how many changed.
    pub fn trim_photos(&self) -> usize {
        let folder = self.folder.join("players");
        crate::util::listdir(&folder).iter().filter(|n| trim_photo(&folder.join(n))).count()
    }

    /// A team by its name (or short name, or overlay name), the one in that game first.
    pub fn find(&self, name: &str, game: &str) -> Option<Value> {
        find_in(&self.inner.lock().1, name, game)
    }

    /// Saves an in-game ID to a team's player. Returns the team.
    pub fn link(&self, name: &str, game: &str, index: i64, ign: &Value) -> R<Option<Value>> {
        let k = (name.trim().to_lowercase(), game.trim().to_lowercase());
        let mut teams = self.list();
        let pos = teams.iter().position(|t| key(t) == k).or_else(|| teams.iter().position(|t| key(t).0 == k.0));
        let Some(pos) = pos else { return Err(val("That player isn't in the team's roster in GFX Engine")) };
        let n = list(&teams[pos]["players"]).len() as i64;
        if !(0..n).contains(&index) {
            return Err(val("That player isn't in the team's roster in GFX Engine"));
        }
        let ik = ign_key(ign);
        let players = teams[pos]["players"].as_array_mut().unwrap();
        for (i, p) in players.iter_mut().enumerate() {
            if i as i64 != index && ign_key(&p["ign"]) == ik {
                p["ign"] = json!("");
            }
        }
        players[index as usize]["ign"] = json!(py::cut(py::or_str(ign).trim(), 60));
        let (tn, tg) = (py::pystr(&teams[pos]["name"]), py::pystr(&teams[pos]["game"]));
        self.save(&teams)?;
        Ok(self.find(&tn, &tg))
    }

    pub fn games(&self) -> Vec<String> {
        let mut v: Vec<String> = self.list().iter().map(|t| py::pystr(&t["game"])).filter(|x| !x.is_empty()).collect();
        v.sort_by_key(|a| a.to_lowercase());
        v.dedup();
        v
    }

    /// The "Teams" data table.
    pub fn rows(&self) -> Vec<Vec<String>> {
        let mut out = vec![vec!["Name".into(), "Short name".into(), "Logo".into(), "Colour".into(), "Game".into(), "Players".into(), "Overlay name".into(), "Secondary colour".into()]];
        for t in self.shared().iter() {
            out.push(vec![py::pystr(&t["name"]), py::pystr(&t["short"]), py::pystr(&t["logo"]), py::pystr(&t["color"]), py::pystr(&t["game"]),
                list(&t["players"]).len().to_string(), overlay_name(Some(t), ""), colour2(Some(t), "")]);
        }
        out
    }
}

/// `Teams.find` over a list.
pub fn find_in(teams: &[Value], name: &str, game: &str) -> Option<Value> {
    let n = name.trim().to_lowercase();
    if n.is_empty() {
        return None;
    }
    let gm = game.trim().to_lowercase();
    let low = |t: &Value, k: &str| py::or_str(g(t, k)).to_lowercase();
    let mut named: Vec<&Value> = teams.iter().filter(|t| low(t, "name") == n).collect();
    if named.is_empty() {
        named = teams.iter().filter(|t| py::truthy(g(t, "short")) && low(t, "short") == n).collect();
    }
    if named.is_empty() {
        named = teams.iter().filter(|t| py::truthy(g(t, "overlay")) && low(t, "overlay") == n).collect();
    }
    let hit = named.iter().find(|t| !gm.is_empty() && low(t, "game") == gm).or(named.first());
    hit.map(|t| (*t).clone())
}

/// teams.csv -> teams, through safefile's rules (a broken file put back from a good copy).
pub fn read_file(path: &Path, keep_copy: bool, what: &str) -> Vec<Value> {
    if !path.exists() {
        return vec![];
    }
    let text_of = |p: &Path| -> Option<String> {
        let b = std::fs::read(p).ok()?;
        let t = String::from_utf8(b).ok()?;
        let t = t.strip_prefix('\u{feff}').map(str::to_string).unwrap_or(t);
        if t.replace('\0', "").trim().is_empty() {
            None
        } else {
            Some(t)
        }
    };
    if let Some(t) = text_of(path) {
        if keep_copy {
            scc_core::safefile::keep_good_copy(path);
        }
        return parse(&t);
    }
    // (empty or broken: set aside, the newest good copy put back)
    let log = crate::log();
    let aside = {
        let stamp: chrono::DateTime<chrono::Local> =
            std::fs::metadata(path).and_then(|m| m.modified()).map(Into::into).unwrap_or_else(|_| chrono::Local::now());
        let dest = PathBuf::from(format!("{}.broken-{}", path.display(), stamp.format("%Y-%m-%d_%H%M%S")));
        if !dest.exists() {
            let _ = std::fs::copy(path, &dest);
        }
        dest
    };
    let mut cands = vec![PathBuf::from(format!("{}.tmp", path.display())), PathBuf::from(format!("{}.bak", path.display()))];
    cands.extend(backup_copies(path));
    for c in cands {
        if let Some(t) = text_of(&c) {
            let _ = std::fs::copy(&c, path);
            log.error(format!("{} was empty or broken, so it was put back from {} (the broken one is kept as {})", what, c.display(), aside.display()));
            return parse(&t);
        }
    }
    log.error(format!("{} ({}) is empty or broken and there's no good copy to put back; it's kept as {}", what, path.display(), aside.display()));
    vec![]
}

fn backup_copies(path: &Path) -> Vec<PathBuf> {
    let data = scc_core::paths::data_root();
    let abs = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let Ok(rel) = abs(path).strip_prefix(abs(&data)).map(Path::to_path_buf) else { return vec![] };
    let root = data.join("_backups");
    let Ok(rd) = std::fs::read_dir(&root) else { return vec![] };
    let mut dirs: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| (e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), e.path()))
        .collect();
    dirs.sort_by_key(|e| std::cmp::Reverse(e.0));
    dirs.into_iter().map(|(_, d)| d.join(&rel)).collect()
}

/// CSV text -> teams (the columns found by their titles).
pub fn parse(text: &str) -> Vec<Value> {
    let rows: Vec<Vec<String>> = csvpy::read(text, ',').into_iter().filter(|r| r.iter().any(|c| !c.trim().is_empty())).collect();
    if rows.is_empty() {
        return vec![];
    }
    let head: Vec<String> = rows[0].iter().map(|c| c.trim().to_lowercase()).collect();
    let idx = |name: &str| head.iter().position(|h| h == name);
    let mut cols: Vec<(&str, Option<usize>)> = ALIASES.iter().map(|(k, names)| (*k, names.iter().find_map(|a| idx(a)))).collect();
    let mut pcols: Vec<Vec<(&str, Option<usize>)>> = vec![];
    let body: &[Vec<String>] = if cols[0].1.is_none() {
        cols = vec![("name", Some(0)), ("short", Some(1)), ("logo", Some(2)), ("color", Some(3)), ("game", Some(4)), ("overlay", Some(5)), ("color2", Some(6))];
        &rows[..]
    } else {
        for n in 1..=MAX_PLAYERS {
            let found: Vec<(&str, Option<usize>)> = PLAYER_ALIASES
                .iter()
                .map(|(k, names)| (*k, names.iter().find_map(|a| idx(&format!("player {}{}", n, a)))))
                .collect();
            if found.iter().any(|f| f.1.is_some()) {
                pcols.push(found);
            }
        }
        &rows[1..]
    };
    let cell = |r: &Vec<String>, i: Option<usize>| i.and_then(|i| r.get(i)).cloned().unwrap_or_default();
    let mut out = vec![];
    for r in body {
        let mut t = Map::new();
        for (k, i) in &cols {
            t.insert(k.to_string(), json!(cell(r, *i)));
        }
        let players: Vec<Value> = pcols
            .iter()
            .map(|pc| {
                let mut p = Map::new();
                for (k, i) in pc {
                    p.insert(k.to_string(), json!(cell(r, *i)));
                }
                Value::Object(p)
            })
            .collect();
        t.insert("players".into(), Value::Array(players));
        let mut t = clean_team(&Value::Object(t));
        if t["name"] == "" {
            continue;
        }
        t["logo"] = json!(picture(&t["logo"]));
        out.push(t);
    }
    out.truncate(MAX);
    out
}

/// The CSV text of a team list.
pub fn csv_text(teams: &[Value]) -> String {
    let n = teams.iter().map(|t| list(&t["players"]).len()).max().unwrap_or(0).max(5);
    let mut head: Vec<String> = COLUMNS.iter().map(|s| s.to_string()).collect();
    for i in 1..=n {
        for c in PLAYER_COLUMNS {
            head.push(c.replace("{n}", &i.to_string()));
        }
    }
    let mut out = csvpy::row(&head, ',', "\n");
    let e = py::obj();
    for t in teams {
        let gs = |k: &str| t.get(k).map(py::str_or_blank).unwrap_or_default();
        let mut row = vec![gs("name"), gs("short"), gs("logo"), gs("color"), gs("game"), gs("overlay"), gs("color2")];
        let players = list(&t["players"]);
        for i in 0..n {
            let p = players.get(i).unwrap_or(&e);
            for k in PLAYER_KEYS {
                row.push(p.get(k).map(py::str_or_blank).unwrap_or_default());
            }
        }
        out.push_str(&csvpy::row(&row, ',', "\n"));
    }
    out
}

/// The name the broadcast overlays show for a team.
pub fn overlay_name(team: Option<&Value>, fallback: &str) -> String {
    let e = py::obj();
    let t = team.unwrap_or(&e);
    for k in ["overlay", "name"] {
        let v = py::or_str(g(t, k));
        if !v.is_empty() {
            return v;
        }
    }
    fallback.into()
}

/// A team's secondary colour: its own, else its colour, else fallback.
pub fn colour2(team: Option<&Value>, fallback: &str) -> String {
    let e = py::obj();
    let t = team.unwrap_or(&e);
    for k in ["color2", "color"] {
        let v = py::or_str(g(t, k));
        if !v.is_empty() {
            return v;
        }
    }
    fallback.into()
}

/// Crops a cut-out headshot to the player (its see-through margins off). True if it changed.
pub fn trim_photo(path: &Path) -> bool {
    let ext = py::ext_lower(&path.to_string_lossy());
    if ext != ".png" && ext != ".webp" {
        return false;
    }
    let Ok(img) = image::open(path) else { return false };
    if !img.color().has_alpha() {
        return false;
    }
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0u32, 0u32);
    let mut any = false;
    for (x, y, p) in rgba.enumerate_pixels() {
        if p[3] > 8 {
            any = true;
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + 1);
            y1 = y1.max(y + 1);
        }
    }
    if !any || (x0, y0, x1, y1) == (0, 0, w, h) {
        return false;
    }
    let pad = 2;
    let (bx0, by0, bx1, by1) = (x0.saturating_sub(pad), y0.saturating_sub(pad), (x1 + pad).min(w), (y1 + pad).min(h));
    if (bx0, by0, bx1, by1) == (0, 0, w, h) {
        return false;
    }
    let out = image::imageops::crop_imm(&img, bx0, by0, bx1 - bx0, by1 - by0).to_image();
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    let fmt = if ext == ".png" { image::ImageFormat::Png } else { image::ImageFormat::WebP };
    let ok = image::DynamicImage::ImageRgba8(out).save_with_format(&tmp, fmt).is_ok();
    if !ok {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    scc_core::safefile::replace(&tmp, path).is_ok()
}

/// An in-game ID as it's matched: any Riot tag ("Name#NA1") and case aside.
pub fn ign_key(v: &Value) -> String {
    py::or_str(v).split('#').next().unwrap_or("").trim().to_lowercase()
}

/// The player in a team's roster whose In-game ID is the name the game reports.
pub fn player_named(team: &Value, name: &str) -> Option<Value> {
    let n = ign_key(&json!(name));
    if n.is_empty() {
        return None;
    }
    list(g(team, "players")).iter().find(|p| ign_key(g(p, "ign")) == n).cloned()
}

/// The "Roster" data table (see the Python).
pub fn roster_rows(team: Option<&Value>, side: &str, stats_names: Option<&[String]>, slots: usize) -> Vec<Vec<String>> {
    let e = py::obj();
    let team = team.unwrap_or(&e);
    let players = list(g(team, "players"));
    let stats_names = stats_names.unwrap_or(&[]);
    let game = py::or_str(g(team, "game"));
    let gs = |k: &str| team.get(k).map(py::str_or_blank).unwrap_or_default();
    let mut out = vec![
        vec!["Field".into(), "Value".into()],
        vec!["Side".into(), side.into()],
        vec!["Team".into(), gs("name")],
        vec!["Team short".into(), gs("short")],
        vec!["Team overlay name".into(), overlay_name(Some(team), "")],
        vec!["Team logo".into(), gs("logo")],
        vec!["Game".into(), gs("game")],
        vec!["Players".into(), players.len().to_string()],
        vec!["No headshots".into(), if players.iter().any(|p| !player_picture(p, &game).is_empty()) { "" } else { "1" }.into()],
    ];
    let blank = json!({"name": "", "ign": "", "country": "", "photo": "", "main": ""});
    for i in 0..slots.max(players.len()) {
        let p = players.get(i).unwrap_or(&blank);
        let ps = |k: &str| py::str_or_blank(g(p, k));
        let shown = [ps("name"), ps("ign"), stats_names.get(i).cloned().unwrap_or_default()].into_iter().find(|x| !x.is_empty()).unwrap_or_default();
        let n = i + 1;
        let country = ps("country");
        out.push(vec![format!("Player {}", n), shown]);
        out.push(vec![format!("Player {} name", n), ps("name")]);
        out.push(vec![format!("Player {} ID", n), ps("ign")]);
        out.push(vec![format!("Player {} country", n), country.clone()]);
        out.push(vec![format!("Player {} flag", n), flag(&country)]);
        out.push(vec![format!("Player {} headshot", n), player_picture(p, &game)]);
        out.push(vec![format!("Player {} agent", n), py::str_or_blank(p.get("main").unwrap_or(&json!("")))]);
        out.push(vec![format!("Player {} agent picture", n), main_picture(&game, g(p, "main"))]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_round_trip() {
        let text = "Name,Short name,Logo,Colour,Game,Player 1,Player 1 ID,Player 1 country\nSt. Clair Saints,SCC,saints.png,0b6b3a,valorant,Al,al#NA1,Germany\n,,\nFuel,FUEL,https://x/y.png,#123456,LoL,,,\n";
        let t = parse(text);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0]["logo"], "library/teams/saints.png");
        assert_eq!(t[0]["color"], "#0b6b3a");
        assert_eq!(t[0]["game"], "VALORANT");
        assert_eq!(t[0]["players"][0]["ign"], "al#NA1");
        assert_eq!(t[1]["game"], "League of Legends");
        assert_eq!(t[1]["players"], json!([]));
        let back = parse(&csv_text(&t));
        assert_eq!(back, t);
        let d = tempfile::tempdir().unwrap();
        let teams = Teams::open(d.path(), true);
        assert_eq!(teams.merge(&t).unwrap(), 2);
        assert_eq!(teams.find("scc", "").unwrap()["name"], "St. Clair Saints");
        assert!(teams.find("nope", "").is_none());
        let linked = teams.link("st. clair saints", "valorant", 0, &json!("Ace#1")).unwrap().unwrap();
        assert_eq!(linked["players"][0]["ign"], "Ace#1");
        let again = Teams::open(d.path(), true);
        assert_eq!(again.list(), teams.list());
        assert_eq!(player_named(&linked, "ACE").unwrap()["name"], "Al");
    }

    #[test]
    fn roster_rows_fill() {
        let team = json!({"name": "A", "short": "", "logo": "", "game": "", "players": [{"name": "", "ign": "x", "country": "us", "photo": "", "main": ""}]});
        let r = roster_rows(Some(&team), "left", Some(&["s1".to_string(), "s2".to_string()]), 5);
        let d: HashMap<_, _> = r.iter().map(|x| (x[0].clone(), x[1].clone())).collect();
        assert_eq!(d["Player 1"], "x");
        assert_eq!(d["Player 2"], "s2");
        assert_eq!(d["Player 1 flag"], "flags/us.svg");
        assert_eq!(d["No headshots"], "1");
    }
}
