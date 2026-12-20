//! Port of apps/lolhud/lolhud/companion.py: Bitfocus Companion control (the
//! module is in companion-module/).
//!
//! ```text
//! GET  /api/companion   what's on and off, the slider values and live
//!                       variables (Companion polls this for its feedbacks)
//! POST /api/companion   {"action": "toggle" | "on" | "off", "id": "..."}
//!                       {"action": "set" | "adjust", "id": "bg_speed", "value": 0.5}
//!                       {"action": "run", "id": "sync_all"}
//! ```
//!
//! The same API runs in the GFX Controller and the Observer Client, so a
//! Stream Deck can drive either.

use crate::app::HudApp;
use crate::py::{self, fnum, round0, round_n};
use scc_core::pyjson::{py_str, truthy};
use scc_core::util::{get, now};
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// Settings that are on or off: id -> (name, config path, default).
pub const TOGGLES: [(&str, &str, &[&str], bool); 16] = [
    ("cams_on", "Webcams: show on the HUD", &["cams", "enabled"], true),
    ("cams_auto", "Webcams: switch to the players in the action", &["cams", "auto"], true),
    ("cams_director", "Webcams: read this PC's screen", &["cams", "director"], false),
    ("first_blood", "Animation: first blood", &["animations", "first_blood"], true),
    ("counter_dragons", "Claimed objectives: dragons", &["strip_counters", "dragons"], true),
    ("counter_heralds", "Claimed objectives: Rift Heralds", &["strip_counters", "heralds"], true),
    ("counter_grubs", "Claimed objectives: void grubs", &["strip_counters", "grubs"], true),
    ("timers_auto", "Objective timers: auto (only the next few)", &["objective_timers_auto"], false),
    ("timer_grubs", "Objective timer: Void Grubs", &["objective_timers", "grubs"], true),
    ("timer_dragon", "Objective timer: Dragon", &["objective_timers", "dragon"], true),
    ("timer_herald", "Objective timer: Rift Herald", &["objective_timers", "herald"], true),
    ("timer_elder", "Objective timer: Elder Drake", &["objective_timers", "elder"], true),
    ("timer_baron", "Objective timer: Baron", &["objective_timers", "baron"], true),
    ("bg_tint", "Background video: tint with team colours", &["bg_tint"], true),
    ("sponsor_box", "Sponsors: sponsor box over the observer controls", &["sponsor_box", "enabled"], true),
    ("draft_delay", "Draft: delay (spectator delay)", &["draft", "delay_on"], true),
];

/// On/off states that aren't settings.
pub const STATES: [(&str, &str); 5] = [
    ("hud_on_game", "HUD on game (the HUD window over League)"),
    ("time_control", "Time control on (League's Replay API)"),
    ("connected", "Game connected"),
    ("draft_read", "Draft: reading champ select on this PC"),
    ("draft_live", "Draft: champ select on (live, before the delay)"),
];

/// Sliders: id -> (name, config key, default, min, max).
pub const VALUES: [(&str, &str, &str, f64, f64, f64); 3] = [
    ("bg_speed", "Background video: playback speed", "bg_speed", 1.0, 0.1, 3.0),
    ("bg_brightness", "Background video: brightness", "bg_brightness", 1.0, 0.2, 2.5),
    ("timers_auto_count", "Objective timers: how many auto shows (1-3)", "objective_timers_auto_count", 2.0, 1.0, 3.0),
];

pub const COMMANDS: [(&str, &str); 7] = [
    ("sync_all", "Match time: sync all clients to 0:00"),
    ("sync_gfx", "Match time: sync GFX to my time (Observer Client)"),
    ("enable_time_control", "Match time: turn on time control"),
    ("preview_fb_left", "Animation: preview first blood, left team"),
    ("preview_fb_right", "Animation: preview first blood, right team"),
    ("draft_read", "Draft: read champ select on this PC (toggle)"),
    ("draft_demo", "Draft: play / stop the demo draft"),
];

/// `_path(cfg, path, default)`.
pub fn path_value(cfg: &Value, path: &[&str], default: bool) -> bool {
    let mut node = cfg.clone();
    for key in &path[..path.len() - 1] {
        node = match node.get(*key) {
            Some(v) if truthy(v) => v.clone(),
            _ => json!({}),
        };
    }
    match node.get(path[path.len() - 1]) {
        None | Some(Value::Null) => default,
        Some(v) => truthy(v),
    }
}

/// `_nest(path, value)`.
pub fn nest(path: &[&str], value: Value) -> Value {
    let mut out = value;
    for key in path.iter().rev() {
        let mut m = Map::new();
        m.insert((*key).to_string(), out);
        out = Value::Object(m);
    }
    out
}

/// `_mmss(t)`.
pub fn mmss(t: f64) -> String {
    let t = (t.trunc() as i64).max(0);
    format!("{:02}:{:02}", t / 60, t % 60)
}

fn value_of(cfg: &Value, key: &str, default: f64) -> f64 {
    match cfg.get(key) {
        None | Some(Value::Null) => default,
        Some(v) => py::float(Some(v)),
    }
}

/// `state(app)`.
pub fn state(app: &HudApp) -> Value {
    let cfg = app.cfg();
    let snap = app.snapshot();
    let mut toggles = Map::new();
    for (k, _, p, d) in TOGGLES.iter() {
        toggles.insert((*k).into(), json!(path_value(&cfg, p, *d)));
    }
    let ow = app.overlay_window.lock().clone();
    toggles.insert("hud_on_game".into(), json!(ow.map(|o| o.is_open()).unwrap_or(false)));
    toggles.insert("time_control".into(), json!(app.match_sync.enabled() == Some(true)));
    let connected = truthy(get(&snap["detail"], "connected"));
    toggles.insert("connected".into(), json!(connected));
    toggles.insert("draft_read".into(), json!(truthy(get(get(&cfg, "draft"), "read"))));
    toggles.insert("draft_live".into(), json!(truthy(get(&app.draft_feed.info(0.0), "live_active"))));
    let mut values = Map::new();
    for (k, _, key, d, _, _) in VALUES.iter() {
        values.insert((*k).into(), fnum(value_of(&cfg, key, *d)));
    }
    let f = &snap["fields"];
    let mut game_time = py::float(snap["detail"].get("game_time"));
    if connected {
        game_time += py::float(snap.get("game_time_age"));
    }
    let local = app.match_sync.local();
    let mut local_time = String::new();
    if local.get("time").is_some() {
        let paused = truthy(get(&local, "paused"));
        let run = if paused {
            0.0
        } else {
            let at = local.get("at").map(|a| py::float(Some(a))).unwrap_or_else(now);
            let speed = local.get("speed").map(|s| py::float(Some(s))).unwrap_or(1.0);
            (now() - at) * speed
        };
        local_time = mmss(py::float(local.get("time")) + run);
    }
    let bg_speed = values["bg_speed"].as_f64().unwrap_or(1.0);
    let bg_b = values["bg_brightness"].as_f64().unwrap_or(1.0);
    let tac = values["timers_auto_count"].as_f64().unwrap_or(2.0);
    let status = app.match_sync.status();
    let mut variables = json!({
        "game_time": if connected { mmss(game_time) } else { String::new() },
        "this_pc_game_time": local_time,
        "match_time_status": status,
        "role": match app.role().as_deref() { Some("gfx") => "GFX", Some("observer") => "Observer", _ => "" },
        "bg_speed": format!("{}x", py::fixed(bg_speed, 2)),
        "bg_brightness": format!("{}%", round0(bg_b * 100.0)),
        "timers_auto_count": (tac.trunc() as i64).to_string(),
    });
    for side in ["left", "right"] {
        let up = side.to_uppercase();
        variables[format!("tricode_{}", side)] = get(&cfg, side).get("tricode").cloned().unwrap_or(json!(""));
        for (name, field) in [("kills", format!("KILLS {}", up)), ("gold", format!("GOLD {}", up))] {
            variables[format!("{}_{}", name, side)] = json!(f.get(&field).map(py_str).unwrap_or_default());
        }
    }
    json!({"role": app.role(), "toggles": toggles, "values": values, "variables": variables})
}

/// `act(app, body)`: do one Companion action; returns state(app).
pub fn act(app: &Arc<HudApp>, body: &Value) -> Result<Value, String> {
    let action = body.get("action").cloned().unwrap_or(Value::Null);
    let key = body.get("id").cloned().unwrap_or(Value::Null);
    let key_s = key.as_str().unwrap_or("");
    let shown = |v: &Value| match v {
        Value::Null => "None".to_string(),
        other => py_str(other),
    };
    let cfg = app.cfg();
    match action.as_str() {
        Some(a @ ("toggle" | "on" | "off")) => {
            if key_s == "hud_on_game" {
                let ow = app.overlay_window.lock().clone();
                let Some(ow) = ow else { return Err("The HUD window is only available in the desktop app".into()) };
                let now_open = ow.is_open();
                let want = if a == "toggle" { !now_open } else { a == "on" };
                let url = if app.role().as_deref() == Some("observer") { cfg.get("observer_url").filter(|u| !u.is_null()).map(py_str) } else { None };
                ow.set(want, None, url.as_deref())?;
            } else if let Some((_, name, path, default)) = TOGGLES.iter().find(|t| t.0 == key_s && key.is_string()) {
                let now_on = path_value(&cfg, path, *default);
                let want = if a == "toggle" { !now_on } else { a == "on" };
                app.config.update(&nest(path, json!(want))).map_err(|e| e.to_string())?;
                app.log.info(format!("Companion: {} {}", name, if want { "on" } else { "off" }));
            } else {
                return Err(format!("Unknown setting: {}", shown(&key)));
            }
        }
        Some("set" | "adjust") => {
            let Some((_, _, ckey, default, lo, hi)) = VALUES.iter().find(|v| v.0 == key_s && key.is_string()) else {
                return Err(format!("Unknown value: {}", shown(&key)));
            };
            let raw = body.get("value").cloned().unwrap_or(Value::Null);
            let mut value = if truthy(&raw) { py::float_strict(&raw)? } else { 0.0 };
            if action == "adjust" {
                value += value_of(&cfg, ckey, *default);
            }
            let value = round_n(value.min(*hi).max(*lo), 2);
            let v = if key_s == "timers_auto_count" { json!(round0(value)) } else { fnum(value) };
            let mut m = Map::new();
            m.insert((*ckey).into(), v);
            app.config.update(&Value::Object(m)).map_err(|e| e.to_string())?;
        }
        Some("run") => match key_s {
            "sync_all" if key.is_string() => {
                app.sync_all()?;
            }
            "sync_gfx" if key.is_string() => {
                app.sync_gfx_to_me()?;
            }
            "enable_time_control" if key.is_string() => app.enable_time_control(true)?,
            "draft_read" if key.is_string() => app.set_draft_read(!truthy(get(get(&cfg, "draft"), "read")))?,
            "draft_demo" if key.is_string() => app.draft_demo(!app.draft_demo_alive()),
            "preview_fb_left" | "preview_fb_right" if key.is_string() => {
                let side = key_s.rsplit('_').next().unwrap_or("");
                *app.preview.lock() = json!({"name": "first_blood", "side": side, "id": fnum(now())});
            }
            _ => return Err(format!("Unknown command: {}", shown(&key))),
        },
        _ => return Err(format!("Unknown action: {}", shown(&action))),
    }
    app.refresh(false);
    Ok(state(app))
}

/// `describe()`: names of everything, for the module's dropdowns.
pub fn describe() -> Value {
    let mut toggles = Map::new();
    for (k, n, _, _) in TOGGLES.iter() {
        toggles.insert((*k).into(), json!(n));
    }
    let mut states = Map::new();
    for (k, n) in STATES.iter() {
        states.insert((*k).into(), json!(n));
    }
    let mut values = Map::new();
    for (k, n, _, _, lo, hi) in VALUES.iter() {
        let num = |x: f64| if *k == "timers_auto_count" { json!(x as i64) } else { fnum(x) };
        values.insert((*k).into(), json!({"name": n, "min": num(*lo), "max": num(*hi)}));
    }
    let mut commands = Map::new();
    for (k, n) in COMMANDS.iter() {
        commands.insert((*k).into(), json!(n));
    }
    json!({"toggles": toggles, "states": states, "values": values, "commands": commands})
}
