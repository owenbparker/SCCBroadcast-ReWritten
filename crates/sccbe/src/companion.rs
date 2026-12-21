//! Port of sccbe/companion.py: Bitfocus Companion for the whole of SCC
//! Broadcast Engine.
//!
//! One address for everything this PC runs: the GFX Engine (its own
//! Companion API, or the Control PC's on a HUD PC), the run of show, each
//! game HUD that's switched on, Multistream, and the parts themselves.
//!
//! ```text
//! GET  /api/companion   everything Companion shows (Companion polls this)
//! POST /api/companion   {"do": "engine", ...}         the GFX Engine's own actions
//!                       {"do": "control", "id": "val.tech_pause", "mode": "toggle" | "on" | "off"}
//!                       {"do": "control", "id": "ros.next"}   (a command: no mode)
//!                       {"do": "value", "id": "lol.bg_speed", "how": "set" | "adjust", "value": 0.1}
//!                       {"do": "ros_go", "index": 3}
//! ```

use crate::app::Shell;
use crate::log::log;
use crate::parts::{self, Part};
use crate::ros::timeline;
use parking_lot::Mutex;
use scc_core::pyjson::{self, truthy};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock, Weak};

/// `_get(d, "a.b.0.c", default)`.
pub fn get_path<'a>(d: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = d;
    for k in path.split('.') {
        cur = match cur {
            Value::Object(o) => o.get(k)?,
            Value::Array(a) if !k.is_empty() && k.chars().all(|c| c.is_ascii_digit()) => a.get(k.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

fn gp(d: &Value, path: &str) -> Value {
    get_path(d, path).cloned().unwrap_or(Value::Null)
}

fn gb(d: &Value, path: &str) -> bool {
    get_path(d, path).map(truthy).unwrap_or(false)
}

fn gi(d: &Value, path: &str) -> i64 {
    // int(_get(...) or 0)
    match get_path(d, path) {
        Some(v) if truthy(v) => v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).unwrap_or(0),
        _ => 0,
    }
}

/// `_mmss(secs)`.
pub fn mmss(secs: f64) -> String {
    let s = py_round(secs);
    let sign = if s < 0 { "-" } else { "" };
    let s = s.abs();
    if s >= 3600 {
        format!("{}{}:{:02}:{:02}", sign, s / 3600, s % 3600 / 60, s % 60)
    } else {
        format!("{}{}:{:02}", sign, s / 60, s % 60)
    }
}

/// Python's round() (half to even).
fn py_round(x: f64) -> i64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 {
        let t = x.trunc();
        return if (t as i64) % 2 == 0 { t as i64 } else { r as i64 };
    }
    r as i64
}

type Read = Box<dyn Fn(&Value) -> bool + Send + Sync>;
type Do = Box<dyn Fn(bool, &Value) -> Vec<(String, Value)> + Send + Sync>;

/// One button's worth: an on/off setting ("toggle") or a "command".
pub struct Ctl {
    pub id: String,
    pub label: String,
    pub kind: &'static str,
    pub read: Option<Read>,
    pub act: Do,
    /// The button's text, with {variable} for this HUD's own (below); "" to use the label.
    pub text: String,
}

impl Ctl {
    fn text(mut self, t: &str) -> Ctl {
        self.text = t.into();
        self
    }
    /// A command that's lit while something is so.
    fn lit(mut self, read: impl Fn(&Value) -> bool + Send + Sync + 'static) -> Ctl {
        self.read = Some(Box::new(read));
        self
    }
}

fn ctl(id: &str, label: &str, read: impl Fn(&Value) -> bool + Send + Sync + 'static, act: impl Fn(bool, &Value) -> Vec<(String, Value)> + Send + Sync + 'static) -> Ctl {
    Ctl { id: id.into(), label: label.into(), kind: "toggle", read: Some(Box::new(read)), act: Box::new(act), text: String::new() }
}

fn command(id: &str, label: &str, path: &str, body: Value) -> Ctl {
    let path = path.to_string();
    Ctl { id: id.into(), label: label.into(), kind: "command", read: None, act: Box::new(move |_, _| vec![(path.clone(), body.clone())]), text: String::new() }
}

/// A toggle that is a config setting, sent as a nested /api/config change.
fn cfg(id: &str, label: &str, path: &str) -> Ctl {
    let p = path.to_string();
    let p2 = path.to_string();
    ctl(id, label, move |st| gb(st, &format!("config.{}", p)), move |want, _| {
        let mut body = json!(want);
        for k in p2.split('.').rev() {
            body = json!({ k: body });
        }
        vec![("/api/config".into(), body)]
    })
}

fn post1(path: &str, body: Value) -> Vec<(String, Value)> {
    vec![(path.to_string(), body)]
}

fn hud_window() -> Ctl {
    ctl(
        "hud_on_game",
        "HUD on game (the HUD window over the game)",
        |st| get_path(st, "app.overlay_window.open").map(truthy).unwrap_or_else(|| gb(st, "overlay_window.open")),
        |want, _| post1("/api/overlay-window", json!({"open": want})),
    )
}

fn val_timeout(side: &'static str) -> Ctl {
    ctl(
        &format!("timeout_{}", side),
        &format!("Timeout: {} team calls one (uses one up)", side),
        move |st| gp(st, "config.timeout_call") == json!(side),
        move |want, st| {
            let cfg = st.get("config").cloned().unwrap_or(json!({}));
            let mut change = json!({"timeout_call": if want { side } else { "" }, "tech_pause": false});
            let left = gi(&cfg, &format!("timeouts.{}", side));
            if want && cfg.get("timeout_call") != Some(&json!(side)) && left > 0 {
                change["timeouts"] = json!({ side: left - 1 });
            }
            vec![("/api/config".into(), change)]
        },
    )
}

fn path_toggle(id: &str, label: &str, read_path: &str, cfg_path: &str) -> Ctl {
    let r = read_path.to_string();
    let c = cfg_path.to_string();
    ctl(id, label, move |st| gb(st, &r), move |want, _| post1("/api/config", json!({"path": c, "value": want})))
}

fn demo(read: &'static str, mode: bool) -> Ctl {
    if mode {
        return ctl("demo", "Demo match", |st| gp(st, "app.mode") == json!("demo"), |want, _| {
            post1("/api/mode", json!({"mode": if want { "demo" } else { "live" }}))
        });
    }
    ctl("demo", "Demo match", move |st| gb(st, read), |want, _| post1("/api/demo", json!({"on": want})))
}

/// Basketball: a whole game from the buttons.
fn basketball() -> Vec<Ctl> {
    let act = |id: &str, label: &str, text: &str, body: Value| command(id, label, "/api/action", body).text(text);
    let mut out = vec![ctl(
        "clock",
        "Clock: start / stop",
        |st| gb(st, "game.running"),
        |want, _| post1("/api/action", json!({"do": "clock", "mode": if want { "start" } else { "stop" }})),
    )
    .text("{period}\n{clock}")];
    for (id, label, text, ms) in [
        ("clock_up_1", "Clock: 1 second more", "CLOCK\n+1 s", 1000),
        ("clock_down_1", "Clock: 1 second less", "CLOCK\n-1 s", -1000),
        ("clock_up_10", "Clock: 10 seconds more", "CLOCK\n+10 s", 10_000),
        ("clock_down_10", "Clock: 10 seconds less", "CLOCK\n-10 s", -10_000),
        ("clock_up_60", "Clock: 1 minute more", "CLOCK\n+1 min", 60_000),
        ("clock_down_60", "Clock: 1 minute less", "CLOCK\n-1 min", -60_000),
    ] {
        out.push(act(id, label, text, json!({"do": "clock", "adjust": ms})));
    }
    for side in ["left", "right"] {
        for n in [1, 2, 3, -1] {
            let (id, how) = if n > 0 { (format!("score_{}_{}", side, n), format!("+{}", n)) } else { (format!("score_{}_down", side), "-1".into()) };
            out.push(act(&id, &format!("Score: {} team {}", side, how), &format!("{{short_{0}}} {1}\n{{score_{0}}}", side, how),
                json!({"do": "score", "side": side, "delta": n})));
        }
        out.push(act(&format!("foul_{}", side), &format!("Team fouls: {} team +1", side), &format!("{{short_{0}}} FOUL\n{{fouls_{0}}}", side),
            json!({"do": "foul", "side": side, "delta": 1})));
        out.push(act(&format!("foul_{}_down", side), &format!("Team fouls: {} team -1", side), &format!("{{short_{0}}} FOUL -\n{{fouls_{0}}}", side),
            json!({"do": "foul", "side": side, "delta": -1})));
        out.push(
            act(&format!("timeout_{}", side), &format!("Timeout: {} team calls one (uses one up)", side), &format!("{{short_{0}}} T.O.\n{{timeouts_{0}}} left", side),
                json!({"do": "timeout", "side": side, "delta": -1}))
            .lit(move |st| gp(st, "game.timeout") == json!(side)),
        );
        out.push(act(&format!("timeout_{}_back", side), &format!("Timeout: give the {} team one back", side), &format!("{{short_{0}}} T.O. +\n{{timeouts_{0}}} left", side),
            json!({"do": "timeout", "side": side, "delta": 1})));
        out.push(
            act(&format!("arrow_{}", side), &format!("Possession arrow: {} team", side), &format!("ARROW\n{{short_{0}}}", side), json!({"do": "arrow", "side": side}))
                .lit(move |st| gp(st, "game.arrow") == json!(side)),
        );
    }
    out.push(act("timeout_end", "Timeout: over (its line off the scorebug)", "TIMEOUT\nover", json!({"do": "timeout_end"})));
    out.push(act("arrow", "Possession arrow: the other way", "ARROW\n⇄", json!({"do": "arrow"})));
    out.push(act("shot_full", "Shot clock: full", "SHOT {shot}\nfull", json!({"do": "shot", "mode": "full"})));
    out.push(act("shot_short", "Shot clock: short (offensive rebound)", "SHOT {shot}\nshort", json!({"do": "shot", "mode": "short"})));
    out.push(act("shot_off", "Shot clock: off", "SHOT\noff", json!({"do": "shot", "mode": "off"})));
    out.push(cfg("show_bug", "Scorebug: on air", "show.bug").text("SCOREBUG"));
    out.push(cfg("show_shot", "Scorebug: shot clock", "show.shot").text("SHOT CLK\non air"));
    out.push(act("period_next", "Period: next (its clock set and stopped)", "NEXT\nPERIOD ▶", json!({"do": "period", "delta": 1})));
    out.push(act("period_back", "Period: back one", "◀ BACK\nPERIOD", json!({"do": "period", "delta": -1})));
    out.push(act("undo", "Undo the last score, foul, timeout or period", "UNDO", json!({"do": "undo"})));
    out.push(act("new_game", "New game (0-0; Undo brings the old one back)", "NEW\nGAME", json!({"do": "new_game"})));
    out
}

/// Each game HUD's controls (League has its own Companion API).
pub fn games() -> &'static Vec<(&'static str, Vec<Ctl>)> {
    static G: OnceLock<Vec<(&'static str, Vec<Ctl>)>> = OnceLock::new();
    G.get_or_init(|| {
        let mut val = vec![
            hud_window(),
            demo("", true),
            ctl("reader", "Read the game on this PC (screen reader)", |st| gb(st, "app.reader.enabled"), |want, _| {
                post1("/api/reader", json!({"enabled": want}))
            }),
            cfg("auto_sides", "Auto sides (teams swap by themselves)", "auto_sides"),
            ctl("tech_pause", "Technical pause", |st| gb(st, "config.tech_pause"), |want, _| {
                post1("/api/config", json!({"tech_pause": want, "timeout_call": ""}))
            }),
            val_timeout("left"),
            val_timeout("right"),
            cfg("show_timeouts", "Timeout diamonds under the score", "show.timeouts"),
            ctl("agent_select_demo", "Agent select: demo", |st| gb(st, "agent_select.demo"), |want, _| {
                post1("/api/agent-select/demo", json!({"on": want}))
            }),
        ];
        let _ = &mut val;
        let mut cod = vec![hud_window(), demo("scanner.demo", false)];
        for (k, label) in [("plates", "player name plates"), ("logos", "logos"), ("pips", "series pips"), ("cam", "player cam"), ("sponsor", "sponsor")] {
            cod.push(path_toggle(&format!("overlay_{}", k), &format!("HUD: {}", label), &format!("config.overlay.{}", k), &format!("overlay.{}", k)));
        }
        cod.push(path_toggle("cams", "Webcams on the HUD", "config.cams.enabled", "cams.enabled"));
        cod.push(command("postgame_read", "Post-game: read the scoreboard on screen now", "/api/postgame/read", json!({})));
        cod.push(command("postgame_swap", "Post-game: swap the teams' stats", "/api/postgame/swap", json!({})));
        cod.push(command("postgame_clear", "Post-game: clear the stats", "/api/postgame/clear", json!({})));
        cod.push(command("names_clear", "Player names: read them again", "/api/names/clear", json!({})));

        let mut rl = vec![
            hud_window(),
            demo("app.demo", false),
            ctl("reader", "Read the game (Stats API)", |st| gb(st, "config.stats_api.read"), |want, _| {
                post1("/api/reader", json!({"enabled": want}))
            }),
        ];
        for (k, label) in [("players", "player boxes"), ("sponsors", "sponsors"), ("target", "spectated player"), ("boost", "boost meter"),
                           ("events", "events feed"), ("replay_cams", "cams in replays")] {
            rl.push(cfg(&format!("show_{}", k), &format!("Show: {}", label), &format!("show.{}", k)));
        }
        rl.push(cfg("cams", "Webcams on the HUD", "cams.on"));
        rl.push(command("stinger_left", "Replay stinger: play it (left team)", "/api/stinger/preview", json!({"team": 0})));
        rl.push(command("stinger_right", "Replay stinger: play it (right team)", "/api/stinger/preview", json!({"team": 1})));

        let mut smash = vec![
            demo("app.demo", false),
            ctl("reader", "Read the stocks off the screen", |st| gb(st, "config.reader.on"), |want, _| post1("/api/reader", json!({"on": want}))),
            cfg("show_sponsors", "Show sponsors", "show.sponsors"),
        ];
        for side in ["left", "right"] {
            for way in ["down", "up"] {
                smash.push(command(
                    &format!("stock_{}_{}", side, way),
                    &format!("Stocks: {} crew {}", side, if way == "down" { "loses one" } else { "gets one back" }),
                    "/api/stocks",
                    json!({"side": side, "delta": if way == "down" { -1 } else { 1 }}),
                ));
            }
        }
        smash.push(command("stocks_reset", "Stocks: reset (new game)", "/api/stocks", json!({"reset": true})));
        for side in ["left", "right"] {
            for way in ["up", "down"] {
                smash.push(command(
                    &format!("wins_{}_{}", side, way),
                    &format!("Wins: {} crew {}", side, if way == "up" { "+1" } else { "-1" }),
                    "/api/wins",
                    json!({"side": side, "delta": if way == "up" { 1 } else { -1 }}),
                ));
            }
        }

        let mut ow = vec![];
        for side in ["left", "right", "draw"] {
            ow.push(command(
                &format!("map_{}", side),
                &format!("Map result: {}", if side == "draw" { "draw".to_string() } else { format!("{} team won", side) }),
                "/api/result",
                json!({"side": side, "delta": 1}),
            ));
        }
        for side in ["left", "right", "draw"] {
            ow.push(command(
                &format!("undo_{}", side),
                &format!("Map result: undo {}", if side == "draw" { "a draw".to_string() } else { format!("a {} team win", side) }),
                "/api/result",
                json!({"side": side, "delta": -1}),
            ));
        }
        ow.push(command("series_reset", "New series (clear map bans and scores)", "/api/series/reset", json!({})));
        for n in [1i64, 2, 3] {
            ow.push(Ctl {
                id: format!("style_{}", n),
                label: format!("Overlay style: SCC {}", n),
                kind: "command",
                read: Some(Box::new(move |st| gi(st, "config.overlay.style") == n)),
                act: Box::new(move |_, _| post1("/api/config", json!({"overlay": {"style": n}}))),
                text: String::new(),
            });
        }
        ow.push(cfg("logos", "Overlay: logos", "overlay.logos"));
        ow.push(cfg("records", "Overlay: records", "overlay.records"));

        let mut r6 = vec![hud_window(), demo("scanner.demo", false)];
        for (k, label) in [("topbar", "top bar"), ("scorebar", "score bar"), ("maps", "maps in the top bar"), ("cam", "webcam"), ("sponsor", "sponsors")] {
            r6.push(path_toggle(&format!("overlay_{}", k), &format!("HUD: {}", label), &format!("config.overlay.{}", k), &format!("overlay.{}", k)));
        }
        r6.push(path_toggle("cams", "Webcams on the HUD", "config.cams.enabled", "cams.enabled"));
        r6.push(path_toggle("read_scores", "Read the round score off the game", "config.reader.scores", "reader.scores"));
        for side in ["left", "right"] {
            for way in ["up", "down"] {
                r6.push(Ctl {
                    id: format!("round_{}_{}", side, way),
                    label: format!("Rounds: {} team {}", side, if way == "up" { "+1" } else { "-1" }),
                    kind: "command",
                    read: None,
                    act: Box::new(move |_, st| {
                        let mut body = json!({"left": gi(st, "game.left"), "right": gi(st, "game.right")});
                        body[side] = json!((gi(st, &format!("game.{}", side)) + if way == "up" { 1 } else { -1 }).max(0));
                        vec![("/api/rounds".into(), body)]
                    }),
                    text: String::new(),
                });
            }
        }
        r6.push(command("new_map", "Rounds: new map (0-0)", "/api/rounds", json!({"left": 0, "right": 0})));
        r6.push(ctl("planted", "Defuser planted", |st| gb(st, "game.planted"), |want, _| post1("/api/game", json!({"planted": want}))));
        r6.push(command("stats_replays", "Stats: read the newest match replay", "/api/stats/replays", json!({})));

        let mut eafc = vec![
            ctl("half", "HALF TIME (the cams and names change ends; the score bug stays)", |st| gb(st, "config.half"), |want, _| {
                post1("/api/half", json!({"on": want}))
            }),
            ctl("cams", "Player cams on the overlay", |st| gp(st, "config.cams.on") != json!(false), |want, _| post1("/api/cams", json!({"on": want}))),
        ];
        for side in ["left", "right"] {
            let title = format!("{}{}", side[..1].to_uppercase(), &side[1..]);
            eafc.push(ctl(
                &format!("cam_{}", side),
                &format!("{} team's cam on air (top of the bug = left)", title),
                move |st| !gb(st, &format!("match.{}.hidden", side)),
                move |want, _| post1("/api/cam/hide", json!({"side": side, "hidden": !want})),
            ));
        }
        vec![("val", val), ("cod", cod), ("rl", rl), ("smash", smash), ("ow", ow), ("r6", r6), ("eafc", eafc), ("bball", basketball())]
    })
}

fn game_ctls(key: &str) -> &'static [Ctl] {
    games().iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_slice()).unwrap_or(&[])
}

/// Each game's variables: name -> (label, path in its /api/state, how to show it).
/// (name, label, path, shown as m:ss)
pub type GameVar = (&'static str, &'static str, &'static str, bool);

pub const GAME_VARS: [(&str, &[GameVar]); 8] = [
    ("val", &[("map", "Map", "fields.MAP", false), ("round", "Round", "fields.ROUND", false), ("phase", "Phase", "fields.PHASE", false),
              ("timer", "Round timer", "fields.TIMER", false), ("score_left", "Left team's rounds", "fields.SCORE LEFT", false),
              ("score_right", "Right team's rounds", "fields.SCORE RIGHT", false), ("side_left", "Left team's side (ATK/DEF)", "fields.SIDE LEFT", false),
              ("timeouts_left", "Left team's timeouts left", "config.timeouts.left", false),
              ("timeouts_right", "Right team's timeouts left", "config.timeouts.right", false), ("status", "Game connected", "fields.CONNECTED", false)]),
    ("cod", &[("status", "Reader status", "scanner.status", false), ("postgame", "Post-game reader", "scanner.postgame.status", false)]),
    ("rl", &[("clock", "Game clock", "game.clock", true), ("score_left", "Left team's goals", "game.teams.0.score", false),
             ("score_right", "Right team's goals", "game.teams.1.score", false), ("arena", "Arena", "game.arena", false)]),
    ("smash", &[("stocks_left", "Left crew's stocks", "config.crews.left", false), ("stocks_right", "Right crew's stocks", "config.crews.right", false),
                ("wins_left", "Left crew's wins", "config.left.wins", false), ("wins_right", "Right crew's wins", "config.right.wins", false)]),
    ("r6", &[("map", "Map", "game.map", false), ("map_no", "Map number", "game.map_n", false), ("round", "Round", "game.round", false),
             ("score_left", "Left team's rounds", "game.left", false), ("score_right", "Right team's rounds", "game.right", false),
             ("side_left", "Left team's side", "game.left_side", false), ("side_right", "Right team's side", "game.right_side", false),
             ("spectating", "Spectated player", "scanner.reader.spectated", false), ("cam", "Webcam on air", "live_cam", false)]),
    ("eafc", &[("half", "Half (1st / 2nd)", "config.half", false), ("cam_left", "Left team's cam connected", "match.left.cam.label", false),
               ("cam_right", "Right team's cam connected", "match.right.cam.label", false), ("name_left", "Left team's player", "match.left.name", false),
               ("name_right", "Right team's player", "match.right.name", false)]),
    ("ow", &[("map_no", "Map number", "overlay.map_no", false), ("map", "Map", "overlay.map", false),
             ("score_left", "Left team's maps", "overlay.left.score", false), ("score_right", "Right team's maps", "overlay.right.score", false)]),
    ("bball", &[("clock", "Game clock", "game.clock", false), ("period", "Period (Q1, HALF, FINAL...)", "game.period_text", false),
                ("shot", "Shot clock", "game.shot", false),
                ("short_left", "Left team's short name", "names.left", false), ("short_right", "Right team's short name", "names.right", false),
                ("score_left", "Left team's score", "game.left.score", false), ("score_right", "Right team's score", "game.right.score", false),
                ("fouls_left", "Left team's fouls", "game.left.fouls", false), ("fouls_right", "Right team's fouls", "game.right.fouls", false),
                ("timeouts_left", "Left team's timeouts left", "game.left.timeouts", false),
                ("timeouts_right", "Right team's timeouts left", "game.right.timeouts", false),
                ("undo", "What Undo would undo", "game.undo", false)]),
];

pub const ROS_COMMANDS: [(&str, &str); 4] = [
    ("next", "Run of show: next segment"),
    ("prev", "Run of show: back one segment"),
    ("reset", "Run of show: start again (nothing on air)"),
    ("cue", "Run of show: the segment's graphics onto Preview"),
];

fn variables_table() -> Map<String, Value> {
    let mut m = Map::new();
    for (k, v) in [
        ("workspace", "GFX: workspace open"), ("tournament", "GFX: tournament open"),
        ("preview", "GFX: graphics on Preview"), ("program", "GFX: graphics on Program"),
        ("default_transition", "GFX: default transition (Take)"), ("clock", "GFX: clock mode"), ("timer", "GFX: timer (m:ss)"),
        ("best_of", "Series: best of"), ("series", "Series: score (1-0)"), ("game_number", "Series: game number"),
        ("casters", "GFX: caster boxes"), ("event", "Event name"), ("stage", "Stage"),
    ] {
        m.insert(k.into(), json!(v));
    }
    for side in ["left", "right"] {
        let title = format!("{}{}", side[..1].to_uppercase(), &side[1..]);
        for (k, label) in [("name", "name"), ("short", "short name"), ("score", "score"), ("color", "colour")] {
            m.insert(format!("{}_{}", side, k), json!(format!("{} team: {}", title, label)));
        }
    }
    for (k, v) in [
        ("ros_current", "Run of show: segment on now"),
        ("ros_next", "Run of show: next segment"),
        ("ros_block", "Run of show: block on now"),
        ("ros_left", "Run of show: time left in this segment (m:ss, - when over)"),
        ("ros_elapsed", "Run of show: time in this segment"),
        ("ros_next_at", "Run of show: when the next segment starts (HH:MM)"),
        ("ros_position", "Run of show: segment number (3/12)"),
        ("ros_match", "Run of show: the match (team 1 vs team 2)"),
        ("stream_live", "Multistream: platforms live"),
        ("stream_ingest", "Multistream: OBS stream in (live / waiting / error)"),
        ("app_version", "SCC Broadcast Engine version"),
    ] {
        m.insert(k.into(), json!(v));
    }
    m
}

pub const GAME_TTL: f64 = 0.6;
/// (a sport's clock is on its button)
pub const SPORT_TTL: f64 = 0.15;
pub const TTL: f64 = 0.15;

/// A game HUD's last state: (when, its state, why it couldn't be read).
type GameState = (f64, Option<Value>, String);

pub struct Companion {
    shell: Weak<Shell>,
    lock: Mutex<(f64, Option<Value>)>,
    games: Mutex<HashMap<String, GameState>>,
    lol_names: Mutex<Option<Value>>,
}

fn s_of(v: &Value) -> String {
    if v.is_null() {
        String::new()
    } else {
        pyjson::py_str(v)
    }
}

impl Companion {
    pub fn new(shell: Weak<Shell>) -> Companion {
        Companion { shell, lock: Mutex::new((0.0, None)), games: Mutex::new(HashMap::new()), lol_names: Mutex::new(None) }
    }

    fn shell(&self) -> Arc<Shell> {
        self.shell.upgrade().expect("the shell")
    }

    // --- talking to the parts -------------------------------------------------

    fn call(&self, part: &Part, path: &str, body: Option<&Value>, timeout: f64) -> Result<Value, String> {
        let url = format!("http://127.0.0.1:{}{}", part.port(), path);
        let r = match body {
            Some(b) => crate::net::post_json(&url, b, timeout),
            None => crate::net::get_json(&url, timeout),
        };
        r.map_err(|e| match &e {
            crate::net::Error::Http { code, .. } => format!("{}: {}", part.title, e.error_text().unwrap_or_else(|| code.to_string())),
            crate::net::Error::Net(m) => format!("{} isn't answering ({})", part.title, m),
        })
    }

    fn game_state(&self, part: &Part, fresh: bool) -> Option<Value> {
        let now = scc_core::util::monotonic();
        if !fresh {
            if let Some((t, st, _)) = self.games.lock().get(part.key) {
                if now - t < if part.kind == "sport" { SPORT_TTL } else { GAME_TTL } {
                    return st.clone();
                }
            }
        }
        let r = (|| -> Result<Value, String> {
            let mut st = self.call(part, if part.key == "lol" { "/api/companion" } else { "/api/state" }, None, 1.5)?;
            if part.key == "lol" {
                if self.lol_names.lock().is_none() {
                    let n = self.call(part, "/api/companion/describe", None, 1.5)?;
                    *self.lol_names.lock() = Some(n);
                }
                // (demo mode isn't one of League's own Companion controls)
                let full = self.call(part, "/api/state", None, 1.5)?;
                if st.is_object() {
                    st["mode"] = gp(&full, "app.mode");
                }
            }
            Ok(st)
        })();
        let (st, err) = match r {
            Ok(v) => (Some(v), String::new()),
            Err(e) => (None, e),
        };
        self.games.lock().insert(part.key.to_string(), (now, st.clone(), err));
        st
    }

    fn running(&self, key: &str) -> Option<&'static Part> {
        parts::by_key(key).filter(|p| p.status() == "on")
    }

    // --- what Companion sees --------------------------------------------------

    pub fn state(&self) -> Value {
        let mut c = self.lock.lock();
        if let Some(d) = &c.1 {
            if scc_core::util::monotonic() - c.0 < TTL {
                return d.clone();
            }
        }
        let data = self.build();
        *c = (scc_core::util::monotonic(), Some(data.clone()));
        data
    }

    fn forget(&self) {
        *self.lock.lock() = (0.0, None);
    }

    fn build(&self) -> Value {
        let version = crate::version::VERSION;
        let mut controls = Map::new();
        let mut values = Map::new();
        let mut variables = Map::new();
        variables.insert("app_version".into(), json!(version));
        let add = |controls: &mut Map<String, Value>, cid: String, group: &str, label: &str, kind: &str, on: Value| {
            controls.insert(cid, json!({"label": label, "group": group, "kind": kind, "on": on}));
        };
        let shell = self.shell();
        // The GFX Engine (this PC's, or the Control PC's).
        let (engine, engine_error) = match shell.engine_call("/api/companion", None, 2.0) {
            Ok(e) => {
                if let Some(vars) = e.get("variables").and_then(Value::as_object) {
                    for (k, v) in vars {
                        variables.insert(k.clone(), v.clone());
                    }
                }
                (e, String::new())
            }
            Err(e) => (Value::Null, e),
        };
        // The run of show.
        let ros = self.ros(&mut variables);
        for (k, label) in ROS_COMMANDS {
            add(&mut controls, format!("ros.{}", k), "Run of show", label, "command", Value::Null);
        }
        add(&mut controls, "ros.auto".into(), "Run of show", "Run of show: follow the Schedule (auto)", "toggle", json!(truthy(&ros["auto"])));

        // The game HUDs and Multistream.
        for part in parts::shown() {
            if !part.is_hud() && part.key != "stream" {
                continue;
            }
            let status = part.status();
            let st = if status == "on" { self.game_state(part, false) } else { None };
            let group = part.title;
            if part.key == "lol" {
                let names = self.lol_names.lock().clone().unwrap_or(json!({}));
                if let Some(t) = names.get("toggles").and_then(Value::as_object) {
                    for (k, label) in t {
                        let on = st.as_ref().map(|s| json!(gb(s, &format!("toggles.{}", k)))).unwrap_or(Value::Null);
                        add(&mut controls, format!("lol.{}", k), group, &s_of(label), "toggle", on);
                    }
                }
                add(&mut controls, "lol.hud_on_game".into(), group, "HUD on game (the HUD window over the game)", "toggle",
                    st.as_ref().map(|s| json!(gb(s, "toggles.hud_on_game"))).unwrap_or(Value::Null));
                add(&mut controls, "lol.demo".into(), group, "Demo game", "toggle",
                    st.as_ref().map(|s| json!(s.get("mode") == Some(&json!("demo")))).unwrap_or(Value::Null));
                if let Some(c) = names.get("commands").and_then(Value::as_object) {
                    for (k, label) in c {
                        add(&mut controls, format!("lol.{}", k), group, &s_of(label), "command", Value::Null);
                    }
                }
                if let Some(v) = names.get("values").and_then(Value::as_object) {
                    for (k, x) in v {
                        values.insert(format!("lol.{}", k), json!({"label": x.get("name"), "group": group, "min": x.get("min"), "max": x.get("max"),
                            "value": st.as_ref().map(|s| gp(s, &format!("values.{}", k))).unwrap_or(Value::Null)}));
                    }
                }
                if let Some(vars) = st.as_ref().and_then(|s| s.get("variables")).and_then(Value::as_object) {
                    for (k, v) in vars {
                        variables.insert(format!("lol_{}", k), v.clone());
                    }
                }
            } else if part.key == "stream" {
                let dests = st.as_ref().and_then(|s| s.get("destinations")).and_then(Value::as_array).cloned().unwrap_or_default();
                for d in &dests {
                    let id = s_of(&d["id"]);
                    let name = d.get("name").filter(|v| truthy(v)).map(s_of).unwrap_or_else(|| id.clone());
                    add(&mut controls, format!("stream.dest_{}", id), group, &format!("Stream to {}", name), "toggle", json!(gb(d, "enabled")));
                }
                add(&mut controls, "stream.restart".into(), group, "Restart the relay (every platform reconnects)", "command", Value::Null);
                if let Some(st) = &st {
                    let outs = get_path(st, "relay.outputs").and_then(Value::as_array).cloned().unwrap_or_default();
                    let names: HashMap<String, String> = dests
                        .iter()
                        .map(|d| (s_of(&d["id"]), d.get("name").filter(|v| truthy(v)).map(s_of).unwrap_or_else(|| s_of(&d["id"]))))
                        .collect();
                    let nm = |id: &str| names.get(id).cloned().unwrap_or_else(|| id.to_string());
                    let live: Vec<String> = outs.iter().filter(|o| o.get("status") == Some(&json!("live"))).map(|o| nm(&s_of(&o["id"]))).collect();
                    variables.insert("stream_live".into(), json!(if live.is_empty() { "off".to_string() } else { live.join(", ") }));
                    let ingest = get_path(st, "relay.ingest.status").filter(|v| truthy(v)).map(s_of).unwrap_or_default();
                    variables.insert("stream_ingest".into(), json!(ingest));
                    for o in &outs {
                        let id = s_of(&o["id"]);
                        variables.insert(format!("stream_{}", id), json!(o.get("status").filter(|v| truthy(v)).map(s_of).unwrap_or_default()));
                        controls.entry(format!("stream.live_{}", id)).or_insert_with(|| {
                            json!({"label": format!("{} is live", nm(&id)), "group": group, "kind": "state", "on": o.get("status") == Some(&json!("live"))})
                        });
                    }
                    controls.insert("stream.ingest".into(), json!({"label": "OBS is streaming in", "group": group, "kind": "state", "on": ingest == "live"}));
                }
            } else {
                for c in game_ctls(part.key) {
                    let on = match (&st, &c.read) {
                        (Some(s), Some(r)) => match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| r(s))) {
                            Ok(b) => json!(b),
                            Err(_) => Value::Null,
                        },
                        _ => Value::Null,
                    };
                    add(&mut controls, format!("{}.{}", part.key, c.id), group, &c.label, c.kind, on);
                    if !c.text.is_empty() {
                        // ({clock} -> {bball_clock}: the variable's whole name)
                        controls[&format!("{}.{}", part.key, c.id)]["text"] = json!(c.text.replace('{', &format!("{{{}_", part.key)));
                    }
                }
                for (key, table) in GAME_VARS {
                    if key != part.key {
                        continue;
                    }
                    for (name, _, path, mm) in table.iter() {
                        let v = st.as_ref().map(|s| get_path(s, path).cloned().unwrap_or(json!(""))).unwrap_or(json!(""));
                        let shown = if *mm && v.is_number() { mmss(v.as_f64().unwrap_or(0.0)) } else { s_of(&v) };
                        variables.insert(format!("{}_{}", part.key, name), json!(shown));
                    }
                }
            }
            // The part itself: is it running?
            controls.insert(format!("part.{}", part.key), json!({"label": format!("{}: running (switch on / off)", part.title), "group": "Parts",
                "kind": "toggle", "on": status == "on" || status == "starting"}));
            controls.insert(format!("part.{}.restart", part.key), json!({"label": format!("{}: restart", part.title), "group": "Parts",
                "kind": "command", "on": null}));
        }
        let bs = parts::by_key("builder").map(|p| p.status()).unwrap_or("off");
        controls.insert("part.builder".into(), json!({"label": "HUD Builder: running (switch on / off)", "group": "Parts", "kind": "toggle",
            "on": bs == "on" || bs == "starting"}));
        let plist: Vec<Value> = parts::shown().map(|p| json!({"key": p.key, "title": p.title, "status": p.status()})).collect();
        for p in parts::shown() {
            variables.insert(format!("part_{}", p.key), json!(p.status()));
        }
        let names = variable_names(&variables);
        json!({"app": {"name": "SCC Broadcast Engine", "version": version},
               "engine": engine, "engine_error": engine_error,
               "ros": ros, "parts": plist, "controls": controls, "values": values,
               "variables": variables, "variable_names": names})
    }

    fn ros(&self, variables: &mut Map<String, Value>) -> Value {
        let shell = self.shell();
        let s = shell.ros.state(None);
        let show = if s["show"].is_object() { s["show"].clone() } else { json!({}) };
        let segs = show.get("segments").and_then(Value::as_array).cloned().unwrap_or_default();
        let cur = show.get("current").and_then(Value::as_i64).unwrap_or(-1);
        let out = json!({"auto": truthy(&s["auto"]), "current": cur,
            "segments": segs.iter().enumerate().map(|(i, x)| json!({"index": i,
                "title": x.get("title").filter(|v| truthy(v)).map(s_of).unwrap_or_default(),
                "block": x.get("block").filter(|v| truthy(v)).map(s_of).unwrap_or_default()})).collect::<Vec<_>>()});
        let now = scc_core::util::now();
        let n = segs.len() as i64;
        let title = |i: i64| -> String {
            if 0 <= i && i < n {
                segs[i as usize].get("title").filter(|v| truthy(v)).map(s_of).unwrap_or_default()
            } else {
                String::new()
            }
        };
        variables.insert("ros_current".into(), json!(title(cur)));
        variables.insert("ros_next".into(), json!(title(cur + 1)));
        variables.insert("ros_block".into(), json!(if 0 <= cur && cur < n {
            segs[cur as usize].get("block").filter(|v| truthy(v)).map(s_of).unwrap_or_default()
        } else {
            String::new()
        }));
        variables.insert("ros_position".into(), json!(if 0 <= cur && cur < n { format!("{}/{}", cur + 1, n) } else { format!("0/{}", n) }));
        let m = show.get("match").cloned().unwrap_or(json!({}));
        let (t1, t2) = (m.get("team1").filter(|v| truthy(v)).map(s_of).unwrap_or_default(), m.get("team2").filter(|v| truthy(v)).map(s_of).unwrap_or_default());
        variables.insert("ros_match".into(), json!(if !t1.is_empty() || !t2.is_empty() { format!("{} vs {}", t1, t2) } else { String::new() }));
        for k in ["ros_left", "ros_elapsed", "ros_next_at"] {
            variables.insert(k.into(), json!(""));
        }
        if !segs.is_empty() {
            let tl = timeline(&show, Some(now));
            if 0 <= cur && cur < n {
                if let Some(t) = tl.get(cur as usize) {
                    let f = |k: &str| t.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                    let left = if truthy(&segs[cur as usize].get("mins").cloned().unwrap_or(Value::Null)) { mmss(f("end") - now) } else { String::new() };
                    variables.insert("ros_left".into(), json!(left));
                    variables.insert("ros_elapsed".into(), json!(mmss(now - f("start"))));
                }
            }
            if cur + 1 < n {
                if let Some(t) = tl.get((cur + 1).max(0) as usize) {
                    if let Some(start) = t.get("start").and_then(Value::as_f64) {
                        use chrono::TimeZone;
                        if let Some(dt) = chrono::Local.timestamp_opt(start as i64, 0).single() {
                            variables.insert("ros_next_at".into(), json!(dt.format("%H:%M").to_string()));
                        }
                    }
                }
            }
        }
        out
    }

    // --- doing things -----------------------------------------------------------

    pub fn act(&self, body: &Value) -> Result<Value, String> {
        let what = body.get("do").cloned().unwrap_or(Value::Null);
        let r = (|| -> Result<(), String> {
            let shell = self.shell();
            match what.as_str() {
                Some("engine") => {
                    let mut b = body.as_object().cloned().unwrap_or_default();
                    b.remove("do");
                    shell.engine_call("/api/companion", Some(&Value::Object(b)), 8.0)?;
                    shell.forget_engine();
                }
                Some("control") => {
                    let id = body.get("id").filter(|v| truthy(v)).map(s_of).unwrap_or_default();
                    let mode = body.get("mode").filter(|v| truthy(v)).cloned().unwrap_or(json!("toggle"));
                    self.control(&id, &mode)?;
                }
                Some("value") => {
                    let id = body.get("id").filter(|v| truthy(v)).map(s_of).unwrap_or_default();
                    let how = body.get("how").filter(|v| truthy(v)).cloned().unwrap_or(json!("set"));
                    self.value(&id, &how, body.get("value").unwrap_or(&Value::Null))?;
                }
                Some("ros_go") => {
                    let index = crate::app::py_int_arg(body.get("index").unwrap_or(&json!(-1)))?;
                    shell.ros_post("/api/ros/go", &json!({"index": index}))?;
                }
                _ => return Err(format!("Unknown action: {}", if what.is_null() { "None".to_string() } else { s_of(&what) })),
            }
            Ok(())
        })();
        self.forget();
        r?;
        Ok(self.state())
    }

    fn want(mode: &str, now: bool) -> bool {
        if mode == "toggle" {
            !now
        } else {
            mode == "on"
        }
    }

    fn control(&self, cid: &str, mode_v: &Value) -> Result<(), String> {
        let mode = mode_v.as_str().unwrap_or("");
        if !["toggle", "on", "off"].contains(&mode) {
            return Err("mode is toggle, on or off".into());
        }
        let shell = self.shell();
        let (group, key) = cid.split_once('.').unwrap_or((cid, ""));
        if group == "ros" {
            match key {
                "next" => {
                    shell.ros_post("/api/ros/next", &json!({}))?;
                }
                "prev" => {
                    let cur = shell.ros.show().get("current").and_then(Value::as_i64).unwrap_or(-1);
                    shell.ros_post("/api/ros/go", &json!({"index": (cur - 1).max(-1)}))?;
                }
                "reset" => {
                    shell.ros_post("/api/ros/reset", &json!({}))?;
                }
                "cue" => self.ros_cue()?,
                "auto" => {
                    let now = truthy(&shell.ros.state(None)["auto"]);
                    shell.ros_post("/api/ros/auto", &json!({"on": Self::want(mode, now)}))?;
                }
                _ => return Err(format!("Unknown run of show command: {}", key)),
            }
            let label = ROS_COMMANDS.iter().find(|(k, _)| *k == key).map(|(_, l)| l.to_string()).unwrap_or_else(|| format!("run of show {}", key));
            log(format!("Companion: {}", label), "info");
            return Ok(());
        }
        if group == "part" {
            let (name, restart) = key.split_once('.').unwrap_or((key, ""));
            let part = parts::by_key(name).filter(|p| p.key != "engine");
            let Some(part) = part else {
                return Err(format!("Companion can't switch {} on or off", crate::ros::py_repr(&json!(name))));
            };
            if !restart.is_empty() {
                shell.restart_part(part.key)?;
                log(format!("Companion: restarting {}", part.title), "info");
                return Ok(());
            }
            let now = matches!(part.status(), "on" | "starting");
            let want = Self::want(mode, now);
            if want != now {
                shell.set_part(part.key, want)?;
                log(format!("Companion: {} switched {}", part.title, if want { "on" } else { "off" }), "info");
            }
            return Ok(());
        }
        let Some(part) = self.running(group) else {
            let title = parts::by_key(group).map(|p| p.title.to_string()).unwrap_or_else(|| group.to_string());
            return Err(format!("{} isn't running on this PC", title));
        };
        if group == "lol" {
            return self.lol(part, key, mode);
        }
        let st = self.game_state(part, true).unwrap_or(json!({}));
        if group == "stream" {
            if key == "restart" {
                self.call(part, "/api/restart", Some(&json!({})), 1.5)?;
            } else if let Some(id) = key.strip_prefix("dest_") {
                let dest = st.get("destinations").and_then(Value::as_array).and_then(|a| a.iter().find(|d| s_of(&d["id"]) == id)).cloned();
                let Some(dest) = dest else {
                    return Err(format!("No stream destination {}", crate::ros::py_repr(&json!(id))));
                };
                let want = Self::want(mode, gb(&dest, "enabled"));
                self.call(part, "/api/destination", Some(&json!({"id": dest["id"], "enabled": want})), 1.5)?;
            } else {
                return Err(format!("Unknown Multistream control: {}", key));
            }
            self.games.lock().remove(part.key);
            return Ok(());
        }
        let Some(c) = game_ctls(group).iter().find(|c| c.id == key) else {
            return Err(format!("Unknown {} control: {}", part.title, key));
        };
        let want = if c.kind == "command" {
            true
        } else {
            let now = c.read.as_ref().map(|r| r(&st)).unwrap_or(false);
            let want = Self::want(mode, now);
            if want == now {
                return Ok(());
            }
            want
        };
        for (path, body) in (c.act)(want, &st) {
            self.call(part, &path, Some(&body), 8.0)?;
        }
        self.games.lock().remove(part.key);
        log(
            format!("Companion: {}: {}{}", part.title, c.label, if c.kind == "command" { String::new() } else { format!(" {}", if want { "on" } else { "off" }) }),
            "info",
        );
        Ok(())
    }

    fn lol(&self, part: &Part, key: &str, mode: &str) -> Result<(), String> {
        if key == "demo" {
            let st = self.call(part, "/api/state", None, 1.5)?;
            let now = gp(&st, "app.mode") == json!("demo");
            let want = Self::want(mode, now);
            if want != now {
                self.call(part, "/api/mode", Some(&json!({"mode": if want { "demo" } else { "live" }})), 1.5)?;
            }
        } else {
            let is_cmd = self.lol_names.lock().as_ref().and_then(|n| n.get("commands")).and_then(Value::as_object).map(|c| c.contains_key(key)).unwrap_or(false);
            if is_cmd {
                self.call(part, "/api/companion", Some(&json!({"action": "run", "id": key})), 8.0)?;
            } else {
                self.call(part, "/api/companion", Some(&json!({"action": mode, "id": key})), 8.0)?;
            }
        }
        self.games.lock().remove(part.key);
        Ok(())
    }

    fn value(&self, vid: &str, how: &Value, value: &Value) -> Result<(), String> {
        let (group, key) = vid.split_once('.').unwrap_or((vid, ""));
        if group != "lol" {
            return Err(format!("Unknown value: {}", vid));
        }
        let Some(part) = self.running("lol") else { return Err("League of Legends isn't running on this PC".into()) };
        let how = how.as_str().unwrap_or("");
        if how != "set" && how != "adjust" {
            return Err("how is set or adjust".into());
        }
        let v = if truthy(value) {
            match value {
                Value::Number(n) => n.as_f64().unwrap_or(0.0),
                Value::String(s) => s.trim().parse::<f64>().map_err(|_| format!("could not convert string to float: {}", crate::ros::py_repr(value)))?,
                Value::Bool(b) => *b as i64 as f64,
                _ => return Err(format!("float() argument must be a string or a real number, not '{}'", if value.is_array() { "list" } else { "dict" })),
            }
        } else {
            0.0
        };
        self.call(part, "/api/companion", Some(&json!({"action": how, "id": key, "value": v})), 8.0)?;
        self.games.lock().remove(part.key);
        Ok(())
    }

    fn ros_cue(&self) -> Result<(), String> {
        let shell = self.shell();
        let show = shell.ros.show();
        let segs = show.get("segments").and_then(Value::as_array).cloned().unwrap_or_default();
        let cur = show.get("current").and_then(Value::as_i64).unwrap_or(-1);
        if !(0 <= cur && (cur as usize) < segs.len()) {
            return Err("No segment on air".into());
        }
        let seg = &segs[cur as usize];
        let names: Vec<Value> = seg.get("graphics").and_then(Value::as_array).cloned().unwrap_or_default();
        if names.is_empty() {
            let t = seg.get("title").filter(|v| truthy(v)).map(s_of).unwrap_or_else(|| "This segment".into());
            return Err(format!("{} has no graphics", t));
        }
        let mut missing = vec![];
        for name in &names {
            if shell.engine_call("/api/companion", Some(&json!({"action": "preview", "id": name, "mode": "on"})), 4.0).is_err() {
                missing.push(s_of(name));
            }
        }
        if !missing.is_empty() {
            log(format!("Companion: run of show: no graphic called {} in this workspace", missing.join(", ")), "warn");
        }
        if missing.len() == names.len() {
            return Err(format!("No graphic called {} in this workspace", missing.join(", ")));
        }
        Ok(())
    }
}

fn variable_names(variables: &Map<String, Value>) -> Map<String, Value> {
    let mut names = variables_table();
    for (key, table) in GAME_VARS {
        if !parts::shown().any(|p| p.key == key) {
            continue;
        }
        let title = parts::by_key(key).map(|p| p.title).unwrap_or(key);
        for (name, label, _, _) in table.iter() {
            names.insert(format!("{}_{}", key, name), json!(format!("{}: {}", title, label)));
        }
    }
    for k in variables.keys() {
        if let Some(rest) = k.strip_prefix("lol_") {
            names.entry(k.clone()).or_insert_with(|| json!(format!("League of Legends: {}", rest.replace('_', " "))));
        } else if let Some(rest) = k.strip_prefix("stream_") {
            names.entry(k.clone()).or_insert_with(|| json!(format!("Multistream: {} status", rest)));
        } else if let Some(rest) = k.strip_prefix("part_") {
            let t = parts::by_key(rest).map(|p| p.title.to_string()).unwrap_or_else(|| rest.to_string());
            names.entry(k.clone()).or_insert_with(|| json!(format!("{}: off / starting / on / error", t)));
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basketball_buttons_only_name_variables_there_are() {
        let vars: Vec<&str> = GAME_VARS.iter().find(|(k, _)| *k == "bball").unwrap().1.iter().map(|v| v.0).collect();
        let ctls = game_ctls("bball");
        for c in ctls {
            assert_eq!(ctls.iter().filter(|x| x.id == c.id).count(), 1, "{} twice", c.id);
            for part in c.text.split('{').skip(1) {
                assert!(vars.contains(&part.split('}').next().unwrap()), "{}: {}", c.id, c.text);
            }
        }
        let clock = &ctls[0];
        assert_eq!((clock.act)(false, &json!({}))[0].1, json!({"do": "clock", "mode": "stop"}));
    }

    #[test]
    fn paths_and_times() {
        let st = json!({"a": {"b": [1, {"c": 5}]}});
        assert_eq!(gp(&st, "a.b.1.c"), json!(5));
        assert_eq!(gp(&st, "a.x"), Value::Null);
        assert_eq!(mmss(65.0), "1:05");
        assert_eq!(mmss(-5.0), "-0:05");
        assert_eq!(mmss(3725.0), "1:02:05");
        assert_eq!(mmss(2.5), "0:02");
    }

    #[test]
    fn val_timeout_uses_one_up() {
        let c = game_ctls("val").iter().find(|c| c.id == "timeout_left").unwrap();
        let st = json!({"config": {"timeouts": {"left": 2}, "timeout_call": ""}});
        assert_eq!((c.act)(true, &st), vec![("/api/config".to_string(), json!({"timeout_call": "left", "tech_pause": false, "timeouts": {"left": 1}}))]);
        let cfgc = game_ctls("rl").iter().find(|c| c.id == "show_boost").unwrap();
        assert_eq!((cfgc.act)(false, &json!({})), vec![("/api/config".to_string(), json!({"show": {"boost": false}}))]);
        let r6 = game_ctls("r6").iter().find(|c| c.id == "round_left_down").unwrap();
        assert_eq!((r6.act)(true, &json!({"game": {"left": 0, "right": 3}})), vec![("/api/rounds".to_string(), json!({"left": 0, "right": 3}))]);
        let ids: Vec<&str> = game_ctls("smash").iter().map(|c| c.id.as_str()).collect();
        assert!(ids.contains(&"stock_left_down") && ids.contains(&"wins_right_down"));
    }
}
