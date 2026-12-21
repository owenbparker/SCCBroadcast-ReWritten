//! Port of apps/gfxengine/gfxengine/globalcfg.py: Global configuration, the
//! event's basics (the two teams, the series, the event) set once per
//! workspace and read by any graphic as the data source "Global", plus what
//! most graphics share (tournament logos, sponsors, background loop, ticker,
//! clock, timer, caster boxes, colours...).

use crate::py::{self, g, or_str};
use crate::{averages, matchup, results, schedule, standings, tournament};
use regex::Regex;
use scc_core::pyjson::py_str;
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

/// `DEFAULT` (a fresh copy).
pub fn default() -> Value {
    json!({
        "event": "", "stage": "", "best_of": 3, "game": "",
        "left": {"name": "", "short": "", "logo": "", "color": "#0b6b3a", "score": 0, "game": ""},
        "right": {"name": "", "short": "", "logo": "", "color": "#b8191c", "score": 0, "game": ""},
        "custom": [],
        "tournament_logo": "", "tournament_logo_wide": "",
        "game_logo": "",
        "sponsors": [], "sponsor_epoch": 0,
        "footer_white": true,
        "bgloop": {"on": true, "src": "", "color": "#2fa85a", "brightness": 1.6, "speed": 1},
        "ticker": [],
        "tournament": tournament::default(),
        "schedule": schedule::default(),
        "standings": standings::default(),
        "results": results::default(),
        "results_src": "manual",
        "clock": {"mode": "time", "until": "", "zone": "EST"},
        "timer": {"secs": 0, "from": 0, "down": false, "started": 0},
        "roster": "left",
        "roster_team": {"name": "", "game": ""},
        "desk": {"left": {"name": "", "game": ""}, "right": {"name": "", "game": ""}, "game": ""},
        "player_stats": "auto",
        "record_stats": true,
        "stats_from": averages::default(),
        "spotlight": "left 1",
        "cam_side": "left",
        "cam_player": "",
        "bug_loop": true,
        "bug_loop_zoom": 100,
        "h2h": {"left": "auto", "right": "auto", "mode": "recent", "count": 0, "unit": "series", "opp": "any",
                "manual": {"titles": ["", "", "", ""], "left": ["", "", "", ""], "right": ["", "", "", ""]}},
        "caster": {"count": 1, "primary": "#c2bdff", "secondary": "#001a1a"},
        "text": {"primary": "#ffffff", "secondary": "#ffc52a"},
        "accent": "#ffc52a",
        "accent2": "#000b05",
        "outputs_on": [],
        "pictures": {"team": {"left": "headshot", "right": "headshot"}, "player": {"left": "headshot", "right": "headshot"}},
        "team_colours": {},
    })
}

pub const CASTER_BOX: (f64, f64, f64, f64) = (619.0, 451.0, 683.0, 178.0);
pub const CASTER_BOTTOM: f64 = 975.0;
pub const CASTER_GAP: f64 = 40.0;

/// `CASTER_SCALE[count]` (and its `str()`).
pub fn caster_scale(count: i64) -> Option<(f64, &'static str)> {
    match count {
        1 => Some((1.0, "1")),
        2 => Some((1.0, "1")),
        3 => Some((0.85, "0.85")),
        4 => Some((0.63, "0.63")),
        _ => None,
    }
}

pub const ACCENT_GOLD: &str = "#ffc52a";

fn hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let (r, g, b) = (r / 255.0, g / 255.0, b / 255.0);
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let (lum, d) = ((mx + mn) / 2.0, mx - mn);
    if d == 0.0 {
        return (0.0, 0.0, lum);
    }
    let s = d / (1.0 - (2.0 * lum - 1.0).abs());
    let h = if mx == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if mx == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, s.min(1.0), lum)
}

fn rgb(h: f64, s: f64, lum: f64) -> (f64, f64, f64) {
    let c = (1.0 - (2.0 * lum - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = lum - c / 2.0;
    let idx = ((h / 60.0).floor() as i64).rem_euclid(6);
    let (r, g, b) = [(c, x, 0.0), (x, c, 0.0), (0.0, c, x), (0.0, x, c), (x, 0.0, c), (c, 0.0, x)][idx as usize];
    ((r + m) * 255.0, (g + m) * 255.0, (b + m) * 255.0)
}

/// How much a colour is the design's gold (0 to 1).
pub fn gold_weight(h: f64, s: f64, lum: f64) -> f64 {
    let dh = (h - 44.0).abs();
    let wh = if dh <= 9.0 { 1.0 } else { (1.0 - (dh - 9.0) / 8.0).max(0.0) };
    let ws = if s >= 0.6 { 1.0 } else { ((s - 0.4) / 0.2).max(0.0) };
    let wl = if (0.2..=0.85).contains(&lum) {
        1.0
    } else if lum < 0.2 {
        (1.0 - (0.2 - lum) / 0.1).max(0.0)
    } else {
        (1.0 - (lum - 0.85) / 0.1).max(0.0)
    };
    wh * ws * wl
}

static HEX6: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#[0-9a-fA-F]{6}$").unwrap());

fn hex_rgb(c: &str) -> Option<(f64, f64, f64)> {
    let n = u32::from_str_radix(c.get(1..)?, 16).ok()?;
    Some(((n >> 16 & 255) as f64, (n >> 8 & 255) as f64, (n & 255) as f64))
}

/// A colour ("#rrggbb") with its gold made the primary colour's.
pub fn accent_colour(c: &str, accent: &str) -> String {
    if !HEX6.is_match(c) || accent.is_empty() || accent.to_lowercase() == ACCENT_GOLD {
        return c.to_string();
    }
    let Some((r, gg, b)) = hex_rgb(c) else { return c.to_string() };
    let (h, s, lum) = hsl(r, gg, b);
    let w = gold_weight(h, s, lum);
    if w == 0.0 {
        return c.to_string();
    }
    let Some((ar, ag, ab)) = hex_rgb(accent) else { return c.to_string() };
    let (th, ts, tl) = hsl(ar, ag, ab);
    let (_gh, gs, gl) = hsl(255.0, 197.0, 42.0);
    let nl = if lum <= gl { lum * tl / gl } else { tl + (lum - gl) * (1.0 - tl) / (1.0 - gl) };
    let (nr, ng, nb) = rgb(th, ts * (s / gs).min(1.0), nl);
    let mut out = String::from("#");
    for (o, n2) in [(r, nr), (gg, ng), (b, nb)] {
        let v = py::round0(o * (1.0 - w) + n2 * w).clamp(0, 255);
        out.push_str(&format!("{:02x}", v));
    }
    out
}

/// Each caster box's "dx dy scale" from the design's place.
pub fn caster_moves(count: i64) -> Vec<String> {
    let (x, y, w, h) = CASTER_BOX;
    let (sc, sc_s) = caster_scale(count).unwrap_or((1.0, "1"));
    let n = count as f64;
    let total = n * w * sc + (n - 1.0) * CASTER_GAP;
    let left = (1920.0 - total) / 2.0;
    let dy = CASTER_BOTTOM - h * sc - y;
    (0..count)
        .map(|i| format!("{} {} {}", py::round0(left + i as f64 * (w * sc + CASTER_GAP) - x), py::round0(dy), sc_s))
        .collect()
}

pub fn clock_label(mode: &str) -> Option<&'static str> {
    match mode {
        "time" => Some("LOCAL TIME"),
        "soon" => Some("STARTING SOON"),
        "brb" => Some("BE RIGHT BACK"),
        _ => None,
    }
}
pub const TICKER_GAP: &str = "  |  ";
pub const TEAM_KEYS: [&str; 6] = ["name", "short", "logo", "color", "score", "game"];
pub const DEFAULT_LOOP: &str = "loops/scc-bg-loop.webm";

/// `GAME_LOGOS[code]`.
pub fn game_logo_of(code: &str) -> Option<&'static str> {
    Some(match code {
        "lol" => "games/lol.svg",
        "valorant" => "games/valorant.svg",
        "cod" => "games/cod.png",
        "rl" => "games/rocketleague.png",
        "smash" => "games/smash.png",
        "overwatch" => "games/overwatch.png",
        "r6" => "games/r6.png",
        "eafc" => "games/eafc.png",
        "cs2" => "games/cs2.png",
        _ => return None,
    })
}

fn game_codes(low: &str) -> &'static str {
    match low {
        "league" | "leagueoflegends" => "lol",
        "val" => "valorant",
        "callofduty" => "cod",
        "rocketleague" => "rl",
        "ssbu" | "smashultimate" | "supersmashbrosultimate" | "smashbros" => "smash",
        "ow" | "ow2" | "overwatch2" => "overwatch",
        "rainbowsix" | "siege" | "rainbowsixsiege" | "r6siege" | "rainbow6" => "r6",
        "easportsfc" | "fc" | "fifa" | "eafc25" | "eafc26" | "fc25" | "fc26" => "eafc",
        "counterstrike" | "counterstrike2" | "cs" | "csgo" => "cs2",
        _ => "",
    }
}

/// "VALORANT", "League of Legends", "cod"... -> "valorant", "lol", "cod".
pub fn game_code(name: &str) -> String {
    let low: String = name.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect();
    if game_logo_of(&low).is_some() {
        low
    } else {
        game_codes(&low).to_string()
    }
}

/// The game logo the graphics show.
pub fn game_logo(gl: &Value, live_game: &str) -> String {
    if py::truthy(g(gl, "game_logo")) {
        return py_str(&gl["game_logo"]);
    }
    for name in [live_game.to_string(), or_str(g(g(gl, "left"), "game")), or_str(g(g(gl, "right"), "game"))] {
        let code = game_code(&name);
        if let Some(p) = game_logo_of(&code) {
            return p.to_string();
        }
    }
    String::new()
}

const NAME_SUFFIXES: [&str; 14] = [
    "esports", "esport", "e-sports", "gaming", "gg", "club", "academy", "team", "college", "university", "univ", "varsity", "jv", "ec",
];

/// (small over, big low, big high, small under).
pub fn name_lines(name: &str) -> [String; 4] {
    let words: Vec<&str> = name.split_whitespace().collect();
    if words.len() >= 2 && NAME_SUFFIXES.contains(&words[words.len() - 1].to_lowercase().trim_matches('.')) {
        return [String::new(), String::new(), words[..words.len() - 1].join(" "), words[words.len() - 1].to_string()];
    }
    if words.len() >= 2 {
        return [words[..words.len() - 1].join(" "), words[words.len() - 1].to_string(), String::new(), String::new()];
    }
    [String::new(), words.join(" "), String::new(), String::new()]
}

/// A team picked from the Teams tab: {"name", "game"}.
pub fn team_pick(v: &Value) -> Value {
    json!({"name": py::clean_str(g(v, "name"), 120), "game": py::clean_str(g(v, "game"), 60)})
}

/// Team finder: `find(name, game)`.
pub type Find<'a> = &'a dyn Fn(&str, &str) -> Option<Value>;

/// The "Desk" table the CEN Desk Front TV board reads.
pub fn desk_rows(gl: &Value, find: Find, live_game: &str) -> Vec<Vec<String>> {
    desk_rows_clean(clean(gl), find, live_game)
}

/// [`desk_rows`] of a Global already cleaned (clean is idempotent).
pub fn desk_rows_clean(mut gc: Value, find: Find, live_game: &str) -> Vec<Vec<String>> {
    let pick = gc["desk"].clone();
    for side in ["left", "right"] {
        let p = &pick[side];
        let pname = py_str(&p["name"]);
        if pname.is_empty() {
            continue;
        }
        let pgame = py_str(&p["game"]);
        let team = find(&pname, &pgame)
            .unwrap_or_else(|| json!({"name": pname, "short": "", "logo": "", "color": "", "game": pgame}));
        let t = gc[side].clone();
        let tname = py_str(&team["name"]);
        let same = tname.to_lowercase() == py_str(&t["name"]).to_lowercase();
        let mut nt = t.as_object().cloned().unwrap_or_default();
        nt.insert("name".into(), Value::String(tname));
        nt.insert("short".into(), Value::String(or_str(g(&team, "short"))));
        nt.insert("logo".into(), Value::String(or_str(g(&team, "logo"))));
        let color = if py::truthy(g(&team, "color")) { team["color"].clone() } else { t["color"].clone() };
        nt.insert("color".into(), color);
        let game = if py::truthy(g(&team, "game")) { team["game"].clone() } else { t["game"].clone() };
        nt.insert("game".into(), game);
        nt.insert("score".into(), if same { t["score"].clone() } else { json!(0) });
        gc[side] = Value::Object(nt);
    }
    if let Some(logo) = pick["game"].as_str().and_then(game_logo_of) {
        gc["game_logo"] = json!(logo);
    }
    rows(&gc, live_game, Some(find))
}

/// `_num(v, lo, hi, default)`.
fn num(v: &Value, lo: Value, hi: Value, default: Value) -> Value {
    match py::pyfloat(v) {
        Some(f) => py::clamp_py(f, &lo, &hi),
        None => default,
    }
}

/// The (1:1, wide) tournament logos graphics show.
pub fn tournament_logos(gl: &Value) -> (String, String) {
    let square = or_str(g(gl, "tournament_logo"));
    let wide = or_str(g(gl, "tournament_logo_wide"));
    let a = if square.is_empty() { wide.clone() } else { square.clone() };
    let b = if wide.is_empty() { square } else { wide };
    (a, b)
}

static PLAYER_PICK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(left|right) ([1-9]|10)$").unwrap());
static UNTIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,2}:\d{2}$").unwrap());

/// `dict(DEFAULT[k], **(g.get(k) or {}))`.
fn merged(defaults: &Value, v: &Value) -> Value {
    let mut m = defaults.as_object().cloned().unwrap_or_default();
    if let Some(o) = v.as_object() {
        for (k, x) in o {
            m.insert(k.clone(), x.clone());
        }
    }
    Value::Object(m)
}

fn colour(v: &Value, d: &str) -> Value {
    match v.as_str() {
        Some(s) if HEX6.is_match(s) => Value::String(s.to_string()),
        _ => Value::String(d.to_string()),
    }
}

/// `clean(g)`: every field checked, in DEFAULT's order.
pub fn clean(gl: &Value) -> Value {
    let mut out = default();
    let def = default();
    let null = Value::Null;
    let gl = if gl.is_object() { gl } else { &null };
    for k in ["event", "stage", "game"] {
        let v = gl.get(k).unwrap_or(&out[k]);
        out[k] = json!(py::cut(&or_str(v), 200));
    }
    let bo = g(gl, "best_of");
    let bo = if py::truthy(bo) { py::pyint(bo) } else { Some(3) };
    if let Some(b) = bo {
        out["best_of"] = json!(b.clamp(1, 9));
    }
    for side in ["left", "right"] {
        let team = g(gl, side);
        let mut t = out[side].as_object().cloned().unwrap_or_default();
        if let Some(to) = team.as_object() {
            for k in TEAM_KEYS {
                if let Some(v) = to.get(k) {
                    t.insert(k.to_string(), v.clone());
                }
            }
        }
        let sc = &t["score"];
        let score = if py::truthy(sc) { py::pyint(sc).map(|i| i.max(0)).unwrap_or(0) } else { 0 };
        let mut nt = Map::new();
        for (k, v) in t {
            if k == "score" {
                nt.insert(k, json!(score));
            } else {
                nt.insert(k, json!(py::cut(&or_str(&v), 300)));
            }
        }
        out[side] = Value::Object(nt);
    }
    out["custom"] = Value::Array(
        py::list(g(gl, "custom"))
            .iter()
            .filter_map(|r| {
                let a = r.as_array()?;
                if a.len() < 2 || py_str(&a[0]).trim().is_empty() {
                    return None;
                }
                Some(json!([py::cut(&py_str(&a[0]), 80), py::cut(&py_str(&a[1]), 500)]))
            })
            .collect(),
    );
    for k in ["tournament_logo", "tournament_logo_wide", "game_logo"] {
        out[k] = json!(py::cut(&or_str(g(gl, k)), 300));
    }
    out["sponsors"] = Value::Array(
        py::list(g(gl, "sponsors"))
            .iter()
            .filter(|sp| sp.is_object() && py::truthy(g(sp, "logo")))
            .take(40)
            .map(|sp| {
                json!({"logo": py::cut(&py_str(&sp["logo"]), 300),
                       "secs": num(g(sp, "secs"), json!(1), json!(600), json!(10)),
                       "white": py::not_false(sp, "white")})
            })
            .collect(),
    );
    out["sponsor_epoch"] = num(g(gl, "sponsor_epoch"), json!(0), json!(1e11), json!(0));
    out["footer_white"] = json!(py::not_false(gl, "footer_white"));
    let lp = merged(&def["bgloop"], g(gl, "bgloop"));
    out["bgloop"] = json!({
        "on": py::truthy(g(&lp, "on")),
        "src": py::cut(&or_str(g(&lp, "src")), 300),
        "color": py::cut(&if py::truthy(g(&lp, "color")) { py_str(&lp["color"]) } else { "#2fa85a".into() }, 30),
        "brightness": num(g(&lp, "brightness"), json!(0), json!(4), json!(1.6)),
        "speed": num(g(&lp, "speed"), json!(0.1), json!(4), json!(1)),
    });
    out["ticker"] = Value::Array(
        py::list(g(gl, "ticker"))
            .iter()
            .map(|x| py_str(x).trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|s| json!(py::cut(&s, 300)))
            .take(40)
            .collect(),
    );
    out["tournament"] = tournament::clean(g(gl, "tournament"));
    out["schedule"] = schedule::clean(g(gl, "schedule"));
    out["standings"] = standings::clean(g(gl, "standings"));
    out["results"] = results::clean(g(gl, "results"));
    out["results_src"] = json!(if g(gl, "results_src") == "recent" { "recent" } else { "manual" });
    out["spotlight"] = json!(matchup::clean_spotlight(g(gl, "spotlight")));
    out["cam_side"] = json!(if g(gl, "cam_side") == "right" { "right" } else { "left" });
    out["cam_player"] = json!(py::clean_str(g(gl, "cam_player"), 120));
    out["bug_loop"] = json!(py::not_false(gl, "bug_loop"));
    let zoom = num(g(gl, "bug_loop_zoom"), json!(100), json!(400), json!(100));
    out["bug_loop_zoom"] = json!(py::round0(py::f64_of(&zoom)));
    out["h2h"] = matchup::clean_h2h(g(gl, "h2h"));
    let roster = g(gl, "roster");
    out["roster"] = if roster == "right" || roster == "team" { roster.clone() } else { json!("left") };
    out["roster_team"] = team_pick(g(gl, "roster_team"));
    if out["roster"] == "team" && out["roster_team"]["name"] == "" {
        out["roster"] = json!("left");
    }
    let desk = g(gl, "desk");
    let dgame = g(desk, "game").as_str().filter(|s| game_logo_of(s).is_some()).unwrap_or("");
    out["desk"] = json!({"left": team_pick(g(desk, "left")), "right": team_pick(g(desk, "right")), "game": dgame});
    let pick = or_str(g(gl, "player_stats"));
    out["player_stats"] = json!(if PLAYER_PICK.is_match(&pick) { pick } else { "auto".into() });
    out["record_stats"] = json!(py::not_false(gl, "record_stats"));
    out["stats_from"] = averages::clean(g(gl, "stats_from"));
    let caster = merged(&def["caster"], g(gl, "caster"));
    let cc = g(&caster, "count");
    let count = if py::truthy(cc) { py::pyint(cc).unwrap_or(1) } else { 1 };
    let pics_in = g(gl, "pictures");
    let pics = if pics_in.get("left").is_some() || pics_in.get("right").is_some() {
        json!({"team": pics_in, "player": pics_in})
    } else {
        pics_in.clone()
    };
    let mut pm = Map::new();
    for page in ["team", "player"] {
        let mut sm = Map::new();
        for side in ["left", "right"] {
            let v = if g(g(&pics, page), side) == "champion" { "champion" } else { "headshot" };
            sm.insert(side.into(), json!(v));
        }
        pm.insert(page.into(), Value::Object(sm));
    }
    out["pictures"] = Value::Object(pm);
    let mut tc = Map::new();
    if let Some(o) = g(gl, "team_colours").as_object() {
        for (cid, sides) in o.iter().take(500) {
            let mut picked = Map::new();
            for sd in ["left", "right"] {
                if g(sides, sd) == "secondary" {
                    picked.insert(sd.into(), json!("secondary"));
                }
            }
            if !picked.is_empty() && !cid.is_empty() {
                tc.insert(py::cut(cid, 60), Value::Object(picked));
            }
        }
    }
    out["team_colours"] = Value::Object(tc);
    out["outputs_on"] = Value::Array(
        py::list(g(gl, "outputs_on")).iter().filter_map(|i| i.as_str()).map(|s| json!(py::cut(s, 40))).take(200).collect(),
    );
    let primary = colour(g(&caster, "primary"), "#c2bdff");
    let secondary = colour(g(&caster, "secondary"), "#001a1a");
    let text_c = colour(g(&caster, "text"), secondary.as_str().unwrap_or(""));
    out["caster"] = json!({"count": if caster_scale(count).is_some() { count } else { 1 },
                           "primary": primary, "secondary": secondary, "text": text_c});
    let text = g(gl, "text");
    out["text"] = json!({"primary": colour(g(text, "primary"), "#ffffff"), "secondary": colour(g(text, "secondary"), "#ffc52a")});
    out["accent"] = json!(colour(g(gl, "accent"), "#ffc52a").as_str().unwrap_or("").to_lowercase());
    out["accent2"] = json!(colour(g(gl, "accent2"), "#000b05").as_str().unwrap_or("").to_lowercase());
    let clock = merged(&def["clock"], g(gl, "clock"));
    let until = or_str(g(&clock, "until")).trim().to_string();
    let mode = g(&clock, "mode").as_str().filter(|m| clock_label(m).is_some()).unwrap_or("time");
    out["clock"] = json!({"mode": mode, "until": if UNTIL.is_match(&until) { until } else { String::new() },
                          "zone": py::cut(&or_str(g(&clock, "zone")), 12)});
    let timer = merged(&def["timer"], g(gl, "timer"));
    out["timer"] = json!({
        "secs": num(g(&timer, "secs"), json!(0), json!(359999), json!(0)),
        "from": num(g(&timer, "from"), json!(0), json!(359999), json!(0)),
        "down": py::truthy(g(&timer, "down")),
        "started": num(g(&timer, "started"), json!(0), json!(1e11), json!(0)),
    });
    out
}

/// `time.time()`.
pub fn now() -> f64 {
    scc_core::util::now()
}

/// The timer's seconds at a moment (an int `secs` stays an int when stopped).
pub fn timer_now(t: &Value, now_: Option<f64>) -> Value {
    if !py::truthy(g(t, "started")) {
        return g(t, "secs").clone();
    }
    let run = now_.unwrap_or_else(now) - py::f64_of(&t["started"]);
    let secs = py::f64_of(&t["secs"]);
    if py::truthy(g(t, "down")) {
        let x = secs - run;
        py::num_f(if x > 0.0 { x } else { 0.0 })
    } else {
        py::num_f(secs + run)
    }
}

/// Running (a countdown that reached 0 has stopped).
pub fn timer_running(t: &Value, now_: Option<f64>) -> bool {
    py::truthy(g(t, "started")) && !(py::truthy(g(t, "down")) && py::f64_of(&timer_now(t, now_)) <= 0.0)
}

/// `round(x, 3)` keeping an int an int.
fn round3(v: &Value) -> Value {
    if v.is_f64() {
        py::num_f(py::round_n(v.as_f64().unwrap_or(0.0), 3))
    } else {
        v.clone()
    }
}

/// The timer after start / stop / toggle / reset / set.
pub fn timer_action(t: &Value, action: &str, secs: Option<&Value>, down: Option<&Value>, now_: Option<f64>) -> crate::error::R<Value> {
    let now_ = now_.filter(|n| *n != 0.0).unwrap_or_else(now);
    let running = timer_running(t, Some(now_));
    let mut t = t.clone();
    t["secs"] = round3(&timer_now(&t, Some(now_)));
    let action = if action == "toggle" { if running { "stop" } else { "start" } } else { action };
    let stamp = py::num_f(py::round_n(now_, 3));
    match action {
        "start" => {
            if py::truthy(g(&t, "down")) && py::f64_of(&t["secs"]) <= 0.0 {
                t["secs"] = t["from"].clone();
            }
            t["started"] = stamp;
        }
        "stop" => t["started"] = json!(0),
        "reset" => {
            t["secs"] = t["from"].clone();
            t["started"] = if running { stamp } else { json!(0) };
        }
        "set" => {
            if let Some(d) = down.filter(|d| !d.is_null()) {
                t["down"] = json!(py::truthy(d));
            }
            if let Some(s) = secs.filter(|s| !s.is_null()) {
                let v = num(s, json!(0), json!(359999), json!(0));
                t["secs"] = v.clone();
                t["from"] = v;
                t["started"] = if running { stamp } else { json!(0) };
            }
        }
        _ => return Err(crate::error::val("start, stop, toggle, reset or set")),
    }
    Ok(t)
}

/// Seconds from "m:ss", "h:mm:ss" or a number.
pub fn parse_secs(v: &Value) -> crate::error::R<f64> {
    let s = if py::truthy(v) { py_str(v) } else { "0".into() };
    let mut n = Vec::new();
    for x in s.trim().split(':') {
        if x.is_empty() {
            n.push(0.0);
        } else {
            n.push(py::parse_float(x).ok_or_else(|| crate::error::val("A time like 5:00 or 1:30:00"))?);
        }
    }
    let start = n.len().saturating_sub(3);
    Ok(n[start..].iter().fold(0.0, |total, x| total * 60.0 + x))
}

fn sponsor_keys(gl: &Value) -> Vec<(String, f64)> {
    py::list(g(gl, "sponsors")).iter().map(|s| (py_str(g(s, "logo")), py::f64_of(g(s, "secs")))).collect()
}

/// The rotation starts again from the first sponsor when the list changes.
pub fn sponsors_changed(old: &Value, mut new: Value) -> Value {
    if sponsor_keys(old) != sponsor_keys(&new) {
        new["sponsor_epoch"] = py::num_f(py::round_n(now(), 3));
    }
    new
}

/// (index of the sponsor showing, seconds it has left) at a moment, or (-1, 0).
pub fn sponsor_now(gl: &Value, now_: Option<f64>) -> (i64, f64) {
    let sp = py::list(g(gl, "sponsors"));
    if sp.is_empty() {
        return (-1, 0.0);
    }
    let total: f64 = sp.iter().map(|s| py::f64_of(&s["secs"])).sum();
    let mut t = (now_.unwrap_or_else(now) - py::f64_of(g(gl, "sponsor_epoch"))).rem_euclid(total);
    for (i, s) in sp.iter().enumerate() {
        let secs = py::f64_of(&s["secs"]);
        if t < secs {
            return (i as i64, secs - t);
        }
        t -= secs;
    }
    (sp.len() as i64 - 1, 0.0)
}

pub fn game_number(gl: &Value) -> String {
    if py::truthy(g(gl, "game")) {
        return py_str(&gl["game"]);
    }
    let l = py::int_loose(&gl["left"]["score"]);
    let r = py::int_loose(&gl["right"]["score"]);
    (l + r + 1).to_string()
}

/// The "Global" data source's table: label | value.
pub fn rows(gl: &Value, live_game: &str, find: Option<Find>) -> Vec<Vec<String>> {
    rows_clean(&clean(gl), live_game, find)
}

/// [`rows`] of a Global already cleaned.
pub fn rows_clean(gc: &Value, live_game: &str, find: Option<Find>) -> Vec<Vec<String>> {
    let r = |a: &str, b: String| vec![a.to_string(), b];
    let mut out = vec![
        r("Field", "Value".into()),
        r("Event", py_str(&gc["event"])),
        r("Stage", py_str(&gc["stage"])),
        r("Best of", py_str(&gc["best_of"])),
        r("Game", game_number(gc)),
    ];
    for side in ["left", "right"] {
        let t = &gc[side];
        let s_ = py::title(side);
        let name = py_str(&t["name"]);
        let score = t["score"].as_i64().unwrap_or(0);
        for k in ["name", "short", "logo", "color", "score", "game"] {
            out.push(vec![format!("{} {}", s_, k), py_str(&t[k])]);
        }
        let team = match find {
            Some(f) if !name.is_empty() => f(&name, &py_str(&t["game"])),
            _ => None,
        }
        .unwrap_or(Value::Null);
        let overlay = if py::truthy(g(&team, "overlay")) { py_str(&team["overlay"]) } else { name.clone() };
        let color2 = if py::truthy(g(&team, "color2")) { py_str(&team["color2"]) } else { py_str(&t["color"]) };
        out.push(vec![format!("{} overlay name", s_), overlay]);
        out.push(vec![format!("{} secondary color", s_), color2]);
        let lines = name_lines(&name);
        for (k, v) in ["small over", "big low", "big high", "small under"].iter().zip(lines) {
            out.push(vec![format!("{} name {}", s_, k), v]);
        }
        for n in 1..=4 {
            out.push(vec![format!("{} won {}", s_, n), if score >= n { "1".into() } else { String::new() }]);
        }
    }
    let bo = gc["best_of"].as_i64().unwrap_or(3);
    for n in 1..=4 {
        out.push(vec![format!("Game box {}", n), if n <= (bo + 1).div_euclid(2) { "1".into() } else { String::new() }]);
    }
    let lp = &gc["bgloop"];
    let sp = py::list(&gc["sponsors"]);
    let (square, wide) = tournament_logos(gc);
    let ticker: Vec<String> = py::list(&gc["ticker"]).iter().map(py_str).collect();
    let mode = py_str(&gc["clock"]["mode"]);
    let tm = &gc["timer"];
    let zoom = gc["bug_loop_zoom"].as_f64().unwrap_or(100.0) / 100.0;
    out.extend([
        r("Tournament logo", square),
        r("Tournament logo wide", wide),
        r("Game logo", game_logo(gc, live_game)),
        r("Sponsor logo", sp.first().map(|s| py_str(&s["logo"])).unwrap_or_default()),
        r("Sponsors", sp.len().to_string()),
        r(
            "BG loop",
            if py::truthy(&lp["on"]) {
                let src = py_str(&lp["src"]);
                if src.is_empty() { DEFAULT_LOOP.into() } else { src }
            } else {
                String::new()
            },
        ),
        r("BG loop colour", py_str(&lp["color"])),
        r("BG loop brightness", py_str(&lp["brightness"])),
        r("BG loop speed", py_str(&lp["speed"])),
        r("Ticker", ticker.join(TICKER_GAP) + if ticker.is_empty() { "" } else { TICKER_GAP }),
        r("Clock mode", mode.clone()),
        r("Clock until", py_str(&gc["clock"]["until"])),
        r("Clock zone", py_str(&gc["clock"]["zone"])),
        r("Clock label", clock_label(&mode).unwrap_or("LOCAL TIME").into()),
        r("Timer secs", py_str(&tm["secs"])),
        r("Timer started", py_str(&tm["started"])),
        r("Timer down", if py::truthy(&tm["down"]) { "1".into() } else { String::new() }),
        r("Bug loop", if py::truthy(&gc["bug_loop"]) { "1".into() } else { String::new() }),
        r("Bug loop zoom", scc_core::pyjson::py_float(zoom)),
    ]);
    let c = &gc["caster"];
    let count = c["count"].as_i64().unwrap_or(1);
    let moves = caster_moves(count);
    let accent = py_str(&gc["accent"]);
    out.extend([
        r("Caster boxes", count.to_string()),
        r("Caster primary", py_str(&c["primary"])),
        r("Caster secondary", py_str(&c["secondary"])),
        r("Caster text", py_str(&c["text"])),
        r("Text primary", py_str(&gc["text"]["primary"])),
        r("Text secondary", accent_colour(&py_str(&gc["text"]["secondary"]), &accent)),
        r("Primary colour", accent.clone()),
        r("Secondary colour", py_str(&gc["accent2"])),
    ]);
    for i in 0..4usize {
        let shown = (i as i64) < count;
        out.push(vec![format!("Caster {} shown", i + 1), if shown { "1".into() } else { String::new() }]);
        out.push(vec![format!("Caster {} move", i + 1), if shown { moves.get(i).cloned().unwrap_or_default() } else { String::new() }]);
    }
    for kv in py::list(&gc["custom"]) {
        out.push(vec![py_str(&kv[0]), py_str(&kv[1])]);
    }
    out
}

/// The "Team colours" table.
pub fn team_colour_rows(gl: &Value) -> Vec<Vec<String>> {
    team_colour_rows_clean(&clean(gl))
}

/// [`team_colour_rows`] of a Global already cleaned.
pub fn team_colour_rows_clean(gc: &Value) -> Vec<Vec<String>> {
    let mut out = vec![vec!["Graphic".to_string(), "Left".into(), "Right".into()]];
    if let Some(o) = gc["team_colours"].as_object() {
        for (cid, sides) in o {
            let side = |sd: &str| sides.get(sd).map(py_str).unwrap_or_else(|| "primary".into());
            out.push(vec![cid.clone(), side("left"), side("right")]);
        }
    }
    out
}

/// The "Sponsors" table: logo | seconds | epoch | white in rows.
pub fn sponsor_rows(gl: &Value) -> Vec<Vec<String>> {
    sponsor_rows_clean(&clean(gl))
}

/// [`sponsor_rows`] of a Global already cleaned.
pub fn sponsor_rows_clean(gc: &Value) -> Vec<Vec<String>> {
    let mut out = vec![vec!["Logo".to_string(), "Seconds".into(), "Epoch".into(), "White".into()]];
    let fw = py::truthy(&gc["footer_white"]);
    for s in py::list(&gc["sponsors"]) {
        out.push(vec![
            py_str(&s["logo"]),
            py_str(&s["secs"]),
            py_str(&gc["sponsor_epoch"]),
            if py::truthy(&s["white"]) && fw { "1".into() } else { String::new() },
        ]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_is_idempotent() {
        // data_snapshot leans on this: it builds the tables from Global
        // cleaned once, where the Python cleans it again in each.
        for raw in [
            json!(null),
            json!({}),
            json!({"best_of": "5", "left": {"name": "x".repeat(300), "score": "2", "color": "bad"}, "right": {"score": -4},
                   "sponsors": [{"logo": "a.png", "secs": 0, "white": 1}, {"logo": "b.png", "secs": "12.5"}, {"secs": 3}, "zz"],
                   "footer_white": true, "sponsor_epoch": "nope", "bgloop": {"speed": 9}, "timer": {"secs": 90, "running": "yes"},
                   "team_colours": {"lt": {"left": "secondary", "right": 7}, "bad": 3},
                   "desk": {"left": {"name": "A", "game": "VALORANT"}, "game": "VALORANT"},
                   "tournament": {"size": "6", "type": "double", "teams": ["A", "B", null, 4], "results": {"w1-1": {"a": "3", "b": "x"}}},
                   "schedule": {"count": "9", "matches": [{"a": "A", "b": "B", "date": "2026-13-45", "time": "25:99"}, 5]},
                   "standings": {"stat": "W", "rows": [{"team": "A", "w": "3", "l": null}, []]},
                   "results": [{"a": "A", "b": "B", "sa": "2", "sb": 1}, "x"],
                   "player_stats": 5, "roster": "team", "roster_team": {"name": "A"}, "pictures": {"lt": "zz"}}),
        ] {
            let once = clean(&raw);
            assert_eq!(clean(&once), once, "{raw}");
        }
    }

    #[test]
    fn clean_keeps_python_types() {
        let c = clean(&json!({"best_of": "5", "left": {"name": "SCC", "score": "2", "extra": 1},
                              "sponsors": [{"logo": "a.png", "secs": 0}, {"logo": "b.png", "secs": "12.5"}, {"secs": 3}],
                              "bgloop": {"speed": 9}, "timer": {"secs": 90}}));
        assert_eq!(c["best_of"], json!(5));
        assert_eq!(c["left"], json!({"name": "SCC", "short": "", "logo": "", "color": "#0b6b3a", "score": 2, "game": ""}));
        assert_eq!(c["sponsors"], json!([{"logo": "a.png", "secs": 1, "white": true}, {"logo": "b.png", "secs": 12.5, "white": true}]));
        assert_eq!(c["bgloop"]["speed"], json!(4));
        assert_eq!(c["bgloop"]["brightness"], json!(1.6));
        assert_eq!(c["timer"]["secs"], json!(90.0));
        assert_eq!(c["caster"]["text"], json!("#001a1a"));
        let keys: Vec<&String> = c.as_object().unwrap().keys().collect();
        let dk: Vec<String> = default().as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys.len(), dk.len());
    }

    #[test]
    fn helpers() {
        assert_eq!(caster_moves(1), vec!["0 346 1"]);
        assert_eq!(caster_moves(3).len(), 3);
        assert_eq!(game_code("League of Legends"), "lol");
        assert_eq!(game_code("VALORANT"), "valorant");
        assert_eq!(name_lines("St. Clair Saints")[0], "St. Clair");
        assert_eq!(name_lines("Fuel Esports")[2], "Fuel");
        assert_eq!(parse_secs(&json!("1:30")).unwrap(), 90.0);
        assert!(parse_secs(&json!("x")).is_err());
        assert_eq!(accent_colour("#ffc52a", "#ffc52a"), "#ffc52a");
        assert_eq!(accent_colour("#ffc52a", "#ff0000"), "#ff0000");
        let t = json!({"secs": 10, "from": 10, "down": true, "started": 0});
        let t2 = timer_action(&t, "start", None, None, Some(100.0)).unwrap();
        assert_eq!(t2["started"], json!(100.0));
        assert_eq!(timer_now(&t2, Some(104.0)), json!(6.0));
        assert_eq!(sponsor_now(&json!({"sponsors": [{"secs": 5}, {"secs": 5}], "sponsor_epoch": 0}), Some(7.0)), (1, 3.0));
    }
}
