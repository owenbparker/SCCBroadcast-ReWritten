//! Port of apps/hudbuilder/hudbuilder/gamedata.py: each game's data (what the
//! SCC game HUDs send to the GFX Engine, and the engine's Global: the teams),
//! so a layer shows {{League HUD!KILLS LEFT}} or {{Global!Left name}}.
//!
//! `catalog(game)` -> [{"group", "table", "fields": [{"field", "label",
//! "kind", "sample", "guide", "token"}]}].

use serde_json::{json, Map, Value};

/// `SOURCES`: game -> the table its HUD sends.
pub const SOURCES: [(&str, &str); 7] = [
    ("lol", "League HUD"),
    ("valorant", "VALORANT HUD"),
    ("cod", "CoD HUD"),
    ("rl", "Rocket League HUD"),
    ("smash", "Smash HUD"),
    ("overwatch", "Overwatch HUD"),
    ("r6", "R6 HUD"),
];
const SIDES: [(&str, &str, &str); 2] = [("left", "Left", "left team's"), ("right", "Right", "right team's")];

pub fn source(game: &str) -> Option<&'static str> {
    SOURCES.iter().find(|(g, _)| *g == game).map(|(_, s)| *s)
}

struct F {
    field: String,
    label: String,
    kind: &'static str,
    sample: String,
    guide: bool,
}

/// `_f(field, label, kind, sample, guide)`.
fn f(field: impl Into<String>, label: impl Into<String>, kind: &'static str, sample: impl ToString, guide: bool) -> F {
    F { field: field.into(), label: label.into(), kind, sample: sample.to_string(), guide }
}

fn t(field: impl Into<String>, label: impl Into<String>) -> F {
    f(field, label, "text", "", false)
}

type Groups = Vec<(String, Vec<F>)>;

fn global() -> Groups {
    let mut teams = vec![];
    for (_, s, who) in SIDES {
        let l = s == "Left";
        teams.push(f(format!("{s} name"), format!("{who} name"), "text", if l { "Blue Team" } else { "Red Team" }, true));
        teams.push(f(format!("{s} short"), format!("{who} short name"), "text", if l { "BLU" } else { "RED" }, true));
        teams.push(f(format!("{s} logo"), format!("{who} logo"), "image", "", true));
        teams.push(f(format!("{s} color"), format!("{who} colour (a shape filled with it)"), "color", if l { "#2f6bff" } else { "#ff3b3b" }, true));
        teams.push(f(format!("{s} score"), format!("{who} series score (maps / games won)"), "number", if l { 1 } else { 0 }, true));
    }
    let mut pips = vec![];
    for (_, s, who) in SIDES {
        for n in 1..4 {
            pips.push(f(format!("{s} won {n}"), format!("{who} series box {n} (lit once they've won {n})"), "toggle",
                        if s == "Left" && n == 1 { "1" } else { "" }, true));
        }
    }
    for n in 1..4 {
        pips.push(f(format!("Game box {n}"), format!("series box {n} (shown when the series is long enough)"), "toggle", if n <= 2 { "1" } else { "" }, false));
    }
    let event = vec![
        f("Event", "event name", "text", "SCC Championship", true),
        f("Stage", "stage", "text", "Grand Final", true),
        f("Best of", "best of (3, 5...)", "number", 3, false),
        f("Game", "game number", "number", 1, false),
        f("Tournament logo", "tournament logo (1:1)", "image", "", true),
        f("Tournament logo wide", "tournament logo (wide)", "image", "", false),
        f("Sponsor logo", "sponsor logo", "image", "", false),
    ];
    vec![("Teams".into(), teams), ("Series boxes".into(), pips), ("Event".into(), event)]
}

fn lol() -> Groups {
    let mut m = vec![f("TIMER", "game clock", "text", "18:42", true)];
    for (side, _s, who) in SIDES {
        let u = side.to_uppercase();
        m.push(f(format!("KILLS {u}"), format!("{who} kills"), "number", 12, true));
        m.push(f(format!("GOLD {u}"), format!("{who} gold"), "text", "38.4k", true));
        m.push(f(format!("TURRETS {u}"), format!("{who} turrets"), "number", 4, true));
        m.push(f(format!("DRAGONS {u}"), format!("{who} dragons"), "number", 2, true));
        m.push(f(format!("VOID GRUB {u}"), format!("{who} void grubs"), "number", 3, true));
        m.push(f(format!("HERALDS {u}"), format!("{who} heralds"), "number", 1, true));
        m.push(f(format!("BARONS {u}"), format!("{who} barons"), "number", 0, true));
        m.push(f(format!("INHIBS {u}"), format!("{who} inhibitors"), "number", 0, false));
        m.push(f(format!("ELDERS {u}"), format!("{who} elder dragons"), "number", 0, false));
        m.push(f(format!("ATAKHANS {u}"), format!("{who} Atakhans"), "number", 0, false));
        m.push(f(format!("DRAGON TYPES {u}"), format!("{who} dragon types"), "text", "infernal, ocean", false));
        m.push(f(format!("GOLD DIFF {u}"), format!("{who} gold lead (only while ahead)"), "text", "+2.1k", true));
    }
    let timers = vec![
        f("NEXT DRAGON", "next dragon timer", "text", "1:12", true),
        f("NEXT BARON", "next Baron timer", "text", "3:30", true),
        t("NEXT HERALD", "next Herald timer"),
        t("NEXT GRUBS", "next grubs timer"),
        t("NEXT ELDER", "next elder timer"),
        t("BARON BUFF TIME", "Baron buff time left"),
        t("BARON BUFF SIDE", "Baron buff side (left / right)"),
        t("ELDER BUFF TIME", "elder buff time left"),
        t("ELDER BUFF SIDE", "elder buff side (left / right)"),
    ];
    let mut groups: Groups = vec![("Match".into(), m), ("Objective timers".into(), timers)];
    for n in 1..11 {
        let side = if n <= 5 { "left" } else { "right" };
        let who = format!("{side} player {}'s", if n <= 5 { n } else { n - 5 });
        groups.push((format!("Player {n} ({side})"), vec![
            f(format!("P{n} NAME"), format!("{who} name"), "text", format!("Player{n}"), true),
            f(format!("P{n} CHAMPION ICON"), format!("{who} champion picture"), "image", "", true),
            f(format!("P{n} CHAMPION"), format!("{who} champion name"), "text", "Ahri", false),
            f(format!("P{n} LEVEL"), format!("{who} level"), "number", 11, true),
            f(format!("P{n} KDA"), format!("{who} K/D/A"), "text", "3/1/4", true),
            f(format!("P{n} CS"), format!("{who} CS"), "number", 182, true),
            f(format!("P{n} GOLD"), format!("{who} gold"), "text", "7.2k", false),
            f(format!("P{n} VISION"), format!("{who} vision score"), "number", 21, false),
            f(format!("P{n} DEAD"), format!("{who} dead (1 while dead)"), "toggle", "", true),
            t(format!("P{n} RESPAWN"), format!("{who} respawn timer")),
        ]));
    }
    groups
}

fn valorant() -> Groups {
    let mut m = vec![
        f("MAP", "map name", "text", "Ascent", true),
        f("ROUND", "round number", "number", 14, true),
        f("TIMER", "round timer", "text", "1:23", true),
        f("PHASE", "phase (buy, combat, end)", "text", "COMBAT", false),
        t("SPIKE", "spike state (PLANTED, DEFUSED...)"),
        t("ROUND WINNER", "round winner (LEFT / RIGHT)"),
    ];
    for (side, _s, who) in SIDES {
        let u = side.to_uppercase();
        let l = u == "LEFT";
        m.push(f(format!("SCORE {u}"), format!("{who} round score"), "number", if l { 7 } else { 6 }, true));
        m.push(f(format!("SIDE {u}"), format!("{who} side (ATTACK / DEFENSE)"), "text", if l { "ATTACK" } else { "DEFENSE" }, true));
        m.push(f(format!("ALIVE {u}"), format!("{who} players alive"), "number", 5, true));
        m.push(f(format!("CREDITS {u}"), format!("{who} team credits"), "number", 12400, false));
    }
    let mut groups: Groups = vec![("Match".into(), m)];
    for (side, s, _who) in SIDES {
        let u = side.to_uppercase();
        for n in 1..6 {
            let (k, w) = (format!("{u} P{n}"), format!("{side} player {n}'s"));
            groups.push((format!("{s} player {n}"), vec![
                f(format!("{k} NAME"), format!("{w} name"), "text", format!("Player{n}"), true),
                f(format!("{k} AGENT IMAGE"), format!("{w} agent picture"), "image", "", true),
                f(format!("{k} AGENT"), format!("{w} agent name"), "text", "Jett", false),
                f(format!("{k} HP"), format!("{w} health"), "number", 100, true),
                f(format!("{k} SHIELD"), format!("{w} shield"), "number", 50, true),
                f(format!("{k} SHIELD TYPE"), format!("{w} shield type (LIGHT / HEAVY / REGEN)"), "text", "REGEN", false),
                f(format!("{k} CREDITS"), format!("{w} credits"), "number", 3900, true),
                f(format!("{k} WEAPON"), format!("{w} weapon"), "text", "Vandal", true),
                f(format!("{k} K"), format!("{w} kills"), "number", 12, true),
                f(format!("{k} D"), format!("{w} deaths"), "number", 9, true),
                f(format!("{k} A"), format!("{w} assists"), "number", 4, true),
                f(format!("{k} FK"), format!("{w} first kills"), "number", 2, false),
                f(format!("{k} ULT"), format!("{w} ult points (5/7)"), "text", "5/7", true),
                f(format!("{k} ALIVE"), format!("{w} alive (1 while alive)"), "toggle", 1, true),
            ]));
        }
    }
    groups
}

fn cod() -> Groups {
    let m = vec![
        f("spectated_name", "spectated player's name", "text", "Player1", true),
        f("spectated_side", "spectated player's side (left / right)", "text", "left", false),
        f("hud", "caster HUD state", "text", "on", false),
    ];
    let mut groups: Groups = vec![("Match".into(), m)];
    for (side, s, _who) in SIDES {
        for n in 1..5 {
            let (k, w) = (format!("{side}_p{n}"), format!("{side} player {n}'s"));
            groups.push((format!("{s} player {n}"), vec![
                f(format!("{k}_name"), format!("{w} name"), "text", format!("Player{n}"), true),
                f(format!("{k}_ign"), format!("{w} in-game name"), "text", format!("Player{n}"), false),
                f(format!("{k}_kills"), format!("{w} kills (after the game)"), "number", 24, false),
                f(format!("{k}_deaths"), format!("{w} deaths (after the game)"), "number", 18, false),
                f(format!("{k}_assists"), format!("{w} assists (after the game)"), "number", 6, false),
                f(format!("{k}_damage"), format!("{w} damage (after the game)"), "number", 3420, false),
                f(format!("{k}_ntk"), format!("{w} non-traded kills (after the game)"), "number", 9, false),
                f(format!("{k}_streak"), format!("{w} best streak (after the game)"), "number", 5, false),
            ]));
        }
    }
    groups.push(("After the game".into(), vec![f("postgame", "post-game stats are in (1)", "toggle", "", false)]));
    groups
}

fn rl() -> Groups {
    const STATS: [(&str, &str, i64); 7] =
        [("goals", "goals", 1), ("shots", "shots", 3), ("assists", "assists", 0), ("saves", "saves", 2), ("demos", "demos", 0), ("score", "score", 310), ("touches", "touches", 22)];
    let m = vec![
        f("clock", "game clock", "text", "3:12", true),
        f("overtime", "overtime (1 in overtime)", "toggle", "", true),
        f("left_goals", "left team's goals", "number", 2, true),
        f("right_goals", "right team's goals", "number", 1, true),
        f("replay", "goal replay (1 during a replay)", "toggle", "", false),
        f("phase", "phase (countdown, live, goal...)", "text", "live", false),
        f("live", "ball in play (1)", "toggle", 1, false),
        f("team_size", "players a side", "number", 3, false),
        f("arena", "arena", "text", "DFH Stadium", false),
        f("ball_speed", "ball speed (km/h)", "number", 87, false),
    ];
    let sp = "spectated player's";
    let mut target = vec![f("target", format!("{sp} name"), "text", "Player1", true), f("target_boost", format!("{sp} boost (0-100)"), "number", 64, true)];
    for (k, tt, s) in STATS {
        target.push(f(format!("target_{k}"), format!("{sp} {tt}"), "number", s, ["goals", "shots", "assists", "saves"].contains(&k)));
    }
    target.push(f("target_speed", format!("{sp} speed (km/h)"), "number", 92, false));
    target.push(f("target_logo", format!("{sp} team logo"), "image", "", true));
    target.push(f("target_color", format!("{sp} team colour"), "color", "#2f6bff", true));
    target.push(t("target_side", format!("{sp} side (left / right)")));
    let mut groups: Groups = vec![("Match".into(), m), ("Spectated player".into(), target)];
    for (side, s, _who) in SIDES {
        for n in 1..4 {
            let (k, w) = (format!("{side}_p{n}"), format!("{side} player {n}'s"));
            let mut fs = vec![f(format!("{k}_name"), format!("{w} name"), "text", format!("Player{n}"), true),
                              f(format!("{k}_boost"), format!("{w} boost (0-100)"), "number", 48, true)];
            for (st, tt, v) in STATS {
                fs.push(f(format!("{k}_{st}"), format!("{w} {tt}"), "number", v, false));
            }
            fs.push(f(format!("{k}_spectated"), format!("{w} highlight while spectated (1)"), "toggle", "", true));
            fs.push(f(format!("{k}_demolished"), format!("{w} demolished (1)"), "toggle", "", false));
            groups.push((format!("{s} player {n}"), fs));
        }
    }
    groups.push(("Goal (for 8 seconds after one)".into(), vec![
        f("goal_scorer", "goal scorer", "text", "Player1", false),
        t("goal_assister", "goal assist by"),
        f("goal_speed", "goal speed (km/h)", "number", 104, false),
        t("goal_side", "goal team side (left / right)"),
    ]));
    groups
}

fn smash() -> Groups {
    let mut m = vec![
        f("match", "match label", "text", "Crew Battle", true),
        f("stocks_per_crew", "stocks per crew", "number", 12, false),
        f("stocks_per_game", "stocks per game", "number", 3, false),
    ];
    for (side, _s, who) in SIDES {
        m.push(f(format!("{side}_player"), format!("{who} player on stage"), "text", format!("Player{}", if side == "left" { 1 } else { 2 }), true));
        m.push(f(format!("{side}_stocks"), format!("{who} crew stocks left"), "number", 9, true));
    }
    let mut groups: Groups = vec![("Match".into(), m)];
    for (side, s, _who) in SIDES {
        groups.push((format!("{s} crew"), (1..9).map(|n| f(format!("{side}_p{n}_name"), format!("{side} crew player {n}'s name"), "text", format!("Player{n}"), n <= 5)).collect()));
    }
    groups
}

fn overwatch() -> Groups {
    let mut m = vec![
        f("map_name", "current map", "text", "King's Row", true),
        f("map_mode", "current mode", "text", "Hybrid", true),
        f("map_number", "map number", "number", 2, true),
        f("first_to", "first to", "number", 3, false),
        t("info", "info line"),
    ];
    for (side, _s, who) in SIDES {
        m.push(f(format!("{side}_record"), format!("{who} record"), "text", "4-1", false));
    }
    let mut maps = vec![];
    for n in 1..8 {
        maps.push(t(format!("map{n}_name"), format!("map {n} name")));
        maps.push(t(format!("map{n}_mode"), format!("map {n} mode")));
        maps.push(t(format!("map{n}_winner"), format!("map {n} winner")));
    }
    let mut groups: Groups = vec![("Match".into(), m), ("Maps".into(), maps)];
    for (side, s, _who) in SIDES {
        for n in 1..6 {
            let (k, w) = (format!("{side}_p{n}"), format!("{side} player {n}'s"));
            groups.push((format!("{s} player {n}"), vec![
                f(format!("{k}_name"), format!("{w} name"), "text", format!("Player{n}"), true),
                f(format!("{k}_hero_icon"), format!("{w} hero picture"), "image", "", true),
                f(format!("{k}_hero"), format!("{w} hero"), "text", "Tracer", false),
                f(format!("{k}_kills"), format!("{w} eliminations"), "number", 14, false),
                f(format!("{k}_assists"), format!("{w} assists"), "number", 6, false),
                f(format!("{k}_deaths"), format!("{w} deaths"), "number", 5, false),
                f(format!("{k}_damage"), format!("{w} damage"), "number", 8200, false),
                f(format!("{k}_healing"), format!("{w} healing"), "number", 0, false),
            ]));
        }
    }
    groups
}

fn r6() -> Groups {
    let m = vec![
        f("left_rounds", "left team's rounds won (this map)", "number", 4, true),
        f("right_rounds", "right team's rounds won (this map)", "number", 3, true),
        f("round", "round number", "number", 8, true),
        f("timer", "round timer (when it's read)", "text", "1:19", false),
        f("left_side", "left team's side (attack / defence)", "text", "attack", true),
        f("right_side", "right team's side (attack / defence)", "text", "defence", true),
        f("overtime", "overtime (1 in overtime)", "toggle", "", false),
        f("map", "map being played", "text", "Clubhouse", true),
        f("map_number", "map number", "number", 2, false),
        f("spectated_name", "spectated player's name", "text", "Player1", true),
        f("event", "event name", "text", "SCC Major", false),
    ];
    let mut groups: Groups = vec![("Match".into(), m)];
    for (side, s, _who) in SIDES {
        for n in 1..6 {
            let (k, w) = (format!("{side}_p{n}"), format!("{side} player {n}'s"));
            groups.push((format!("{s} player {n}"), vec![
                f(format!("{k}_ign"), format!("{w} name (after the map)"), "text", format!("Player{n}"), true),
                f(format!("{k}_kills"), format!("{w} kills"), "number", 9, false),
                f(format!("{k}_deaths"), format!("{w} deaths"), "number", 6, false),
                f(format!("{k}_kd"), format!("{w} K/D"), "text", "1.50", false),
                f(format!("{k}_entry"), format!("{w} entry (opening kills - deaths)"), "text", "+2", false),
                f(format!("{k}_kost"), format!("{w} KOST"), "text", "73%", false),
                f(format!("{k}_score"), format!("{w} in-game score"), "number", 3120, false),
            ]));
        }
    }
    groups.push(("After the map".into(), vec![f("postgame", "post-game stats are in (1)", "toggle", "", false)]));
    groups
}

/// `GAMES`: the games with data of their own, in order.
pub const GAMES: [&str; 7] = ["lol", "valorant", "cod", "rl", "smash", "overwatch", "r6"];

fn game_groups(game: &str) -> Option<Groups> {
    Some(match game {
        "lol" => lol(),
        "valorant" => valorant(),
        "cod" => cod(),
        "rl" => rl(),
        "smash" => smash(),
        "overwatch" => overwatch(),
        "r6" => r6(),
        _ => return None,
    })
}

/// `token(table, field)`.
pub fn token(table: &str, field: &str) -> String {
    format!("{{{{{}!{}}}}}", table, field)
}

fn group_json(name: &str, table: &str, fields: Vec<F>) -> Value {
    let fields: Vec<Value> = fields
        .into_iter()
        .map(|x| {
            let tok = token(table, &x.field);
            json!({"field": x.field, "label": x.label, "kind": x.kind, "sample": x.sample, "guide": x.guide, "token": tok})
        })
        .collect();
    json!({"group": name, "table": table, "fields": fields})
}

/// `catalog(game)`: the teams (Global), then the game's own.
pub fn catalog(game: &str) -> Vec<Value> {
    let mut out: Vec<Value> = global().into_iter().map(|(n, fs)| group_json(&n, "Global", fs)).collect();
    if let (Some(groups), Some(src)) = (game_groups(game), source(game)) {
        out.extend(groups.into_iter().map(|(n, fs)| group_json(&n, src, fs)));
    }
    out
}

/// `samples(game)`: {table: rows} of example values.
pub fn samples(game: &str) -> Value {
    let mut out: Map<String, Value> = Map::new();
    for g in catalog(game) {
        let table = g["table"].as_str().unwrap_or("").to_string();
        let rows = out.entry(table).or_insert_with(|| json!([["Field", "Value"]]));
        let rows = rows.as_array_mut().unwrap();
        for f in g["fields"].as_array().unwrap() {
            rows.push(json!([f["field"], f["sample"]]));
        }
    }
    Value::Object(out)
}
