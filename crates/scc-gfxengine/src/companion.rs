//! Port of apps/gfxengine/gfxengine/companion.py: Bitfocus Companion control
//! (`GET /api/companion`: the graphics, transitions, quick functions' states
//! and variables; `POST /api/companion`: one action). A graphic is its id or
//! its name (so a button still works in another workspace).

use crate::engine::Engine;
use crate::error::{val, R};
use crate::globalcfg::{self, clock_label, timer_now, timer_running};
use crate::py::{self, g, list};
use serde_json::{json, Map, Value};

/// Quick functions: (id, name).
pub fn quick() -> Vec<(String, String)> {
    let mut q: Vec<(String, String)> = [
        ("score_left_up", "Score: left team +1"),
        ("score_left_down", "Score: left team -1"),
        ("score_right_up", "Score: right team +1"),
        ("score_right_down", "Score: right team -1"),
        ("score_reset", "Score: reset to 0-0"),
        ("clock_time", "Clock: local time"),
        ("clock_soon", "Clock: Starting Soon countdown"),
        ("clock_brb", "Clock: Be Right Back countdown"),
        ("timer_toggle", "Timer: start / pause"),
        ("timer_reset", "Timer: reset"),
        ("bgloop", "Background loop: on / off"),
        ("bug_loop", "Back in bug: live loop behind VS on / off"),
        ("swap_sides", "Teams: swap sides (left <-> right, and the game HUDs follow)"),
    ]
    .iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    for n in [1, 3, 5, 7] {
        q.push((format!("best_of_{}", n), format!("Series: best of {}", n)));
    }
    q.push(("roster_left".into(), "Player graphics: left team".into()));
    q.push(("roster_right".into(), "Player graphics: right team".into()));
    for n in 1..=4 {
        q.push((format!("caster_{}", n), format!("Casters: {} box{}", n, if n > 1 { "es" } else { "" })));
    }
    q
}

pub const CASTER_COUNTS: [i64; 4] = [1, 2, 3, 4];

/// A graphic's id, from its id or its name.
pub fn find(engine: &Engine, k: &Value) -> R<String> {
    let project = engine.ws().snapshot();
    let comps = list(g(&project, "compositions"));
    let k = py::or_str(k).trim().to_string();
    if let Some(c) = comps.iter().find(|c| g(c, "id") == k.as_str()) {
        return Ok(py::pystr(&c["id"]));
    }
    if let Some(c) = comps.iter().find(|c| py::str_or_blank(g(c, "name")).trim().to_lowercase() == k.to_lowercase()) {
        return Ok(py::pystr(&c["id"]));
    }
    Err(val(format!("No graphic {} in this workspace", crate::error::py_repr(&k))))
}

pub fn state(engine: &Engine) -> Value {
    let project = engine.ws().snapshot();
    let live = engine.cur().live.get();
    let gl = engine.clean_global();
    let pvw = list(&live["preview"]["on"]).to_vec();
    let pgm = list(&live["program"]["on"]).to_vec();
    let comps = list(g(&project, "compositions"));
    let graphics: Vec<Value> = comps
        .iter()
        .map(|c| {
            json!({"id": c["id"], "name": c["name"], "kind": if py::truthy(g(c, "kind")) { c["kind"].clone() } else { json!("overlay") },
                   "preview": pvw.contains(&c["id"]), "program": pgm.contains(&c["id"])})
        })
        .collect();
    let transitions: Vec<Value> = list(g(&project, "transitions"))
        .iter()
        .filter(|t| py::not_false(t, "enabled"))
        .map(|t| json!({"id": t["id"], "name": if py::truthy(g(t, "name")) { t["name"].clone() } else { t["id"].clone() }}))
        .collect();
    let name_of = |i: &Value| comps.iter().find(|c| &c["id"] == i).map(|c| py::str_or_blank(&c["name"])).unwrap_or_default();
    let mode = py::str_or_blank(&gl["clock"]["mode"]);
    let best_of = py::pyint(&gl["best_of"]).unwrap_or(0);
    let count = gl["caster"]["count"].as_i64();
    let mut on = Map::new();
    on.insert("preview_any".into(), json!(!pvw.is_empty()));
    on.insert("program_any".into(), json!(!pgm.is_empty()));
    on.insert("clock_time".into(), json!(mode == "time"));
    on.insert("clock_soon".into(), json!(mode == "soon"));
    on.insert("clock_brb".into(), json!(mode == "brb"));
    on.insert("timer_toggle".into(), json!(timer_running(&gl["timer"], None)));
    on.insert("bgloop".into(), gl["bgloop"]["on"].clone());
    on.insert("roster_left".into(), json!(gl["roster"] == "left"));
    on.insert("roster_right".into(), json!(gl["roster"] == "right"));
    on.insert("bug_loop".into(), json!(py::truthy(g(&gl, "bug_loop"))));
    for n in [1, 3, 5, 7] {
        on.insert(format!("best_of_{}", n), json!(best_of == n));
    }
    for n in CASTER_COUNTS {
        on.insert(format!("caster_{}", n), json!(count == Some(n)));
    }
    let dt = g(&project, "default_transition");
    let default = transitions.iter().find(|t| &t["id"] == dt).map(|t| t["name"].clone()).unwrap_or(json!(""));
    let secs = py::f64_of(&timer_now(&gl["timer"], None)) + if py::truthy(&gl["timer"]["down"]) { 0.999 } else { 0.0 };
    let secs = secs.trunc() as i64;
    let mut variables = Map::new();
    variables.insert("workspace".into(), project.get("name").cloned().unwrap_or(json!("")));
    variables.insert("preview".into(), json!(pvw.iter().map(&name_of).collect::<Vec<_>>().join(", ")));
    variables.insert("program".into(), json!(pgm.iter().map(&name_of).collect::<Vec<_>>().join(", ")));
    variables.insert("default_transition".into(), default);
    variables.insert("clock".into(), json!(clock_label(&mode).unwrap_or("")));
    variables.insert("timer".into(), json!(format!("{:02}:{:02}", secs.div_euclid(60), secs.rem_euclid(60))));
    variables.insert("best_of".into(), json!(py::str_any(&gl["best_of"])));
    variables.insert("casters".into(), json!(py::str_any(&gl["caster"]["count"])));
    variables.insert("event".into(), json!(py::or_str(g(&gl, "event"))));
    variables.insert("stage".into(), json!(py::or_str(g(&gl, "stage"))));
    variables.insert("series".into(), json!(format!("{}-{}", py::str_any(&gl["left"]["score"]), py::str_any(&gl["right"]["score"]))));
    variables.insert("game_number".into(), json!(globalcfg::game_number(&gl)));
    for side in ["left", "right"] {
        for k in ["name", "short", "score", "color"] {
            variables.insert(format!("{}_{}", side, k), json!(gl[side].get(k).map(py::str_any).unwrap_or_default()));
        }
    }
    let mut out = json!({"graphics": graphics, "transitions": transitions, "default_transition": dt, "states": on});
    let teams: Vec<Value> = engine
        .teams
        .list()
        .iter()
        .filter(|t| py::truthy(g(t, "name")))
        .take(500)
        .map(|t| json!({"name": py::or_str(g(t, "name")), "game": py::or_str(g(t, "game"))}))
        .collect();
    let w = engine.workspaces_info();
    let workspaces: Vec<Value> = list(g(&w, "workspaces"))
        .iter()
        .map(|x| json!({"id": x["id"], "name": if py::truthy(g(x, "name")) { x["name"].clone() } else { x["id"].clone() }}))
        .collect();
    let t = engine.tournaments_info();
    let tours: Vec<Value> = list(g(&t, "tournaments"))
        .iter()
        .map(|x| json!({"id": x["id"], "name": if py::truthy(g(x, "name")) { x["name"].clone() } else { x["id"].clone() }}))
        .collect();
    let active = g(&t, "active").clone();
    variables.insert("tournament".into(), tours.iter().find(|x| x["id"] == active).map(|x| x["name"].clone()).unwrap_or(json!("")));
    out["variables"] = Value::Object(variables);
    out["teams"] = json!(teams);
    out["workspaces"] = json!(workspaces);
    out["workspace"] = g(&w, "current").clone();
    out["tournaments"] = json!(tours);
    out["tournament"] = active;
    out
}

/// An id from a list of {"id", "name"}, by its id or its name.
fn pick(items: &[Value], k: &Value, what: &str) -> R<String> {
    let k = py::or_str(k).trim().to_string();
    if let Some(x) = items.iter().find(|x| x["id"] == k.as_str()) {
        return Ok(py::pystr(&x["id"]));
    }
    if let Some(x) = items.iter().find(|x| py::or_str(g(x, "name")).trim().to_lowercase() == k.to_lowercase()) {
        return Ok(py::pystr(&x["id"]));
    }
    Err(val(format!("No {} {}", what, crate::error::py_repr(&k))))
}

/// Fill a side from the team list (as the Event page's "Pick a team" does).
fn team(engine: &Engine, side: &Value, k: &Value) -> R<()> {
    let side = side.as_str().filter(|s| *s == "left" || *s == "right").ok_or_else(|| val("side is left or right"))?;
    let k = py::or_str(k).trim().to_string();
    let (name, game) = k.split_once('|').unwrap_or((&k, ""));
    let teams: Vec<Value> = engine.teams.list().into_iter().filter(|t| py::truthy(g(t, "name"))).collect();
    let mut matched: Vec<&Value> = teams.iter().filter(|t| py::pystr(&t["name"]).trim().to_lowercase() == name.trim().to_lowercase()).collect();
    if !game.is_empty() {
        let by_game: Vec<&Value> = matched.iter().filter(|t| py::or_str(g(t, "game")).trim().to_lowercase() == game.trim().to_lowercase()).copied().collect();
        if !by_game.is_empty() {
            matched = by_game;
        }
    }
    let Some(t) = matched.first() else { return Err(val(format!("No team {} in the team list", crate::error::py_repr(name)))) };
    let gl = engine.clean_global();
    let mut changes = json!({"name": t["name"], "short": if py::truthy(g(t, "short")) { t["short"].clone() } else { gl[side]["short"].clone() },
                             "logo": py::or_str(g(t, "logo")), "game": py::or_str(g(t, "game"))});
    if py::truthy(g(t, "color")) {
        changes["color"] = t["color"].clone();
    }
    let mut ch = Map::new();
    ch.insert(side.into(), changes);
    engine.set_global(&Value::Object(ch))?;
    Ok(())
}

fn run(engine: &Engine, k: &str) -> R<()> {
    let gl = engine.clean_global();
    if let Some(rest) = k.strip_prefix("score_") {
        if k == "score_reset" {
            engine.set_global(&json!({"left": {"score": 0}, "right": {"score": 0}}))?;
        } else {
            let parts: Vec<&str> = rest.split('_').collect();
            let (side, way) = (parts[0], parts[1]);
            let score = py::f64_of(&gl[side]["score"]) as i64 + if way == "up" { 1 } else { -1 };
            let mut ch = Map::new();
            ch.insert(side.into(), json!({"score": score.max(0)}));
            engine.set_global(&Value::Object(ch))?;
        }
    } else if let Some(mode) = k.strip_prefix("clock_") {
        let mut c = gl["clock"].clone();
        c["mode"] = json!(mode);
        engine.set_global(&json!({"clock": c}))?;
    } else if let Some(a) = k.strip_prefix("timer_") {
        engine.timer(a, None, None)?;
    } else if k == "bgloop" {
        engine.set_global(&json!({"bgloop": {"on": !py::truthy(&gl["bgloop"]["on"])}}))?;
    } else if k == "bug_loop" {
        engine.set_global(&json!({"bug_loop": !py::truthy(g(&gl, "bug_loop"))}))?;
    } else if k == "swap_sides" {
        engine.set_global(&json!({"left": gl["right"], "right": gl["left"]}))?;
    } else if let Some(n) = k.strip_prefix("best_of_") {
        engine.set_global(&json!({"best_of": n.parse::<i64>().unwrap_or(1)}))?;
    } else if let Some(side) = k.strip_prefix("roster_") {
        engine.set_global(&json!({"roster": side}))?;
    } else if let Some(n) = k.strip_prefix("caster_") {
        let mut c = gl["caster"].clone();
        c["count"] = json!(n.parse::<i64>().unwrap_or(1));
        engine.set_global(&json!({"caster": c}))?;
    } else {
        return Err(val(format!("Unknown quick function: {}", k)));
    }
    Ok(())
}

fn int_of(v: &Value, default: i64) -> R<i64> {
    py::int_or(v, default).ok_or_else(|| val(format!("invalid literal for int() with base 10: {}", py::repr_value(v))))
}

/// Do one Companion action; returns state(engine).
pub fn act(engine: &Engine, body: &Value) -> R<Value> {
    let action = g(body, "action");
    let cur = engine.cur();
    let (live, a) = (&cur.live, action.as_str().unwrap_or(""));
    match a {
        "preview" | "program" if action.is_string() => {
            let cid = find(engine, g(body, "id"))?;
            let mode = if py::truthy(g(body, "mode")) { py::str_any(&body["mode"]) } else { "toggle".into() };
            let now = live.with(|s| list(&s[a]["on"]).iter().any(|x| x == cid.as_str()));
            let want = if mode == "toggle" { !now } else { mode == "on" };
            if a == "preview" {
                if want != now {
                    live.cue(&cid, want)?;
                }
            } else if want || now {
                let t = if py::truthy(g(body, "transition")) { py::str_any(&body["transition"]) } else { "animate".into() };
                live.program(&cid, want, &t)?;
            }
        }
        "take" => {
            let t = g(body, "transition");
            live.take(if py::truthy(t) { Some(t) } else { None })?;
        }
        "clear" => {
            let bus = if py::truthy(g(body, "bus")) { py::str_any(&body["bus"]) } else { "program".into() };
            if bus == "preview" || bus == "both" {
                live.clear("preview", "animate");
            }
            if bus == "program" || bus == "both" {
                let t = if py::truthy(g(body, "transition")) { py::str_any(&body["transition"]) } else { "animate".into() };
                live.clear("program", &t);
            }
        }
        "send" => {
            let ids: Vec<String> = if py::truthy(g(body, "id")) {
                vec![find(engine, &body["id"])?]
            } else {
                live.with(|s| {
                    list(&s["program"]["on"])
                        .iter()
                        .filter(|i| s["preview"]["values"].get(py::pystr(i)).is_some())
                        .map(py::pystr)
                        .collect()
                })
            };
            for cid in ids {
                live.send_values(&cid);
            }
        }
        "run" => {
            let k = if py::truthy(g(body, "id")) { py::str_any(&body["id"]) } else { String::new() };
            let q = quick();
            let Some((_, label)) = q.iter().find(|(id, _)| *id == k) else {
                return Err(val(format!("Unknown quick function: {}", k)));
            };
            run(engine, &k)?;
            crate::log().info(format!("Companion: {}", label));
        }
        "score" => {
            let side = g(body, "side").as_str().filter(|s| *s == "left" || *s == "right").ok_or_else(|| val("side is left or right"))?;
            let v = int_of(g(body, "value"), 0)?;
            let mut ch = Map::new();
            ch.insert(side.into(), json!({"score": v.max(0)}));
            engine.set_global(&Value::Object(ch))?;
        }
        "best_of" => {
            let v = int_of(g(body, "value"), 1)?;
            engine.set_global(&json!({"best_of": v.max(1)}))?;
        }
        "team" => {
            team(engine, g(body, "side"), g(body, "team"))?;
            crate::log().info(format!("Companion: {} team is {}", py::str_any(g(body, "side")), py::str_any(g(body, "team"))));
        }
        "text" => {
            let field = g(body, "field").as_str().filter(|f| *f == "event" || *f == "stage").ok_or_else(|| val("field is event or stage"))?;
            let mut ch = Map::new();
            ch.insert(field.into(), json!(py::cut(&py::or_str(g(body, "value")), 200)));
            engine.set_global(&Value::Object(ch))?;
        }
        "workspace" => {
            let w = engine.workspaces_info();
            let items: Vec<Value> = list(g(&w, "workspaces")).iter().map(|x| json!({"id": x["id"], "name": py::or_str(g(x, "name"))})).collect();
            let wid = pick(&items, g(body, "id"), "workspace")?;
            if g(&w, "current") != wid.as_str() {
                engine.open(&wid)?;
                crate::log().info(format!("Companion: opened the workspace {}", wid));
            }
        }
        "tournament" => {
            let t = engine.tournaments_info();
            let items: Vec<Value> = list(g(&t, "tournaments")).iter().map(|x| json!({"id": x["id"], "name": py::or_str(g(x, "name"))})).collect();
            let tid = pick(&items, g(body, "id"), "tournament")?;
            if g(&t, "active") != tid.as_str() {
                engine.open_tournament(&json!(tid), None)?;
                crate::log().info(format!("Companion: opened the tournament {}", tid));
            }
        }
        _ => {
            let shown = match action {
                Value::Null => "None".to_string(),
                Value::String(s) => s.clone(),
                other => py::str_any(other),
            };
            return Err(val(format!("Unknown action: {}", shown)));
        }
    }
    Ok(state(engine))
}
