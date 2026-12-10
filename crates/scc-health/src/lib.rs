//! Show health: the pre-show checklist.
//!
//! The same checks as SCCBE's `sccbe/health.py` (each game HUD switched on:
//! client picked, reader reading, linked to the GFX Engine, cam links; OBS on
//! this PC; Multistream's relay) and `apps/gfxengine/gfxengine/health.py`
//! (teams, logos, event, tournament, the fonts the graphics use, sponsor
//! logos, OBS browser sources showing the outputs, HUDs sending data).
//!
//! Every check is a [`Check`]: `status` is `ok`, `warn` (works, but look at
//! it), `bad` (fix before air) or `off`; `fix` names the app's route the
//! "Fix it" button opens (`engine/global`, `val`, `settings/updates`...).
//! The JSON is the same as SCCBE's `/api/health`, so the page works on both.
//! Only reads: nothing here changes a setting.

use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ok,
    Warn,
    Bad,
    Off,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fix {
    pub label: String,
    pub route: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Check {
    pub id: String,
    pub group: String,
    pub title: String,
    pub status: Status,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<Fix>,
}

impl Check {
    pub fn new(
        status: Status,
        id: &str,
        group: &str,
        title: &str,
        detail: impl Into<String>,
        fix: Option<(&str, &str)>,
    ) -> Self {
        Check {
            id: id.into(),
            group: group.into(),
            title: title.into(),
            status,
            detail: detail.into(),
            fix: fix.map(|(l, r)| Fix { label: l.into(), route: r.into() }),
        }
    }
}

/// `{"checks", "counts", "ready"}` as SCCBE's /api/health answers.
pub fn summary(checks: &[Check]) -> Value {
    let n = |s: Status| checks.iter().filter(|c| c.status == s).count();
    serde_json::json!({
        "checks": checks,
        "counts": {"ok": n(Status::Ok), "warn": n(Status::Warn), "bad": n(Status::Bad), "off": n(Status::Off)},
        "ready": n(Status::Bad) == 0,
    })
}

fn s<'a>(v: &'a Value, path: &[&str]) -> &'a Value {
    let mut cur = v;
    for k in path {
        cur = cur.get(*k).unwrap_or(&Value::Null);
    }
    cur
}
fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

// --- fonts --------------------------------------------------------------------

/// The fonts the engine comes with (runtime.js GFX.builtinFonts).
pub const BUILTIN: [&str; 8] = [
    "Inter",
    "Montserrat",
    "Barlow Condensed",
    "Bebas Neue",
    "Anton",
    "Permanent Marker",
    "Vazirmatn",
    "Open Sauce One",
];

fn standins() -> &'static [(Regex, &'static str)] {
    static S: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    S.get_or_init(|| {
        [
            (r"gotham", "Montserrat"),
            (r"(trade.?gothic|tradegothic)", "Barlow Condensed"),
            (r"vazirmatn", "Vazirmatn"),
            (r"open.?sauce", "Open Sauce One"),
            (r"anton", "Anton"),
            (r"brick", "Permanent Marker"),
            (r"redzone|carbon|bebas|impact|oswald", "Bebas Neue"),
            (r"barlow.?condensed", "Barlow Condensed"),
            (r"bio.?sans", "Montserrat"),
            (r"neographik", "Montserrat"),
            (r"bourgeois", "Barlow Condensed"),
            (r"dharma.?gothic", "Bebas Neue"),
            (r"(helvetica|arial|roboto|sf.?pro|segoe).*(black|heavy|bold)", "Inter"),
        ]
        .into_iter()
        .map(|(p, f)| (Regex::new(&format!("(?i){p}")).unwrap(), f))
        .collect()
    })
}

fn squash(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

/// (names as typed, lower case; Adobe names, squashed) the outputs can draw.
pub fn font_names(fonts: &[Value]) -> (HashSet<String>, HashSet<String>) {
    let mut low: HashSet<String> = BUILTIN.iter().map(|b| b.to_lowercase()).collect();
    let mut adobe = HashSet::new();
    for f in fonts {
        let mut names: Vec<String> = vec![text(&f["postscript"]), text(&f["family"])];
        if let Some(a) = f["aliases"].as_array() {
            names.extend(a.iter().map(text));
        }
        names.retain(|n| !n.is_empty());
        if f["adobe"].as_bool().unwrap_or(false) {
            let usable =
                f["local"].as_array().is_some_and(|l| !l.is_empty()) || !text(s(f, &["kit", "family"])).is_empty();
            if usable {
                adobe.extend(names.iter().map(|n| squash(n)));
            }
            continue;
        }
        low.extend(names.iter().map(|n| n.to_lowercase()));
    }
    (low, adobe)
}

/// What a text layer's font is drawn in.
#[derive(Debug, PartialEq, Eq)]
pub enum FontState {
    Found,
    StandIn(&'static str),
    Missing,
}

pub fn font_state(name: &str, low: &HashSet<String>, adobe: &HashSet<String>) -> FontState {
    if name.is_empty() || low.contains(&name.to_lowercase()) || adobe.contains(&squash(name)) || BUILTIN.contains(&name)
    {
        return FontState::Found;
    }
    for (re, fam) in standins() {
        if re.is_match(name) {
            // (Anton-Regular, OpenSauceOne-Bold...: the engine's own copy of that very font)
            return if squash(name).starts_with(&squash(fam)) { FontState::Found } else { FontState::StandIn(fam) };
        }
    }
    FontState::Missing
}

/// {font: [graphic names]} for every visible text layer of every graphic.
pub fn fonts_used(project: &Value) -> BTreeMap<String, Vec<String>> {
    let mut used: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for comp in project["compositions"].as_array().into_iter().flatten() {
        let cname = comp["name"].as_str().unwrap_or("Untitled").to_string();
        for layer in comp["layers"].as_array().into_iter().flatten() {
            if !layer["visible"].as_bool().unwrap_or(true) || layer["type"].as_str().unwrap_or("text") != "text" {
                continue;
            }
            let font = layer["font"].as_str().unwrap_or("").trim();
            if font.is_empty() {
                continue;
            }
            let list = used.entry(font.to_string()).or_default();
            if !list.contains(&cname) {
                list.push(cname.clone());
            }
        }
    }
    used
}

// --- who watches the outputs -----------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
pub enum Watcher {
    Obs,
    Vmix,
    Monitor,
    Control,
    Browser,
}

/// A /api/stream connection by its User-Agent and Referer (OBS's browser
/// source says "OBS/<version>").
pub fn kind_of_watcher(user_agent: &str, page: &str) -> Watcher {
    static OBS: OnceLock<Regex> = OnceLock::new();
    if !page.contains("/output") {
        Watcher::Control
    } else if page.contains("monitor=1") {
        Watcher::Monitor
    } else if OBS.get_or_init(|| Regex::new(r"\bOBS/\d").unwrap()).is_match(user_agent) {
        Watcher::Obs
    } else if user_agent.to_lowercase().contains("vmix") {
        Watcher::Vmix
    } else {
        Watcher::Browser
    }
}

// --- each game's reader -------------------------------------------------------------
// From the HUD's /api/state. Before a show the game may not be open yet: a
// reader waiting for it is amber, not red.

pub const STALE_SECS: f64 = 20.0;

pub fn reader(game: &str, state: &Value) -> Option<(Status, String)> {
    Some(match game {
        "val" => reader_val(state),
        "cod" => scanner(&state["scanner"], "Call of Duty"),
        "r6" => scanner(&state["scanner"], "Rainbow Six Siege"),
        "rl" => reader_rl(state),
        "lol" => reader_lol(state),
        "ow" => reader_ow(state),
        _ => return None,
    })
}

fn reader_val(st: &Value) -> (Status, String) {
    let app = &st["app"];
    let r = &app["reader"];
    if app["mode"] == "demo" {
        return (Status::Warn, "Playing the demo match, not the game".into());
    }
    if !r["available"].as_bool().unwrap_or(true) {
        let why = text(&r["status"]);
        return (Status::Bad, if why.is_empty() { "The screen reader can't run on this PC".into() } else { why });
    }
    if !r["enabled"].as_bool().unwrap_or(false) {
        return (Status::Bad, "The screen reader is switched off".into());
    }
    let status = text(&r["status"]);
    if status != "reading" {
        if status.is_empty() {
            return (Status::Warn, "Waiting for VALORANT".into());
        }
        let mut c = status.chars();
        let first = c.next().map(|f| f.to_uppercase().collect::<String>()).unwrap_or_default();
        return (Status::Warn, first + c.as_str());
    }
    if r["health"]["warn"].as_bool().unwrap_or(false) {
        let line = text(&r["health"]["line"]);
        return (Status::Warn, if line.is_empty() { "Reading, with problems".into() } else { line });
    }
    if let Some(age) = r["age"].as_f64() {
        if age > STALE_SECS {
            return (Status::Warn, format!("Nothing read for {} s", age as i64));
        }
    }
    (Status::Ok, "Reading the spectator screen".into())
}

fn scanner(sc: &Value, game: &str) -> (Status, String) {
    if sc["demo"].as_bool().unwrap_or(false) {
        return (Status::Warn, "Playing the demo, not the game".into());
    }
    let st = text(&sc["status"]);
    let low = st.to_lowercase();
    if st.is_empty() {
        return (Status::Warn, format!("Waiting for {game}"));
    }
    if ["needs windows", "error", "failed"].iter().any(|w| low.contains(w)) {
        return (Status::Bad, st);
    }
    if ["looking for", "minimised", "no screens"].iter().any(|w| low.contains(w)) {
        return (Status::Warn, st);
    }
    match sc["fps"].as_f64() {
        Some(fps) if fps > 0.0 => (Status::Ok, format!("{st} · {fps} reads/s")),
        _ => (Status::Ok, st),
    }
}

fn reader_rl(st: &Value) -> (Status, String) {
    let app = &st["app"];
    match app["source"].as_str() {
        Some("demo") => (Status::Warn, "Playing the demo, not the game".into()),
        Some("observer") => (Status::Ok, "Getting the match from the Observer PC".into()),
        Some("game") => (Status::Ok, "Connected to Rocket League's Stats API".into()),
        _ => {
            let err = text(&app["stats"]["error"]);
            let tail = if err.is_empty() {
                " (is the game open with the Stats API on?)".to_string()
            } else {
                format!(": {err}")
            };
            (Status::Warn, format!("Not connected to Rocket League's Stats API{tail}"))
        }
    }
}

fn reader_lol(st: &Value) -> (Status, String) {
    if st["app"]["mode"] == "demo" {
        (Status::Warn, "Playing the demo game, not the live one".into())
    } else if st["detail"]["connected"].as_bool().unwrap_or(false) {
        (Status::Ok, "Reading the live game (Live Client API)".into())
    } else {
        (Status::Warn, "No live game yet (the League client isn't spectating a game)".into())
    }
}

fn reader_ow(st: &Value) -> (Status, String) {
    let status = st["screen_read"]["status"].as_str().unwrap_or("Off");
    if status.eq_ignore_ascii_case("off") {
        (Status::Warn, "The scoreboard reader is off (scores are typed in)".into())
    } else {
        (Status::Ok, status.to_string())
    }
}

/// Cam links typed for the players (VAL, CoD, R6), or None for games without them.
pub fn cams(game: &str, st: &Value) -> Option<(Status, String)> {
    let (links, pubs) = match game {
        "val" => (&st["cams"]["links"], &st["cams"]["publishers"]),
        "cod" | "r6" => (&st["links"], &st["cams"]),
        _ => return None,
    };
    if !st["config"]["cams"]["enabled"].as_bool().unwrap_or(true) {
        return Some((Status::Off, "Cams are switched off".into()));
    }
    let shown = |v: &Value| -> Vec<Value> {
        v.as_array()
            .into_iter()
            .flatten()
            .filter(|c| c.is_object() && !c["hidden"].as_bool().unwrap_or(false))
            .cloned()
            .collect()
    };
    let links = shown(links);
    let live = shown(pubs);
    let good: Vec<&Value> = links.iter().filter(|c| !text(&c["link"]).is_empty()).collect();
    let broken: Vec<String> = links
        .iter()
        .filter(|c| text(&c["link"]).is_empty())
        .map(|c| {
            let r = text(&c["riot_id"]);
            if r.is_empty() {
                text(&c["name"])
            } else {
                r
            }
        })
        .collect();
    if good.is_empty() && live.is_empty() {
        return Some((Status::Warn, "No cam links yet: paste each player's VDO.Ninja link".into()));
    }
    if !broken.is_empty() {
        let names: Vec<String> = broken.into_iter().take(3).collect();
        return Some((Status::Warn, format!("{} linked; not a web address for {}", good.len(), names.join(", "))));
    }
    let mut t = format!("{} cam link{}", good.len(), if good.len() == 1 { "" } else { "s" });
    if !live.is_empty() {
        t += &format!(", {} player cam{} connected", live.len(), if live.len() == 1 { "" } else { "s" });
    }
    Some((Status::Ok, t))
}

/// Multistream's relay: OBS's stream coming in, and the platforms' keys.
pub fn relay(st: &Value) -> Vec<Check> {
    let g = "Multistream";
    let ing = &st["relay"]["ingest"];
    let mut out = vec![match ing["status"].as_str() {
        Some("live") => Check::new(
            Status::Ok,
            "stream:ingest",
            g,
            "OBS stream coming in",
            format!("{:.1} Mbps", ing["kbps"].as_f64().unwrap_or(0.0) / 1000.0),
            Some(("Open", "stream")),
        ),
        Some("error") => {
            Check::new(Status::Bad, "stream:ingest", g, "Relay", text(&ing["error"]), Some(("Open", "stream")))
        }
        _ => Check::new(
            Status::Warn,
            "stream:ingest",
            g,
            "OBS stream coming in",
            "Waiting for OBS's stream",
            Some(("Open", "stream")),
        ),
    }];
    let dests: Vec<&Value> = st["destinations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["enabled"].as_bool().unwrap_or(false))
        .collect();
    let name = |d: &Value| {
        let n = text(&d["name"]);
        if n.is_empty() {
            text(&d["platform"])
        } else {
            n
        }
    };
    let missing: Vec<String> = dests.iter().filter(|d| !text(&d["missing"]).is_empty()).map(|d| name(d)).collect();
    out.push(if dests.is_empty() {
        Check::new(Status::Warn, "stream:dest", g, "Platforms", "None switched on", Some(("Add stream keys", "stream")))
    } else if !missing.is_empty() {
        Check::new(
            Status::Bad,
            "stream:dest",
            g,
            "Platforms",
            format!("Missing a stream key or server: {}", missing.join(", ")),
            Some(("Add stream keys", "stream")),
        )
    } else {
        Check::new(
            Status::Ok,
            "stream:dest",
            g,
            "Platforms",
            dests.iter().map(|d| name(d)).collect::<Vec<_>>().join(", "),
            Some(("Open", "stream")),
        )
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fonts() {
        let fonts = vec![
            json!({"postscript": "Gotham-Bold", "family": "Gotham", "aliases": ["Gotham Bold"]}),
            json!({"postscript": "BioSans-Bold", "adobe": true, "local": ["Bio Sans Bold"]}),
        ];
        let (low, adobe) = font_names(&fonts);
        assert_eq!(font_state("Gotham-Bold", &low, &adobe), FontState::Found);
        assert_eq!(font_state("BioSans-Bold", &low, &adobe), FontState::Found);
        assert_eq!(font_state("OpenSauceOne-Bold", &low, &adobe), FontState::Found);
        assert_eq!(font_state("Gotham-Medium", &HashSet::new(), &HashSet::new()), FontState::StandIn("Montserrat"));
        assert_eq!(font_state("DIN2014-Bold", &low, &adobe), FontState::Missing);
        let p = json!({"compositions": [{"name": "Footer", "layers": [{"type": "text", "font": "DIN2014-Bold"}, {"type": "rect"}]},
                                         {"name": "Off", "layers": [{"type": "text", "font": "X", "visible": false}]}]});
        assert_eq!(
            fonts_used(&p).into_iter().collect::<Vec<_>>(),
            vec![("DIN2014-Bold".to_string(), vec!["Footer".to_string()])]
        );
    }

    #[test]
    fn watchers() {
        assert_eq!(kind_of_watcher("Chrome/127 OBS/31.0.2", "http://pc:8782/output"), Watcher::Obs);
        assert_eq!(kind_of_watcher("Edg/1", "http://pc:8782/output?bus=program&monitor=1"), Watcher::Monitor);
        assert_eq!(kind_of_watcher("Chrome", "http://pc:8782/control"), Watcher::Control);
        assert_eq!(kind_of_watcher("Chrome", "http://pc:8782/output"), Watcher::Browser);
    }

    #[test]
    fn readers() {
        let ok = json!({"app": {"reader": {"available": true, "enabled": true, "status": "reading", "age": 1, "health": {"warn": false}}}});
        assert_eq!(reader("val", &ok).unwrap().0, Status::Ok);
        assert_eq!(reader("val", &json!({"app": {"reader": {"enabled": false}}})).unwrap().0, Status::Bad);
        assert_eq!(
            reader("val", &json!({"app": {"reader": {"enabled": true, "status": "vALORANT isn't open"}}})).unwrap(),
            (Status::Warn, "VALORANT isn't open".to_string())
        );
        assert_eq!(reader("cod", &json!({"scanner": {"status": "Looking for the window"}})).unwrap().0, Status::Warn);
        assert_eq!(
            reader("cod", &json!({"scanner": {"status": "Reading the game needs Windows"}})).unwrap().0,
            Status::Bad
        );
        assert_eq!(reader("rl", &json!({"app": {"source": "game"}})).unwrap().0, Status::Ok);
        assert_eq!(
            reader("lol", &json!({"app": {"mode": "live"}, "detail": {"connected": true}})).unwrap().0,
            Status::Ok
        );
        assert!(reader("smash", &json!({})).is_none());
    }

    #[test]
    fn cams_and_relay() {
        let none = json!({"config": {"cams": {"enabled": true}}, "cams": {"links": [], "publishers": []}});
        assert_eq!(cams("val", &none).unwrap().0, Status::Warn);
        let one = json!({"config": {"cams": {}}, "cams": {"links": [{"riot_id": "A#1", "link": "https://vdo.ninja/?view=a"}]}});
        assert_eq!(cams("val", &one).unwrap(), (Status::Ok, "1 cam link".to_string()));
        assert_eq!(cams("cod", &json!({"config": {"cams": {"enabled": false}}})).unwrap().0, Status::Off);
        let r = relay(&json!({"relay": {"ingest": {"status": "live", "kbps": 6000}},
                              "destinations": [{"enabled": true, "name": "Twitch", "missing": ""}]}));
        assert_eq!(r.iter().map(|c| c.status).collect::<Vec<_>>(), vec![Status::Ok, Status::Ok]);
        let sum = summary(&r);
        assert_eq!(sum["ready"], true);
        assert_eq!(sum["counts"]["ok"], 2);
    }
}
