//! Port of apps/hudbuilder/hudbuilder/embed.py: HUD Builder inside a game HUD
//! app (League, VALORANT, CoD, Rocket League, Smash, Overwatch, Rainbow
//! Six): the app's "Custom design" page. Its designs read the app's own data,
//! so they need no GFX Engine.
//!
//! The library API for the game HUD ports:
//!
//! ```ignore
//! use scc_hudbuilder::embed;
//! let builder = embed::start(embed::Options {
//!     game: "lol".into(), title: "League HUD".into(),
//!     snapshot: Arc::new(move || app.engine_snapshot()),   // what the app sends the GFX Engine
//!     data_dir: data_dir.clone(),                           // the game HUD's data folder
//!     port: None,                                           // PORTS[game]
//!     host_url: embed::HostUrl::Fixed(format!("http://127.0.0.1:{}", port)),
//! });
//! // builder: Option<Arc<HudBuilderApp>> (None when its port is taken: logged)
//! embed::url(builder.as_deref());          // "http://localhost:8810/" or ""
//! embed::open_window(builder.as_deref(), "Custom design")?;   // the browser (the app's window host may open it instead)
//! // when the game HUD stops: builder.stop()
//! ```
//!
//! `snapshot()` is `{"fields": {...}, "series": {"left": {"name", "short",
//! "score", "color", "logo"?}, "right": ..., "best_of"}, "event"?, "stage"?}`,
//! so a design shows {{League HUD!KILLS LEFT}} and {{Global!Left name}}
//! exactly as in HUD Builder and the GFX Engine. Its files are in
//! `<data_dir>/hud-builder/` (config.json, huds/); Appearance is the game
//! HUD's own (`<data_dir>/appearance.json`).

use crate::app::{self, Feed, HudBuilderApp};
use crate::log;
use parking_lot::Mutex;
use regex::Regex;
use scc_core::pyjson;
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// `PORTS`: each game's Custom design port (8816 for any other).
pub const PORTS: [(&str, u16); 7] =
    [("lol", 8810), ("valorant", 8811), ("cod", 8812), ("rl", 8813), ("smash", 8814), ("overwatch", 8815), ("r6", 8817)];

pub fn port_of(game: &str) -> u16 {
    PORTS.iter().find(|(g, _)| *g == game).map(|(_, p)| *p).unwrap_or(8816)
}

/// The host app's address (its pictures' base): fixed, or asked each time.
#[derive(Clone)]
pub enum HostUrl {
    Fixed(String),
    Call(Arc<dyn Fn() -> String + Send + Sync>),
}

impl HostUrl {
    pub fn get(&self) -> String {
        match self {
            HostUrl::Fixed(s) => s.clone(),
            HostUrl::Call(f) => f(),
        }
    }
}

/// What the app sends the GFX Engine; an Err is logged (the app's data can't
/// take the builder down).
pub type SnapshotFn = Arc<dyn Fn() -> Result<Value, String> + Send + Sync>;

/// The `embed` dict: {"game", "title", "snapshot", "host_url"}.
#[derive(Clone)]
pub struct Embed {
    pub game: String,
    pub title: String,
    pub snapshot: SnapshotFn,
    pub host_url: HostUrl,
}

fn pic_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)^(https?:|data:|\{\{)").unwrap())
}

fn is_pic_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)\.(png|jpe?g|webp|gif|svg)(\?.*)?$").unwrap())
}

/// `_pic(value, base)`.
fn pic(value: &str, base: &str) -> String {
    if value.is_empty() || pic_re().is_match(value) || base.is_empty() {
        return value.to_string();
    }
    format!("{}/{}", base.trim_end_matches('/'), value.trim_start_matches('/'))
}

fn s_or(v: Option<&Value>) -> String {
    match v {
        Some(x) if pyjson::truthy(x) => pyjson::py_str(x),
        _ => String::new(),
    }
}

/// Python `int(x or 0)` of a JSON value (a number or a numeric string).
fn int_of(v: Option<&Value>, default: i64) -> Result<i64, String> {
    match v {
        Some(x) if pyjson::truthy(x) => match x {
            Value::Number(n) => Ok(n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0).trunc() as i64)),
            Value::Bool(b) => Ok(*b as i64),
            Value::String(s) => s.trim().parse::<i64>().map_err(|_| format!("invalid literal for int() with base 10: '{}'", s)),
            _ => Err("int() argument must be a string, a bytes-like object or a real number".into()),
        },
        _ => Ok(default),
    }
}

/// `tables(source, snap, base)`: {source: the app's fields, "Global": its teams}.
pub fn tables(source: &str, snap: &Value, base: &str) -> Result<Map<String, Value>, String> {
    let empty = Map::new();
    let snap_o = snap.as_object().unwrap_or(&empty);
    let fields = snap_o.get("fields").filter(|f| pyjson::truthy(f)).and_then(Value::as_object).unwrap_or(&empty);
    let mut rows = vec![json!(["Field", "Value"])];
    for (k, v) in fields {
        let v = if v.is_null() { String::new() } else { pyjson::py_str(v) };
        let v = if is_pic_re().is_match(&v) { pic(&v, base) } else { v };
        rows.push(json!([k, v]));
    }
    let series = snap_o.get("series").filter(|f| pyjson::truthy(f)).and_then(Value::as_object).unwrap_or(&empty);
    let best_of = int_of(series.get("best_of"), 3)?;
    let mut g = vec![json!(["Field", "Value"]), json!(["Best of", best_of.to_string()])];
    let mut played = 0;
    for side in ["left", "right"] {
        let t = series.get(side).filter(|f| pyjson::truthy(f)).and_then(Value::as_object).unwrap_or(&empty);
        let s = if side == "left" { "Left" } else { "Right" };
        let score = int_of(t.get("score"), 0)?;
        played += score;
        g.push(json!([format!("{s} name"), s_or(t.get("name"))]));
        g.push(json!([format!("{s} short"), s_or(t.get("short"))]));
        g.push(json!([format!("{s} logo"), pic(&s_or(t.get("logo")), base)]));
        g.push(json!([format!("{s} color"), s_or(t.get("color"))]));
        g.push(json!([format!("{s} score"), score.to_string()]));
        for n in 1..5 {
            g.push(json!([format!("{s} won {n}"), if score >= n { "1" } else { "" }]));
        }
    }
    for n in 1..5 {
        g.push(json!([format!("Game box {n}"), if n <= (best_of + 1).div_euclid(2) { "1" } else { "" }]));
    }
    g.push(json!(["Game", (played + 1).to_string()]));
    g.push(json!(["Event", s_or(snap_o.get("event"))]));
    g.push(json!(["Stage", s_or(snap_o.get("stage"))]));
    let mut out = Map::new();
    out.insert(source.to_string(), Value::Array(rows));
    out.insert("Global".into(), Value::Array(g));
    Ok(out)
}

/// `LocalFeed(embed, on_change)`: the host app's data, read a few times a
/// second (the same face as the engine feed).
pub struct LocalFeed {
    embed: Embed,
    on_change: Box<dyn Fn() + Send + Sync>,
    every: f64,
    state: Mutex<(Map<String, Value>, Option<String>, String)>,
    stop: AtomicBool,
    wake: (Mutex<bool>, parking_lot::Condvar),
}

impl LocalFeed {
    pub fn new(embed: Embed, on_change: impl Fn() + Send + Sync + 'static) -> Arc<LocalFeed> {
        Arc::new(LocalFeed {
            embed,
            on_change: Box::new(on_change),
            every: 0.2,
            state: Mutex::new((Map::new(), None, String::new())),
            stop: AtomicBool::new(false),
            wake: (Mutex::new(false), parking_lot::Condvar::new()),
        })
    }

    /// `read()`: true when the data changed.
    pub fn read(&self) -> bool {
        let base = self.embed.host_url.get();
        let got = (self.embed.snapshot)().and_then(|snap| tables(&self.embed.title, &snap, &base));
        let mut st = self.state.lock();
        let t = match got {
            Ok(t) => t,
            Err(e) => {
                if st.2 != e {
                    log().warn(format!("HUD Builder: couldn't read the HUD's data ({})", e));
                }
                st.2 = e;
                return false;
            }
        };
        let key = pyjson::dumps(&sorted(&Value::Object(t.clone())));
        if Some(&key) == st.1.as_ref() {
            return false;
        }
        st.1 = Some(key);
        st.0 = t;
        true
    }
}

fn sorted(v: &Value) -> Value {
    match v {
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            Value::Object(keys.into_iter().map(|k| (k.clone(), sorted(&o[k]))).collect())
        }
        Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
        x => x.clone(),
    }
}

impl Feed for LocalFeed {
    fn start(self: Arc<Self>) {
        std::thread::Builder::new()
            .name("hud-builder-data".into())
            .spawn(move || loop {
                {
                    let mut w = self.wake.0.lock();
                    if !*w {
                        self.wake.1.wait_for(&mut w, Duration::from_secs_f64(self.every));
                    }
                }
                if self.stop.load(Ordering::SeqCst) {
                    return;
                }
                if self.read() {
                    (self.on_change)();
                }
            })
            .expect("thread");
    }

    fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        *self.wake.0.lock() = true;
        self.wake.1.notify_all();
    }

    fn reconnect(&self) {}

    fn tables(&self) -> Map<String, Value> {
        self.state.lock().0.clone()
    }

    fn status(&self) -> Value {
        let mut feeds = Map::new();
        feeds.insert(self.embed.title.clone(), json!({"game": self.embed.game, "age": 0}));
        json!({"url": self.embed.host_url.get(), "connected": true, "error": "", "name": self.embed.title,
               "version": "", "feeds": feeds})
    }
}

/// What `start` takes.
pub struct Options {
    pub game: String,
    pub title: String,
    pub snapshot: SnapshotFn,
    /// The game HUD's data folder (the builder's files go in hud-builder/ in it).
    pub data_dir: PathBuf,
    /// None: `PORTS[game]` (8816 for another game).
    pub port: Option<u16>,
    pub host_url: HostUrl,
}

/// `start(game, title, snapshot, data_dir, port, host_url)`: the built-in HUD
/// Builder (its own little web server). None when its port is taken (logged).
pub fn start(o: Options) -> Option<Arc<HudBuilderApp>> {
    let folder = o.data_dir.join("hud-builder");
    let _ = std::fs::create_dir_all(&folder);
    let config = crate::config::open(&folder.join("config.json"));
    let port = o.port.filter(|p| *p != 0).unwrap_or_else(|| port_of(&o.game));
    if let Err(e) = config.update(&json!({"http_port": port})) {
        log().warn(format!("Custom design (HUD Builder) couldn't save its settings: {}", e));
    }
    let embed = Embed { game: o.game, title: o.title, snapshot: o.snapshot, host_url: o.host_url };
    let app = HudBuilderApp::new(config, folder.join("huds"), Some(embed), o.data_dir.clone(), crate::config::web_dir());
    app.read_local();
    if let Err(e) = app::start(&app) {
        log().warn(format!(
            "Custom design (HUD Builder) couldn't start on port {}: {}",
            port,
            scc_shared::enginelink::py_oserror(&e)
        ));
        app.stop();
        return None;
    }
    Some(app)
}

/// `url(app)`: "http://localhost:<port>/", or "" when it isn't running.
pub fn url(app: Option<&HudBuilderApp>) -> String {
    match app.and_then(|a| a.server_port()) {
        Some(p) => format!("http://localhost:{}/", p),
        None => String::new(),
    }
}

/// `open_window(app, title)`: the Custom design page: a window of the app's
/// own (the app's window host, 1440x900 on black), else the browser.
pub fn open_window(app: Option<&HudBuilderApp>, title: &str) -> Result<String, String> {
    let address = url(app);
    if address.is_empty() {
        return Err("Custom design isn't running (its port may be taken: see the log)".into());
    }
    if let Some(host) = scc_core::window::host() {
        let port = app.and_then(|a| a.server_port()).unwrap_or(0);
        host.open(scc_core::window::WindowSpec {
            id: format!("hudbuilder-custom-{}", port),
            title: title.to_string(),
            url: address.clone(),
            size: (1440, 900),
            background: Some((0, 0, 0)),
            ..Default::default()
        });
        return Ok(address);
    }
    log().info("Custom design: opening it in the browser (no window library)".to_string());
    open_browser(&address);
    Ok(address)
}

/// `webbrowser.open(url)`.
pub fn open_browser(url: &str) {
    #[cfg(windows)]
    let r = {
        use std::os::windows::process::CommandExt;
        // (rundll32's FileProtocolHandler: the default browser, no console window flashing)
        std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).creation_flags(0x0800_0000).spawn()
    };
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(e) = r {
        log().warn(format!("Couldn't open the browser: {}", e));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_tables() {
        // test_hud_builder.test_embedded_tables
        let snap = json!({"fields": {"KILLS LEFT": 5, "LOGO LEFT": "assets/logos/a.png"},
                          "series": {"left": {"name": "Blue", "short": "BLU", "score": 1, "logo": "assets/logos/a.png"},
                                     "right": {"name": "Red", "short": "RED", "score": 0}, "best_of": 3}});
        let t = tables("League HUD", &snap, "http://127.0.0.1:8777").unwrap();
        let rows = t["League HUD"].as_array().unwrap();
        assert!(rows.contains(&json!(["KILLS LEFT", "5"])));
        assert!(rows.contains(&json!(["LOGO LEFT", "http://127.0.0.1:8777/assets/logos/a.png"])));
        let g: std::collections::HashMap<String, String> = t["Global"].as_array().unwrap()[1..]
            .iter()
            .map(|r| (r[0].as_str().unwrap().to_string(), r[1].as_str().unwrap().to_string()))
            .collect();
        assert_eq!(
            (g["Left name"].as_str(), g["Left won 1"].as_str(), g["Right won 1"].as_str(), g["Game box 2"].as_str(), g["Game box 3"].as_str(), g["Game"].as_str()),
            ("Blue", "1", "", "1", "", "2")
        );
        assert_eq!(g["Left logo"], "http://127.0.0.1:8777/assets/logos/a.png");
        let snap2 = snap.clone();
        let feed = LocalFeed::new(
            Embed { game: "lol".into(), title: "League HUD".into(), snapshot: Arc::new(move || Ok(snap2.clone())), host_url: HostUrl::Fixed(String::new()) },
            || {},
        );
        assert!(feed.read());
        assert!(!feed.read());
    }
}
