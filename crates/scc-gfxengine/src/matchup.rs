//! Port of apps/gfxengine/gfxengine/matchup.py: one player in the spotlight
//! (the "Spotlight" table) and two players head to head (the "Head to head"
//! table).

use crate::matchstats::{self, Unit, Window};
use crate::py::{self, g, list};
use crate::stats::{self, is_int, kd, pstat, show, values};
use crate::teams::player_picture;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

pub const SIDES: [&str; 2] = ["left", "right"];

/// The four rows for each game; "adr|fk": ADR when the HUD reports it, else first kills.
fn row_defs(game: &str) -> [&'static str; 4] {
    match game {
        "lol" => ["kda", "cs", "kp", "dmg"],
        "rl" => ["goals", "saves", "assists", "score"],
        "overwatch" => ["kda", "dmg", "kp", "healing"],
        "cod" => ["kda", "dmg", "kp", "kd"],
        "r6" => ["kdl", "entry", "kost", "eps"],
        "cs2" => ["kda", "adr", "hs", "kd"],
        _ => ["kda", "adr|fk", "kp", "acs"],
    }
}

fn title_of(k: &str) -> String {
    match k {
        "kda" => "K/D/A",
        "adr" => "ADR",
        "hs" => "HS%",
        "fk" => "FK",
        "kp" => "KP%",
        "acs" => "ACS",
        "cs" => "CS",
        "dmg" => "DMG",
        "healing" => "HEAL",
        "kd" => "K/D",
        "kdl" => "K/D",
        "entry" => "ENTRY",
        "kost" => "KOST",
        "eps" => "EPS",
        "goals" => "GOALS",
        "saves" => "SAVES",
        "assists" => "AST",
        "score" => "SCORE",
        other => return other.to_uppercase(),
    }
    .to_string()
}

fn empty_of(k: &str) -> &'static str {
    match k {
        "kda" => "0/0/0",
        "kp" => "0%",
        "kd" => "0.00",
        _ => "0",
    }
}

fn pick_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^(left|right) ([1-9]|10)$").unwrap())
}

fn num_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^([1-9]|10)$").unwrap())
}

pub fn clean_spotlight(v: &Value) -> String {
    let s = py::or_str(v);
    if pick_re().is_match(&s) {
        s
    } else {
        "left 1".into()
    }
}

fn four(xs: &Value) -> Value {
    let mut out: Vec<Value> = list(xs).iter().take(4).map(|x| json!(py::cut(py::str_or_blank(x).trim(), 40))).collect();
    while out.len() < 4 {
        out.push(json!(""));
    }
    Value::Array(out)
}

/// Averages against "any" team, or only "this" match's opponent.
pub fn clean_opp(v: &Value) -> &'static str {
    if v == "this" {
        "this"
    } else {
        "any"
    }
}

pub fn clean_h2h(v: &Value) -> Value {
    let e = py::obj();
    let v = if v.is_object() { v } else { &e };
    let mut out = Map::new();
    for side in SIDES {
        let x = { let s = py::or_str(g(v, side)); if s.is_empty() { "auto".to_string() } else { s } };
        out.insert(side.into(), json!(if num_re().is_match(&x) { x } else { "auto".into() }));
    }
    out.insert("mode".into(), json!(if g(v, "mode") == "manual" { "manual" } else { "recent" }));
    out.insert("count".into(), json!(matchstats::clean_count(v.get("count").unwrap_or(&json!(0)))));
    // (saved before there was a choice: they counted series, against anyone)
    out.insert("unit".into(), json!(Unit::of(g(v, "unit"), Unit::Series).key()));
    out.insert("opp".into(), json!(clean_opp(g(v, "opp"))));
    let m = if g(v, "manual").is_object() { g(v, "manual") } else { &e };
    out.insert("manual".into(), json!({"titles": four(g(m, "titles")), "left": four(g(m, "left")), "right": four(g(m, "right"))}));
    Value::Object(out)
}

fn player(team: &Value, n: i64) -> Option<Value> {
    let players = list(g(team, "players"));
    if n > 0 && n as usize <= players.len() {
        Some(players[n as usize - 1].clone())
    } else {
        None
    }
}

fn game_label(game: &str) -> String {
    match game {
        "League of Legends" => "LEAGUE",
        "Rocket League" => "ROCKET LEAGUE",
        "Call of Duty" => "CALL OF DUTY",
        "Super Smash Bros. Ultimate" => "SMASH",
        other => other,
    }
    .to_string()
}

fn s(v: &Value, k: &str) -> String {
    py::or_str(g(v, k))
}

/// `a or b or c...` of strings.
fn first(xs: &[String]) -> String {
    xs.iter().find(|x| !x.is_empty()).cloned().unwrap_or_default()
}

fn r(a: impl Into<String>, b: impl Into<String>) -> Vec<String> {
    vec![a.into(), b.into()]
}

/// find(side) -> that side's team from the team list; eafc: the EA FC HUD's fields.
pub fn spotlight_rows(gl: &Value, find: &dyn Fn(&str) -> Option<Value>, eafc: &Map<String, Value>) -> Vec<Vec<String>> {
    let pick = clean_spotlight(g(gl, "spotlight"));
    let (side, n) = pick.split_once(' ').unwrap();
    let team = find(side).unwrap_or_else(py::obj);
    let gt = &gl[side];
    let p = player(&team, n.parse().unwrap_or(1)).unwrap_or_else(|| json!({"name": "", "ign": "", "country": "", "photo": ""}));
    let short = first(&[s(gt, "short"), s(&team, "short"), s(gt, "name")]);
    let game = game_label(&first(&[s(&team, "game"), s(gt, "game")]));
    let pgame = first(&[s(&team, "game"), s(gt, "game")]);
    let country = py::str_or_blank(g(&p, "country"));
    let line: Vec<&str> = [short.as_str(), game.as_str()].into_iter().filter(|x| !x.is_empty()).collect();
    let mut out = vec![
        r("Field", "Value"),
        r("Pick", pick.clone()),
        r("Side", side),
        r("Name", first(&[s(&p, "name"), s(&p, "ign")])),
        r("ID", py::str_or_blank(g(&p, "ign"))),
        r("Headshot", player_picture(&p, &pgame)),
        r("Country", country.clone()),
        r("Flag", if country.is_empty() { String::new() } else { crate::teams::flag(&country) }),
        r("Team", first(&[s(gt, "name"), s(&team, "name")])),
        r("Team short", short.clone()),
        r("Team logo", first(&[s(gt, "logo"), s(&team, "logo")])),
        r("Team color", py::str_or_blank(gt.get("color").unwrap_or(&json!("")))),
        r("Game", game.clone()),
        r("Line", line.join(" ")),
    ];
    out.extend(names(find));
    out.extend(solo(gl, find, eafc));
    out
}

fn solo(gl: &Value, find: &dyn Fn(&str) -> Option<Value>, eafc: &Map<String, Value>) -> Vec<Vec<String>> {
    let mut out: Map<String, Value> = Map::new();
    for side in SIDES {
        let typed = eafc.get(&format!("{}_typed", side)).map(py::or_str).unwrap_or_default().trim().to_string();
        let p = find(side).and_then(|t| player(&t, 1)).unwrap_or_else(py::obj);
        out.insert(side.into(), json!(first(&[typed, s(&p, "name"), s(&p, "ign"), s(&gl[side], "name")])));
    }
    let mut cam = if g(gl, "cam_side") == "right" { "right" } else { "left" };
    let who = py::or_str(g(gl, "cam_player")).trim().to_lowercase();
    if !who.is_empty() {
        cam = [cam, "left", "right"].into_iter().find(|sd| py::pystr(&out[*sd]).trim().to_lowercase() == who).unwrap_or(cam);
    }
    let half = !matches!(eafc.get("half").map(py::or_str).as_deref(), None | Some("") | Some("0"));
    let pitch = if half { ("right", "left") } else { ("left", "right") };
    vec![
        r("Left solo", py::pystr(&out["left"])),
        r("Right solo", py::pystr(&out["right"])),
        r("Cam side", cam),
        r("Cam name", py::pystr(&out[cam])),
        r("Pitch left name", py::pystr(&out[pitch.0])),
        r("Pitch right name", py::pystr(&out[pitch.1])),
    ]
}

fn names(find: &dyn Fn(&str) -> Option<Value>) -> Vec<Vec<String>> {
    let mut out = vec![];
    for side in SIDES {
        let t = find(side).unwrap_or_else(py::obj);
        for (n, p) in list(g(&t, "players")).iter().take(10).enumerate() {
            out.push(r(format!("{} player {}", py::title(side), n + 1), first(&[s(p, "name"), s(p, "ign")])));
        }
    }
    out
}

fn rank(game: &str, p: &Value) -> (i64, i64, i64, i64) {
    let v = values(game, p);
    let last = row_defs(game)[3];
    let f0 = match v.get(last) {
        Some(x) if is_int(x) => x.as_i64().unwrap_or(0),
        _ => pstat(p, 0),
    };
    (f0, pstat(p, 0), pstat(p, 2), -pstat(p, 1))
}

fn value(key: &str, game: &str, p: Option<&Value>, team_kills: i64) -> String {
    let Some(p) = p else { return empty_of(key).into() };
    let v = values(game, p);
    if key == "kp" {
        let (k, a) = (pstat(p, 0), pstat(p, 2));
        return if team_kills != 0 { format!("{}%", py::round0(100.0 * (k + a) as f64 / team_kills as f64)) } else { "0%".into() };
    }
    if key == "kd" {
        return kd(pstat(p, 0), pstat(p, 1));
    }
    show(key, Some(v.get(key).unwrap_or(&json!(""))))
}

pub fn game_key(name: &str) -> Option<&'static str> {
    let low = name.trim().to_lowercase();
    for (k, n) in stats::GAMES {
        if n.to_lowercase() == low {
            return Some(k);
        }
    }
    match low.as_str() {
        "league" => Some("lol"),
        "val" => Some("valorant"),
        "rocket league" => Some("rl"),
        "call of duty" => Some("cod"),
        "siege" => Some("r6"),
        _ => None,
    }
}

fn row_keys(game: &str, has: &dyn Fn(&str) -> bool) -> Vec<String> {
    row_defs(game)
        .iter()
        .map(|k| match k.split_once('|') {
            Some((a, b)) => if has(a) { a } else { b }.to_string(),
            None => k.to_string(),
        })
        .collect()
}

fn game_of(gl: &Value, st: Option<&Value>, saved: &[Value]) -> String {
    if let Some(st) = st {
        let gm = py::or_str(g(st, "game"));
        if !gm.is_empty() {
            return gm;
        }
    }
    for side in SIDES {
        if let Some(k) = game_key(&py::or_str(g(&gl[side], "game"))) {
            return k.into();
        }
    }
    let teams: std::collections::HashSet<String> =
        SIDES.iter().map(|sd| py::or_str(g(&gl[*sd], "name")).trim().to_lowercase()).filter(|x| !x.is_empty()).collect();
    for rec in saved.iter().rev() {
        if py::truthy(g(rec, "game")) && SIDES.iter().any(|sd| teams.contains(&py::pystr(&rec[*sd]["name"]).trim().to_lowercase())) {
            return py::pystr(&rec["game"]);
        }
    }
    "valorant".into()
}

fn has_value(p: &Value, a: &str) -> bool {
    !matches!(g(g(p, "values"), a), Value::Null) && g(g(p, "values"), a) != ""
}

/// The "Head to head" table (see the Python).
pub fn h2h_rows(
    gl: &Value,
    st: Option<&Value>,
    find: &dyn Fn(&str) -> Option<Value>,
    ign_match: &dyn Fn(&Value, &str) -> Option<Value>,
    saved: &[Value],
) -> Vec<Vec<String>> {
    let st = st.filter(|x| py::truthy(x));
    let h = clean_h2h(g(gl, "h2h"));
    let mode = py::pystr(&h["mode"]);
    let count = h["count"].as_i64().unwrap_or(0);
    let recent = mode == "recent" && count != 0;
    let unit = Unit::of(&h["unit"], Unit::Series);
    let only_this = h["opp"] == "this";
    let game = if recent || mode == "manual" {
        game_of(gl, st, saved)
    } else {
        st.map(|x| py::or_str(g(x, "game"))).filter(|x| !x.is_empty()).unwrap_or_else(|| "valorant".into())
    };
    let keys = if recent {
        let has = |a: &str| {
            saved.iter().filter(|rec| g(rec, "game") == game.as_str()).any(|rec| matchstats::players(rec, None).iter().any(|(_, p)| has_value(p, a)))
        };
        row_keys(&game, &has)
    } else {
        let players: Vec<Value> = SIDES
            .iter()
            .flat_map(|sd| st.map(|x| list(g(g(x, sd), "players")).to_vec()).unwrap_or_default())
            .filter(|p| py::truthy(&p["name"]))
            .collect();
        let has = |a: &str| players.iter().any(|p| has_value(p, a));
        row_keys(&game, &has)
    };
    let mut titles: Vec<String> = keys.iter().map(|k| title_of(k)).collect();
    let (status, source) = if mode == "manual" {
        titles = list(&h["manual"]["titles"]).iter().enumerate().map(|(i, t)| { let t = py::pystr(t); if t.is_empty() { titles[i].clone() } else { t } }).collect();
        ("MANUAL".to_string(), String::new())
    } else if recent {
        ("RECENT".to_string(), String::new())
    } else {
        (if st.is_some() { "LIVE" } else { "" }.to_string(), if st.is_some() { matchstats::count_label(0, unit, &game) } else { String::new() })
    };
    let mut out = vec![
        r("Field", "Value"),
        r("Game", game.clone()),
        r("Status", status),
        r("Mode", mode.clone()),
        r("Source", source),
        r("Matches", if mode == "manual" { String::new() } else { count.to_string() }),
    ];
    for (i, t) in titles.iter().enumerate() {
        out.push(r(format!("Row {} title", i + 1), t.clone()));
    }
    let mut found = 0;
    for side in SIDES {
        let sn = py::title(side);
        let team = find(side).unwrap_or_else(py::obj);
        let gt = &gl[side];
        let team_name = first(&[s(gt, "name"), s(&team, "name")]);
        let pick = py::pystr(&h[side]);
        let (mut role, mut games) = (String::new(), String::new());
        let (roster_p, name, ign, vals): (Value, String, String, Vec<String>);
        if mode == "manual" {
            let rp = player(&team, if pick == "auto" { 1 } else { pick.parse().unwrap_or(1) }).unwrap_or_else(py::obj);
            name = first(&[s(&rp, "name"), s(&rp, "ign")]);
            ign = s(&rp, "ign");
            vals = list(&h["manual"][side]).iter().enumerate().map(|(i, v)| { let v = py::pystr(v); if v.is_empty() { empty_of(&keys[i]).to_string() } else { v } }).collect();
            roster_p = rp;
        } else if recent {
            let other = py::or_str(g(&gl[if side == "left" { "right" } else { "left" }], "name"));
            let w = Window { unit, n: count, vs: only_this.then_some(other.as_str()) };
            let (rp, agg, n, units) = recent_player(saved, &game, &team, &team_name, &pick, w, &keys, ign_match);
            found = found.max(units);
            let rp = rp.unwrap_or_else(py::obj);
            let aname = agg.get("_name").map(py::pystr).unwrap_or_default();
            name = first(&[s(&rp, "name"), s(&rp, "ign"), aname.clone()]);
            ign = first(&[s(&rp, "ign"), aname]);
            role = agg.get("_character").map(py::pystr).unwrap_or_default();
            vals = keys.iter().map(|k| if n > 0 { agg.get(k).map(py::pystr).unwrap_or_else(|| empty_of(k).into()) } else { empty_of(k).into() }).collect();
            games = n.to_string();
            roster_p = rp;
        } else {
            let sp: Vec<Value> = st.map(|x| list(g(g(x, side), "players")).to_vec()).unwrap_or_default().into_iter().filter(|p| py::truthy(&p["name"])).collect();
            let team_kills: i64 = sp.iter().map(|p| pstat(p, 0)).sum();
            let rp: Option<Value>;
            let mut stat_p: Option<Value> = None;
            if pick == "auto" {
                if !sp.is_empty() {
                    let mut best = &sp[0];
                    for p in &sp[1..] {
                        if rank(&game, p) > rank(&game, best) {
                            best = p;
                        }
                    }
                    stat_p = Some(best.clone());
                    rp = ign_match(&team, &py::pystr(&best["name"]));
                } else {
                    rp = player(&team, 1);
                }
            } else {
                let pn: i64 = pick.parse().unwrap_or(1);
                rp = player(&team, pn);
                if let Some(rpp) = &rp {
                    let ids: Vec<String> = [g(rpp, "ign"), g(rpp, "name")].iter().filter(|x| py::truthy(x)).map(|x| py::pystr(x).to_lowercase()).collect();
                    stat_p = sp.iter().find(|p| ids.contains(&py::pystr(&p["name"]).to_lowercase())).cloned();
                } else if pn as usize <= sp.len() {
                    stat_p = Some(sp[pn as usize - 1].clone());
                }
            }
            let rpv = rp.unwrap_or_else(py::obj);
            let spn = stat_p.as_ref().map(|p| py::str_or_blank(&p["name"])).unwrap_or_default();
            name = first(&[s(&rpv, "name"), s(&rpv, "ign"), spn.clone()]);
            ign = first(&[s(&rpv, "ign"), spn]);
            role = stat_p.as_ref().map(|p| py::str_or_blank(p.get("character").unwrap_or(&json!("")))).unwrap_or_default();
            vals = keys.iter().map(|k| value(k, &game, stat_p.as_ref(), team_kills)).collect();
            games = if stat_p.is_some() { "1".into() } else { String::new() };
            roster_p = rpv;
        }
        let pgame = first(&[s(&team, "game"), game.clone()]);
        out.push(r(format!("{} name", sn), name));
        out.push(r(format!("{} ID", sn), ign));
        out.push(r(format!("{} headshot", sn), player_picture(&roster_p, &pgame)));
        out.push(r(format!("{} role", sn), role));
        out.push(r(format!("{} team", sn), team_name));
        out.push(r(format!("{} team short", sn), first(&[s(gt, "short"), s(&team, "short"), s(gt, "name")])));
        out.push(r(format!("{} team logo", sn), first(&[s(gt, "logo"), s(&team, "logo")])));
        out.push(r(format!("{} pick", sn), pick));
        out.push(r(format!("{} games", sn), games));
        for (i, v) in vals.iter().enumerate() {
            out.push(r(format!("{} row {}", sn, i + 1), v.clone()));
        }
    }
    if recent {
        // (how many there really were: fewer than asked for are averaged as they are)
        let label = matchstats::found_label(count, found, unit, &game);
        if let Some(row) = out.iter_mut().find(|x| x[0] == "Source") {
            row[1] = label;
        }
    }
    let (w1, w2, played) = matchstats::meetings(saved, &game, g(&gl["left"], "name"), g(&gl["right"], "name"), unit, if recent { count } else { -1 });
    out.push(r("Left series wins", w1.to_string()));
    out.push(r("Right series wins", w2.to_string()));
    out.push(r("Meetings", played.to_string()));
    out.push(r("Record", if played > 0 { format!("{}-{}", w1, w2) } else { String::new() }));
    out
}

#[allow(clippy::too_many_arguments)]
fn recent_player(
    saved: &[Value],
    game: &str,
    team: &Value,
    team_name: &str,
    pick: &str,
    w: Window,
    keys: &[String],
    ign_match: &dyn Fn(&Value, &str) -> Option<Value>,
) -> (Option<Value>, Map<String, Value>, usize, usize) {
    let units = |games: &[matchstats::Game]| matchstats::units_in(&games.iter().map(|x| x.0).collect::<Vec<_>>(), w.unit);
    if pick != "auto" {
        let Some(rp) = player(team, pick.parse().unwrap_or(1)) else { return (None, Map::new(), 0, 0) };
        let ids = [g(&rp, "ign").clone(), g(&rp, "name").clone()];
        let refs: Vec<&Value> = ids.iter().collect();
        let games = matchstats::player_games(saved, game, &refs, w);
        let (mut agg, n) = matchstats::aggregate(game, &games);
        if let Some(gm) = games.first() {
            agg.insert("_character".into(), json!(py::str_or_blank(gm.2.get("character").unwrap_or(&json!("")))));
        }
        return (Some(rp), agg, n, units(&games));
    }
    type Best = Option<((f64, f64), String, Map<String, Value>, usize, usize)>;
    let mut best: Best = None;
    for ign in matchstats::team_players(saved, game, team_name, w) {
        let iv = json!(ign);
        let games = matchstats::player_games(saved, game, &[&iv], w);
        let (mut agg, n) = matchstats::aggregate(game, &games);
        if n == 0 {
            continue;
        }
        agg.insert("_name".into(), json!(ign));
        agg.insert("_character".into(), json!(py::str_or_blank(games[0].2.get("character").unwrap_or(&json!("")))));
        let rk = matchstats::rank_key(&agg, keys);
        if best.as_ref().map(|b| rk > b.0).unwrap_or(true) {
            best = Some((rk, ign, agg, n, units(&games)));
        }
    }
    match best {
        None => (player(team, 1), Map::new(), 0, 0),
        Some((_, ign, agg, n, u)) => (ign_match(team, &ign), agg, n, u),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spotlight_and_h2h() {
        let gl = crate::globalcfg::clean(&json!({"left": {"name": "SCC", "short": "SCC", "game": "VALORANT"}, "right": {"name": "GMU"},
            "spotlight": "left 2", "cam_player": "bob"}));
        let team = json!({"name": "SCC", "game": "VALORANT", "players": [{"name": "Al", "ign": "al#1", "country": "us", "photo": ""},
                                                                          {"name": "Bob", "ign": "bobby", "country": "", "photo": "library/teams/players/b.png"}]});
        let find = |side: &str| if side == "left" { Some(team.clone()) } else { None };
        let rows = spotlight_rows(&gl, &find, &Map::new());
        let d: std::collections::HashMap<_, _> = rows.iter().map(|x| (x[0].clone(), x[1].clone())).collect();
        assert_eq!(d["Name"], "Bob");
        assert_eq!(d["Headshot"], "library/teams/players/b.png");
        assert_eq!(d["Line"], "SCC VALORANT");
        assert_eq!(d["Left player 1"], "Al");
        assert_eq!(d["Left solo"], "Al");
        assert_eq!(d["Cam side"], "left");
        let ign = |t: &Value, n: &str| crate::teams::player_named(t, n);
        let h = h2h_rows(&gl, None, &find, &ign, &[]);
        let d: std::collections::HashMap<_, _> = h.iter().map(|x| (x[0].clone(), x[1].clone())).collect();
        assert_eq!(d["Game"], "valorant");
        assert_eq!(d["Row 2 title"], "FK");
        assert_eq!(d["Left name"], "Al");
        assert_eq!(d["Left row 1"], "0/0/0");
        assert_eq!(d["Record"], "");
        let c = clean_h2h(&json!({"left": "3", "right": "x", "mode": "manual", "manual": {"titles": ["A"]}}));
        assert_eq!(c["left"], "3");
        assert_eq!(c["right"], "auto");
        assert_eq!(c["manual"]["titles"], json!(["A", "", "", ""]));
    }
}
