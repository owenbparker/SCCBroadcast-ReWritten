//! Port of apps/hudbuilder/hudbuilder/templates.py: starting points for a new
//! HUD (a blank canvas, or a scorebug run from the control panel).

use crate::store::new_id;
use serde_json::{json, Map, Value};

fn none() -> Value {
    json!({"type": "none", "dur": 400, "delay": 0})
}

/// `layer(kind, name, x, y, w, h, **extra)`.
pub fn layer(kind: &str, name: &str, x: i64, y: i64, w: i64, h: i64, extra: Value) -> Value {
    let mut out = json!({"id": new_id("l"), "name": name, "type": kind, "x": x, "y": y, "w": w, "h": h, "opacity": 1, "rotation": 0,
                         "visible": true, "blend": "normal", "field": "", "anim": {"in": none(), "out": none()}});
    let o = out.as_object_mut().unwrap();
    let add = match kind {
        "text" => json!({"text": "Text", "font": "Inter", "size": 48, "color": "#ffffff", "align": "left", "valign": "middle",
                         "tracking": 0, "caps": false, "lineHeight": 1.1, "fit": "shrink", "weight": 700, "italic": false, "scroll": 0}),
        "rect" => json!({"fill": "#111318", "radius": 0, "stroke": "#ffffff", "strokeWidth": 0, "shape": "rect"}),
        "image" | "video" | "lottie" => json!({"src": "", "fit": "contain", "loop": true}),
        _ => json!({}),
    };
    for (k, v) in add.as_object().unwrap().iter().chain(extra.as_object().unwrap_or(&Map::new()).iter()) {
        o.insert(k.clone(), v.clone());
    }
    out
}

/// `scorebug()`.
pub fn scorebug() -> Value {
    let g = new_id("g");
    let (cx, y) = (960, 24);
    let slide = json!({"in": {"type": "slide-down", "dur": 450, "delay": 0}, "out": {"type": "slide-up", "dur": 350, "delay": 0}});
    let layers = vec![
        layer("rect", "Left bar", cx - 520, y, 420, 64, json!({"fill": "{{HUD!Left colour}}", "fill2": "#0b0c10", "gradAngle": 270,
              "shape": "angled", "skew": 24, "group": g, "anim": slide})),
        layer("rect", "Right bar", cx + 100, y, 420, 64, json!({"fill": "#0b0c10", "fill2": "{{HUD!Right colour}}", "gradAngle": 270,
              "shape": "angled", "skew": -24, "group": g, "anim": slide})),
        layer("rect", "Centre", cx - 110, y, 220, 64, json!({"fill": "#0b0c10", "shape": "rect", "radius": 0, "group": g, "anim": slide,
              "glow": {"color": "#000000", "blur": 16, "x": 0, "y": 4}})),
        layer("text", "Left team", cx - 480, y, 340, 64, json!({"text": "{{HUD!Left team}}", "font": "Bebas Neue", "weight": 400, "size": 44,
              "caps": true, "align": "left", "group": g, "anim": slide})),
        layer("text", "Right team", cx + 140, y, 340, 64, json!({"text": "{{HUD!Right team}}", "font": "Bebas Neue", "weight": 400, "size": 44,
              "caps": true, "align": "right", "group": g, "anim": slide})),
        layer("text", "Left score", cx - 110, y, 80, 64, json!({"text": "{{HUD!Left score}}", "font": "Bebas Neue", "weight": 400, "size": 56,
              "align": "center", "group": g, "anim": slide})),
        layer("text", "Right score", cx + 30, y, 80, 64, json!({"text": "{{HUD!Right score}}", "font": "Bebas Neue", "weight": 400, "size": 56,
              "align": "center", "group": g, "anim": slide})),
        layer("text", "Dash", cx - 30, y, 60, 64, json!({"text": "-", "font": "Bebas Neue", "weight": 400, "size": 40, "align": "center",
              "color": "#8e8e93", "group": g, "anim": slide})),
        layer("rect", "Round box", cx - 90, y + 64, 180, 30, json!({"fill": "#f5c518", "shape": "angled", "skew": 12, "group": g, "anim": slide})),
        layer("text", "Round", cx - 90, y + 64, 180, 30, json!({"text": "{{HUD!Round label}}", "font": "Inter", "weight": 800, "size": 18,
              "caps": true, "align": "center", "color": "#111111", "group": g, "anim": slide})),
    ];
    let variables = json!([
        {"name": "Left team", "kind": "text", "value": "Team One", "group": "Left"},
        {"name": "Left colour", "kind": "color", "value": "#1f6feb", "group": "Left"},
        {"name": "Left score", "kind": "number", "value": "0", "step": 1, "min": 0, "group": "Left"},
        {"name": "Right team", "kind": "text", "value": "Team Two", "group": "Right"},
        {"name": "Right colour", "kind": "color", "value": "#e5352b", "group": "Right"},
        {"name": "Right score", "kind": "number", "value": "0", "step": 1, "min": 0, "group": "Right"},
        {"name": "Round label", "kind": "text", "value": "Round 1", "group": "Match"},
    ]);
    json!({"layers": layers, "vars": variables})
}

/// `TEMPLATES`: (key, title), in order.
pub const TEMPLATES: [(&str, &str); 2] = [("blank", "Blank canvas"), ("scorebug", "Scorebug (teams, score, round)")];

/// `TEMPLATES.get(key, TEMPLATES["blank"])[1]()`.
pub fn make(key: &str) -> Value {
    match key {
        "scorebug" => scorebug(),
        _ => json!({"layers": [], "vars": []}),
    }
}

/// `{k: v[0] for k, v in TEMPLATES.items()}`.
pub fn titles() -> Value {
    let mut m = Map::new();
    for (k, t) in TEMPLATES {
        m.insert(k.into(), json!(t));
    }
    Value::Object(m)
}
