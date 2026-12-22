//! Port of sccbe/app.py: the shell: the top bar, Home and Settings pages
//! (web/), and the parts switched on for this PC. Serves
//! http://127.0.0.1:8770/ for the app window.
//!
//! A browser on another PC (or a browser tab on this one) reaches these
//! pages through the GFX Engine's port (http://<pc>:8782/sccbe/), which adds
//! `X-SCCBE-Remote`: the address that browser used. It gets the top bar,
//! Control with its run of show, and the engine's pages: not this PC's
//! settings, parts or updates. Bitfocus Companion on another PC comes the
//! same way (/sccbe/api/companion).

use crate::companion::Companion;
use crate::config::{self, control_pc_url, Settings};
use crate::log::{lines, log};
use crate::parts::{self, Part};
use crate::perfmon::Monitor;
use crate::ros::{self, graphic_rows, read_doc, rows_json, RunOfShow};
use crate::updater::{Paths, Updater};
use crate::{network, rosnet};
use parking_lot::Mutex;
use regex::Regex;
use scc_core::http::{Req, Resp, Server};
use scc_core::pyjson::{self, truthy};
use scc_core::signal::Signal;
use scc_shared::remoteaccess;
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// `int(x)` the Python way, with its error message.
pub fn py_int_arg(v: &Value) -> Result<i64, String> {
    if let Some(i) = ros::py_int(v) {
        return Ok(i);
    }
    Err(match v {
        Value::String(s) => format!("invalid literal for int() with base 10: {}", ros::py_repr(&json!(s))),
        Value::Number(_) => "cannot convert float NaN to integer".into(),
        other => format!(
            "int() argument must be a string, a bytes-like object or a real number, not '{}'",
            match other {
                Value::Null => "NoneType",
                Value::Array(_) => "list",
                _ => "dict",
            }
        ),
    })
}

/// The open tournament (for the top bar's tournament chip): its name and logo's address.
pub fn tournament_of(state: &Value, base: &str) -> Value {
    let t = state.get("tournaments").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    let list = t.get("tournaments").and_then(Value::as_array).cloned().unwrap_or_default();
    let active = t.get("active").cloned().unwrap_or(Value::Null);
    let Some(cur) = list.iter().find(|x| x.get("id").cloned().unwrap_or(Value::Null) == active) else { return Value::Null };
    let logo = ros::pys(cur.get("logo").unwrap_or(&Value::Null));
    let logo = fix_logo(&logo, base);
    json!({"id": cur["id"], "name": ros::pys(cur.get("name").unwrap_or(&Value::Null)), "logo": logo, "count": list.len()})
}

fn fix_logo(logo: &str, base: &str) -> String {
    if !logo.is_empty() && !logo.starts_with("http:") && !logo.starts_with("https:") && !logo.starts_with("data:") {
        format!("{}/{}", base, logo.trim_start_matches('/'))
    } else {
        logo.to_string()
    }
}

struct EngineCache {
    t: f64,
    data: Option<Value>,
    base: String,
}

pub struct Shell {
    pub settings: Settings,
    pub updater: Arc<Updater>,
    engine: Mutex<EngineCache>,
    pub ros: Arc<RunOfShow>,
    pub companion: Companion,
    pub perf: Arc<Monitor>,
    pub httpd: Mutex<Option<Server>>,
    pub ros_net: Mutex<Option<Server>>,
    pub port: Mutex<u16>,
    stopping: Signal,
    stopped: AtomicBool,
}

impl Shell {
    pub fn new(settings: Settings) -> Arc<Shell> {
        let data = config::data_dir();
        let updater = Arc::new(Updater::new(Paths::for_app(&config::app_dir())));
        let shell = Arc::new_cyclic(|me| Shell {
            settings,
            updater,
            engine: Mutex::new(EngineCache { t: f64::NEG_INFINITY, data: None, base: String::new() }),
            ros: Arc::new(RunOfShow::open(data.join("shell").join("run-of-show.json"))),
            companion: Companion::new(me.clone()),
            perf: Arc::new(Monitor::new(data.join("shell").join("perf"))),
            httpd: Mutex::new(None),
            ros_net: Mutex::new(None),
            port: Mutex::new(0),
            stopping: Signal::new(),
            stopped: AtomicBool::new(false),
        });
        // No updating or going back while a part says a match is on.
        shell.updater.set_busy(Arc::new(|| Ok(busy())));
        shell.share_ros_with_workspaces();
        shell
    }

    /// A workspace exported from the GFX Engine (Home > Export) takes this
    /// PC's run of show templates along; importing one adds the templates
    /// this PC hasn't got (one with a name that's here but different comes
    /// in as "Name 2"; nothing here is replaced).
    fn share_ros_with_workspaces(&self) {
        use scc_gfxengine::wsshare;
        let ros = self.ros.clone();
        let export: wsshare::ExportFn = Arc::new(move || {
            let st = ros.state(None);
            let ts = st["templates"].as_array().cloned().unwrap_or_default();
            Ok(if ts.is_empty() { Value::Null } else { crate::ros::export_doc(&ts, &crate::rosnet::pc_name()) })
        });
        let ros = self.ros.clone();
        let bring: wsshare::ImportFn = Arc::new(move |data: &Value| {
            let templates = crate::ros::read_doc(data)?;
            // (the same template, maybe kept as "Name 2" by an earlier import: not again)
            let strip = |t: &Value| {
                let mut c = crate::ros::clean_template(t);
                if let Some(o) = c.as_object_mut() {
                    o.remove("id");
                    o.remove("name");
                }
                c
            };
            let have: Vec<Value> = ros.state(None)["templates"].as_array().map(|a| a.iter().map(strip).collect()).unwrap_or_default();
            let new: Vec<Value> = templates.into_iter().filter(|t| !have.contains(&strip(t))).collect();
            if new.is_empty() {
                return Ok(json!({"added": [], "replaced": []}));
            }
            ros.import_templates(&new, "keep", "")
        });
        wsshare::register_extra("run_of_show", export, bring);
    }

    /// Does this game HUD run as a program of its own (Settings)?
    pub fn separate(&self, part: Option<&Part>) -> bool {
        let s = self.settings.get();
        if let Some(p) = part {
            if !p.is_hud() {
                return false;
            }
        }
        if truthy(&s["separate_huds"]) {
            return true;
        }
        match part {
            Some(p) => s.get("own_program").and_then(|o| o.get(p.key)).map(truthy).unwrap_or(false),
            None => false,
        }
    }

    // --- parts ---------------------------------------------------------------

    fn start_part(&self, part: &'static Part) {
        if let Err(e) = network::open_once(&self.settings, part) {
            log(format!("Network: {}", e), "warn");
        }
        part.start(self.separate(Some(part)));
    }

    /// Start every part switched on in Settings (in the background).
    pub fn start_parts(&self) {
        let s = self.settings.get();
        if !truthy(&s["setup_done"]) {
            return; // first start: "What does this PC do?" decides
        }
        for part in parts::shown() {
            if s["parts"].get(part.key).map(truthy).unwrap_or(false) {
                self.start_part(part);
            }
        }
    }

    fn part_of(key: &Value) -> Result<&'static Part, String> {
        key.as_str().and_then(parts::by_key).ok_or_else(|| format!("No part called {}", pyjson::py_str(key)))
    }

    pub fn set_part(&self, key: &str, on: bool) -> Result<(), String> {
        self.set_part_v(&json!(key), on)
    }

    fn set_part_v(&self, key: &Value, on: bool) -> Result<(), String> {
        let part = Self::part_of(key)?;
        if on && !parts::shown().any(|p| p.key == part.key) {
            return Err(format!("No part called {}", part.key));
        }
        self.settings.update(&json!({"parts": {part.key: on}})).map_err(|e| crate::net::py_oserror(&e))?;
        if on {
            self.start_part(part);
        } else {
            std::thread::spawn(move || part.stop());
        }
        Ok(())
    }

    pub fn restart_part(self: &Arc<Self>, key: &str) -> Result<(), String> {
        let part = Self::part_of(&json!(key))?;
        let me = self.clone();
        std::thread::spawn(move || {
            part.stop();
            me.start_part(part);
        });
        Ok(())
    }

    /// Settings > Folders: brings in the old apps' data again (or from
    /// folder). The parts that use it stop while it's copied.
    pub fn import_old(&self, folder: &str) -> Value {
        let on: Vec<&'static Part> = parts::all().iter().filter(|p| matches!(p.status(), "on" | "starting")).collect();
        for p in &on {
            p.stop();
        }
        let extra: Vec<String> = if folder.is_empty() { vec![] } else { vec![folder.to_string()] };
        let r = crate::migrate::run(&config::data_dir(), &extra, true);
        for p in on {
            self.start_part(p);
        }
        r
    }

    /// The game HUDs that are running (or just these), started again.
    pub fn restart_games(self: &Arc<Self>, keys: Option<&[String]>) {
        for part in parts::all() {
            if part.is_hud()
                && matches!(part.status(), "on" | "starting" | "error")
                && keys.map(|k| k.iter().any(|x| x == part.key)).unwrap_or(true)
            {
                let _ = self.restart_part(part.key);
            }
        }
    }

    /// First start (or Settings > This PC's role): what the PC does.
    pub fn setup(&self, body: &Value) -> Result<(), String> {
        let role = body.get("role").filter(|v| truthy(v)).cloned().unwrap_or(json!("control"));
        let role_s = role.as_str().unwrap_or("");
        let role_parts = config::role(role_s);
        if role_parts.is_none() && role_s != "custom" {
            return Err(format!("Unknown role {}", pyjson::py_str(&role)));
        }
        let mut want: Map<String, Value> = self.settings.key("parts").as_object().cloned().unwrap_or_default();
        if let Some(Value::Object(r)) = &role_parts {
            for (k, v) in r {
                want.insert(k.clone(), v.clone());
            }
        }
        if let Some(Value::Object(p)) = body.get("parts") {
            for (k, on) in p {
                if parts::by_key(k).is_some() {
                    want.insert(k.clone(), json!(truthy(on)));
                }
            }
        }
        let mut changes = json!({"role": role, "parts": want, "setup_done": true});
        if body.get("name").is_some() {
            let n = ros::pys(&body["name"]);
            changes["name"] = json!(n.chars().take(40).collect::<String>());
        }
        if let Some(c) = body.get("control_pc") {
            changes["control_pc"] = json!(control_pc_url(&ros::pys(c))?);
        }
        self.settings.update(&changes).map_err(|e| crate::net::py_oserror(&e))?;
        for part in parts::shown() {
            if want.get(part.key).map(truthy).unwrap_or(false) {
                self.start_part(part);
            } else if part.status() != "off" {
                std::thread::spawn(move || part.stop());
            }
        }
        Ok(())
    }

    pub fn stop(&self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        self.stopping.bump();
        for part in parts::all().iter().rev() {
            if part.status() != "off" {
                part.stop();
            }
        }
        if let Some(s) = self.ros_net.lock().take() {
            s.stop();
        }
        if let Some(s) = self.httpd.lock().take() {
            s.stop();
        }
    }

    // --- the GFX Engine this PC uses (its own, or the Control PC's) ------------

    /// (address the window uses, is_remote).
    pub fn engine_base(&self) -> (String, bool) {
        let engine = parts::by_key("engine").expect("engine");
        if self.settings.key("parts").get("engine").map(truthy).unwrap_or(false) || engine.status() != "off" {
            return (format!("http://127.0.0.1:{}", engine.port()), false);
        }
        (ros::pys(&self.settings.key("control_pc")), true)
    }

    pub fn forget_engine(&self) {
        self.engine.lock().data = None;
    }

    /// Tonight's match and what's on air, from the engine (cached 2 s).
    pub fn engine_summary(&self) -> Value {
        let (base, remote) = self.engine_base();
        {
            let c = self.engine.lock();
            if let Some(d) = &c.data {
                if scc_core::util::monotonic() - c.t < 2.0 && c.base == base {
                    return d.clone();
                }
            }
        }
        let mut out = json!({"base": base, "remote": remote, "ok": false});
        if !base.is_empty() {
            match crate::net::get_json(&format!("{}/api/state", base), 1.5) {
                Ok(s) => summarise_engine(&mut out, &s, &base),
                Err(e) => out["error"] = json!(e.to_string()),
            }
        }
        *self.engine.lock() = EngineCache { t: scc_core::util::monotonic(), data: Some(out.clone()), base };
        out
    }

    fn engine_headers(&self, ctype: &'static str) -> Vec<(String, String)> {
        let mut h = vec![("Content-Type".to_string(), ctype.to_string())];
        let key = ros::pys(&self.settings.key("control_pc_key"));
        if !key.is_empty() {
            h.push(("X-SCC-Key".into(), key)); // (the Control PC's engine can ask for its pairing code)
        }
        h
    }

    fn engine_err(base: &str, e: crate::net::Error) -> String {
        match &e {
            crate::net::Error::Http { code, .. } => e.error_text().unwrap_or_else(|| format!("The GFX Engine said {}", code)),
            crate::net::Error::Net(m) => format!("Can't reach the GFX Engine at {} ({})", base, m),
        }
    }

    /// Ask the GFX Engine this PC uses: its answer, open.
    pub fn engine_open(&self, path: &str, body: Option<&[u8]>, timeout: f64, raw: bool, filename: &str) -> Result<crate::net::Reply, String> {
        let (base, _) = self.engine_base();
        if base.is_empty() {
            return Err("No GFX Engine: switch it on, or set the Control PC in Settings".into());
        }
        let mut headers = self.engine_headers(if raw { "application/octet-stream" } else { "application/json" });
        if raw {
            headers.push(("X-Filename".into(), filename.to_string()));
        }
        let h: Vec<(&str, &str)> = headers.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let send = match body {
            Some(b) => crate::net::Send::Bytes(b),
            None => crate::net::Send::None,
        };
        let method = if body.is_some() { "POST" } else { "GET" };
        crate::net::open(crate::net::direct(), method, &format!("{}{}", base, path), send, &h, timeout).map_err(|e| Self::engine_err(&base, e))
    }

    /// Ask the GFX Engine this PC uses (its own or the Control PC's).
    pub fn engine_call(&self, path: &str, body: Option<&Value>, timeout: f64) -> Result<Value, String> {
        let data = body.map(pyjson::dumps);
        let (base, _) = self.engine_base();
        let r = self.engine_open(path, data.as_deref().map(str::as_bytes), timeout, false, "")?;
        let bytes = r.bytes(256 << 20).map_err(|e| Self::engine_err(&base, e))?;
        crate::net::json_of(&bytes).map_err(|e| e.to_string())
    }

    pub fn ros_state(&self) -> Value {
        let e = self.engine_summary();
        if truthy(&e["ok"]) {
            let sched = e["schedule"].as_array().cloned().unwrap_or_default();
            self.ros.auto_apply(&sched, e.get("match").and_then(|m| m.get("best_of")).unwrap_or(&Value::Null));
        }
        let mut out = self.ros.state(None);
        out["engine"] = json!({"ok": e.get("ok").cloned().unwrap_or(json!(false)),
                               "graphics": e.get("graphics").filter(|v| truthy(v)).cloned().unwrap_or(json!([])),
                               "schedule": e.get("schedule").filter(|v| truthy(v)).cloned().unwrap_or(json!([])),
                               "match": e.get("match").cloned().unwrap_or(Value::Null)});
        out
    }

    /// Keeps this PC's GFX Engine's "Run of show" table up to date. A HUD PC
    /// using the Control PC's engine leaves it to the Control PC.
    fn feed_run_of_show(&self, every: f64) {
        let mut last: Option<Vec<(String, String)>> = None;
        let mut sent_at = f64::NEG_INFINITY;
        let mut seen = self.stopping.version();
        loop {
            let v = self.stopping.wait_past(seen, Duration::from_secs_f64(every));
            if v != seen || self.stopped.load(Ordering::SeqCst) {
                return;
            }
            seen = v;
            let (base, remote) = self.engine_base();
            if remote || base.is_empty() || parts::by_key("engine").map(|p| p.status() == "off").unwrap_or(true) {
                continue;
            }
            let rows = graphic_rows(&self.ros.show(), None);
            // (the times move while a segment runs long: sent again every 30 s)
            if last.as_ref() != Some(&rows) || scc_core::util::monotonic() - sent_at > 30.0 {
                match self.engine_call("/api/runofshow", Some(&json!({"rows": rows_json(&rows)})), 2.0) {
                    Ok(_) => {
                        last = Some(rows);
                        sent_at = scc_core::util::monotonic();
                    }
                    Err(_) => last = None, // (the engine isn't up yet: next time)
                }
            }
        }
    }

    pub fn ros_post(&self, path: &str, body: &Value) -> Result<Value, String> {
        let r = &self.ros;
        let g = |k: &str| body.get(k).cloned().unwrap_or(Value::Null);
        match path {
            "/api/ros/template" => {
                let t = body.get("template").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
                return Ok(json!({"template": r.save_template(&t)}));
            }
            "/api/ros/template/delete" => r.delete_template(&g("id")),
            "/api/ros/template/new" => {
                let game = body.get("game").filter(|v| truthy(v)).map(ros::pys).unwrap_or_else(|| "val".into());
                let bo = py_int_arg(body.get("best_of").filter(|v| truthy(v)).unwrap_or(&json!(3)))?;
                return Ok(json!({"template": r.save_template(&ros::starter_template(&game, bo))}));
            }
            "/api/ros/apply" => {
                let e = self.engine_summary();
                let sched = e["schedule"].as_array().cloned().unwrap_or_default();
                let mut m = body
                    .get("match")
                    .filter(|v| truthy(v))
                    .cloned()
                    .or_else(|| ros::pick_match(&sched, None))
                    .unwrap_or(json!({}));
                let ebo = e.get("match").and_then(|m| m.get("best_of")).cloned().unwrap_or(Value::Null);
                if !m.get("best_of").map(truthy).unwrap_or(false) && truthy(&ebo) && m.is_object() {
                    m["best_of"] = ebo;
                }
                r.apply(&m, &g("template_id"), &g("best_of"));
            }
            "/api/ros/next" | "/api/ros/go" => {
                let show = r.show();
                if !truthy(&show) {
                    return Err("No run of show yet".into());
                }
                let e = self.engine_summary();
                let m = if truthy(&e["ok"]) { e.get("match").cloned() } else { None };
                let scores = m.filter(|m| !m.is_null()).map(|m| {
                    vec![m["left"]["score"].as_i64().unwrap_or(0), m["right"]["score"].as_i64().unwrap_or(0)]
                });
                let index = if path == "/api/ros/next" {
                    show.get("current").and_then(Value::as_i64).unwrap_or(-1) + 1
                } else {
                    py_int_arg(body.get("index").unwrap_or(&json!(-1)))?
                };
                let sc = if path == "/api/ros/next" { scores.as_deref() } else { None };
                r.go(index, sc, None)?;
            }
            "/api/ros/reset" => {
                r.reset();
            }
            "/api/ros/show" => {
                let seg = body.get("segments").filter(|v| !v.is_null());
                let start = body.get("start").filter(|v| !v.is_null());
                r.edit_show(seg, start);
            }
            "/api/ros/auto" => r.set_auto(truthy(&g("on"))),
            "/api/ros/import" => {
                // An .sccros file's text. With no mode and a name taken, nothing
                // is added yet: the page asks "replace or keep both?" first.
                let text = body.get("text").filter(|v| truthy(v)).cloned().unwrap_or(json!(""));
                let templates = read_doc(&text)?;
                let mode = body.get("mode").filter(|v| truthy(v)).map(ros::pys);
                let clashes = r.clashes(&templates);
                if mode.is_none() && !clashes.is_empty() {
                    return Ok(json!({"clashes": clashes, "names": templates.iter().map(|t| t["name"].clone()).collect::<Vec<_>>()}));
                }
                let result = r.import_templates(&templates, mode.as_deref().unwrap_or("keep"), "")?;
                let mut out = self.ros_state();
                out["imported"] = result;
                return Ok(out);
            }
            "/api/ros/send" => {
                let ids: Option<Vec<String>> = body
                    .get("ids")
                    .filter(|v| truthy(v))
                    .and_then(Value::as_array)
                    .map(|a| a.iter().map(ros::pys).collect());
                let doc = r.export(ids.as_deref(), &rosnet::pc_name())?;
                let mode = body.get("mode").filter(|v| truthy(v)).map(ros::pys).unwrap_or_else(|| "replace".into());
                let result = rosnet::send(&ros::pys(&g("to")), &doc, &mode, 6.0)?;
                let mut out = self.ros_state();
                out["sent"] = result;
                return Ok(out);
            }
            _ => return Err(format!("'{}'", path)),
        }
        Ok(self.ros_state())
    }

    // --- state -----------------------------------------------------------------

    pub fn state(&self) -> Value {
        json!({"app": {"name": "SCC Broadcast Engine", "version": crate::version::VERSION, "frozen": config::frozen(),
                       "app_dir": config::app_dir().to_string_lossy(), "data_dir": config::data_dir().to_string_lossy(),
                       "platform": platform()},
               "settings": self.settings.get(),
               "parts": parts::shown().map(|p| p.info()).collect::<Vec<_>>(),
               "engine": self.engine_summary(),
               "update": self.updater.info(),
               "imported": imported(),
               "browser": self.browser_control()})
    }

    /// Browser control (Settings > Network): its switch, this PC's code and
    /// the addresses a browser on another device opens.
    pub fn browser_control(&self) -> Value {
        let s = remoteaccess::load();
        json!({"on": s.on, "code": remoteaccess::pretty(&s.code),
               "urls": rosnet::own_addresses().iter().map(|ip| format!("http://{}:{}/", ip, rosnet::NET_PORT)).collect::<Vec<_>>(),
               "listening": self.ros_net.lock().is_some()})
    }
}

/// Why updating now would interrupt something: the first part that says so.
pub fn busy() -> Option<String> {
    for part in parts::all() {
        if let Some(reason) = part.busy() {
            return Some(format!("{}: {}", part.title, reason));
        }
    }
    None
}

/// The game HUDs on this PC a browser can open (the page on port 8771).
pub fn browser_huds() -> Vec<Value> {
    let mut out = vec![];
    for p in parts::all() {
        if !p.is_hud() || p.status() != "on" {
            continue;
        }
        let role = match crate::net::get_json(&format!("http://127.0.0.1:{}/api/state", p.port()), 1.5) {
            Ok(st) => {
                if st.get("role").is_some() {
                    st["role"].clone()
                } else {
                    st.get("app").and_then(|a| a.get("role")).cloned().unwrap_or(Value::Null)
                }
            }
            Err(_) => Value::Null,
        };
        let path = if role == json!("observer") { "/observer" } else { "/control" };
        out.push(json!({"key": p.key, "title": p.title, "port": p.port(), "role": role, "path": path}));
    }
    out
}

fn platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

fn imported() -> Value {
    let data = config::data_dir();
    let mut out = crate::migrate::last(&data);
    let backups: Vec<Value> = crate::backup::listing(&data)["backups"].as_array().cloned().unwrap_or_default().into_iter().take(10).collect();
    out["backups"] = Value::Array(backups);
    out
}

fn summarise_engine(out: &mut Value, s: &Value, base: &str) {
    let comps = s.get("project").and_then(|p| p.get("compositions")).and_then(Value::as_array).cloned().unwrap_or_default();
    let names: Map<String, Value> = comps
        .iter()
        .map(|c| (pyjson::py_str(c.get("id").unwrap_or(&Value::Null)), c.get("name").cloned().unwrap_or(Value::Null)))
        .collect();
    let live = s.get("live").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    let gl = s.get("global").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    let team = |side: &str| -> Value {
        let t = gl.get(side).filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
        let logo = fix_logo(&ros::pys(t.get("logo").unwrap_or(&Value::Null)), base);
        let or = |k: &str, d: Value| t.get(k).filter(|v| truthy(v)).cloned().unwrap_or(d);
        json!({"name": or("name", json!("")), "short": or("short", json!("")), "score": or("score", json!(0)),
               "color": or("color", json!("")), "logo": logo})
    };
    let sched = gl.get("schedule").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    let on = |which: &str| -> Value {
        let ids = live.get(which).filter(|v| truthy(v)).and_then(|p| p.get("on")).and_then(Value::as_array).cloned().unwrap_or_default();
        Value::Array(ids.iter().map(|i| names.get(&pyjson::py_str(i)).cloned().unwrap_or_else(|| i.clone())).collect())
    };
    let or = |v: Option<&Value>, d: Value| v.filter(|x| truthy(x)).cloned().unwrap_or(d);
    out["ok"] = json!(true);
    out["version"] = s.get("app").filter(|v| truthy(v)).and_then(|a| a.get("version")).cloned().unwrap_or(json!(""));
    out["schedule"] = Value::Array(sched.get("matches").and_then(Value::as_array).into_iter().flatten().filter(|m| m.is_object()).cloned().collect());
    out["graphics"] = Value::Array(comps.iter().map(|c| json!({"id": c.get("id"), "name": c.get("name")})).collect());
    out["workspace"] = s.get("workspace").filter(|v| truthy(v)).and_then(|w| w.get("name")).cloned().unwrap_or(json!(""));
    out["tournament"] = tournament_of(s, base);
    out["match"] = json!({"event": or(gl.get("event"), json!("")), "stage": or(gl.get("stage"), json!("")),
                          "best_of": or(gl.get("best_of"), json!(0)), "left": team("left"), "right": team("right")});
    out["program"] = on("program");
    out["preview"] = on("preview");
}

/// `open_folder(path)`: in Explorer (or the desktop's file manager).
pub fn open_folder(path: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(windows)]
    {
        std::process::Command::new("explorer").arg(path).spawn()?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(path).spawn()?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
    }
    Ok(())
}

pub const REMOTE_GET: [&str; 7] =
    ["/api/state", "/api/ros", "/api/ros/export", "/api/ros/pcs", "/api/engine/workspaces", "/api/engine/tournaments", "/api/companion"];
pub const REMOTE_POST: [&str; 5] = ["/api/ros/", "/api/engine/workspace", "/api/engine/tournament", "/api/engine/cue", "/api/companion"];

fn remote_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^https?://([A-Za-z0-9.\-]+|\[[0-9A-Fa-f:.]+\])(:\d{1,5})?$").unwrap())
}

/// /api/state for a browser on the network: what the top bar needs, nothing else.
pub fn remote_state(state: &Value) -> Value {
    let s = &state["settings"];
    json!({"app": {"name": state["app"]["name"], "version": state["app"]["version"]},
           "remote": true,
           "settings": {"setup_done": true, "background": s.get("background"), "solid_colour": s.get("solid_colour"),
                        "name": s.get("name").filter(|v| truthy(v)).cloned().unwrap_or(json!("")), "parts": {}},
           "parts": state["parts"].as_array().into_iter().flatten().map(|p| {
               let mut m = Map::new();
               for k in ["key", "title", "kind", "icon", "status", "port", "entry"] {
                   m.insert(k.into(), p.get(k).cloned().unwrap_or(Value::Null));
               }
               Value::Object(m)
           }).collect::<Vec<_>>(),
           "engine": state["engine"],
           "update": {"available": false}})
}

/// The address a browser on the network used (None: this PC's own window).
fn remote_of(req: &Req) -> Option<String> {
    let r = req.header("x-sccbe-remote").unwrap_or("").trim().to_string();
    if r.is_empty() {
        return None;
    }
    Some(if remote_re().is_match(&r) { r } else { "http://localhost".into() })
}

fn send(shell: &Shell, req: &Req, code: u16, body: Vec<u8>, ctype: &str) -> Resp {
    let mut body = body;
    if let Some(remote) = remote_of(req) {
        if ctype == "application/json" {
            // (the engine's address as that browser reaches it, not 127.0.0.1)
            let (base, is_remote) = shell.engine_base();
            if !base.is_empty() && !is_remote {
                let needle = pyjson::dumps(&json!(base));
                let needle = &needle[1..needle.len() - 1];
                let text = String::from_utf8_lossy(&body).replace(needle, &remote);
                body = text.into_bytes();
            }
        }
    }
    Resp::new(code).header("Content-Type", ctype).header("Cache-Control", "no-store").body(body)
}

fn json_r(shell: &Shell, req: &Req, data: &Value, code: u16) -> Resp {
    send(shell, req, code, pyjson::dumps(data).into_bytes(), "application/json")
}

fn err_r(shell: &Shell, req: &Req, msg: impl Into<String>, code: u16) -> Resp {
    json_r(shell, req, &json!({"error": msg.into()}), code)
}

/// The NFKD, ASCII-only file name of an export.
fn file_name(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let n: String = name.replace('·', "-").nfkd().filter(|c| c.is_ascii()).collect();
    static A: OnceLock<Regex> = OnceLock::new();
    static B: OnceLock<Regex> = OnceLock::new();
    let n = A.get_or_init(|| Regex::new(r#"[\\/:*?"<>|;]+"#).unwrap()).replace_all(&n, " ").to_string();
    let n = B.get_or_init(|| Regex::new(r"\s+").unwrap()).replace_all(&n, " ").trim().to_string();
    if n.is_empty() {
        "Run of show".into()
    } else {
        n
    }
}

pub fn handle(shell: &Arc<Shell>, req: Req) -> Resp {
    match req.method.as_str() {
        "GET" => do_get(shell, &req),
        "POST" => do_post(shell, &req),
        "HEAD" => {
            let mut r = do_get(shell, &req);
            r.body = scc_core::http::Body::Bytes(Default::default());
            r
        }
        m => Resp::new(501)
            .header("Content-Type", "text/html;charset=utf-8")
            .body(format!("<!DOCTYPE HTML>\n<html lang=\"en\">\n    <head>\n        <meta charset=\"utf-8\">\n        <title>Error response</title>\n    </head>\n    <body>\n        <h1>Error response</h1>\n        <p>Error code: 501</p>\n        <p>Message: Unsupported method ('{}').</p>\n        <p>Error code explanation: 501 - Server does not support this operation.</p>\n    </body>\n</html>\n", m)),
    }
}

fn do_get(shell: &Arc<Shell>, req: &Req) -> Resp {
    let path = req.path.as_str();
    if remote_of(req).is_some() && path.starts_with("/api/") && !REMOTE_GET.contains(&path) {
        return err_r(shell, req, "Only in the app on that PC", 403);
    }
    match path {
        "/api/state" => {
            let st = shell.state();
            return json_r(shell, req, &if remote_of(req).is_some() { remote_state(&st) } else { st }, 200);
        }
        "/api/log" => return json_r(shell, req, &json!({"lines": lines()}), 200),
        "/api/companion" => return json_r(shell, req, &shell.companion.state(), 200),
        "/api/ros" => return json_r(shell, req, &shell.ros_state(), 200),
        "/api/ros/export" => {
            let ids: Vec<String> = req.qs().get("ids").and_then(|v| v.first().cloned()).unwrap_or_default().split(',').filter(|i| !i.is_empty()).map(str::to_string).collect();
            let doc = match shell.ros.export(Some(&ids), &rosnet::pc_name()) {
                Ok(d) => d,
                Err(e) => return err_r(shell, req, e, 400),
            };
            let ts = doc["templates"].as_array().cloned().unwrap_or_default();
            let name = if ts.len() == 1 { ros::pys(&ts[0]["name"]) } else { "Run of show templates".into() };
            let name = file_name(&name);
            return Resp::new(200)
                .header("Content-Type", "application/octet-stream")
                .header("Content-Disposition", format!("attachment; filename=\"{}{}\"", name, ros::EXT))
                .header("Cache-Control", "no-store")
                .body(pyjson::dumps_indent(&doc, 1));
        }
        "/api/ros/pcs" => {
            let mut hints: Vec<String> = match shell.engine_call("/api/engines", None, 2.0) {
                Ok(e) => e.get("engines").and_then(Value::as_array).into_iter().flatten().map(|x| ros::pys(x.get("ip").unwrap_or(&Value::Null))).collect(),
                Err(_) => vec![],
            };
            hints.push(ros::pys(&shell.settings.key("control_pc")));
            let hints: Vec<String> = hints.into_iter().filter(|h| !h.is_empty()).collect();
            return json_r(shell, req, &json!({"pcs": rosnet::find(&hints, true), "self": rosnet::pc_name(), "addresses": rosnet::own_addresses()}), 200);
        }
        "/api/perf" => return json_r(shell, req, &shell.perf.sample(0.5), 200),
        "/api/network" => return json_r(shell, req, &network::status(&shell.settings, shell.ros_net.lock().is_some()), 200),
        "/api/network/firewall" => return json_r(shell, req, &network::firewall_status(), 200),
        "/api/engine/workspaces" | "/api/engine/tournaments" => {
            let p = if path == "/api/engine/workspaces" { "/api/workspaces" } else { "/api/tournaments" };
            return match shell.engine_call(p, None, 4.0) {
                Ok(v) => json_r(shell, req, &v, 200),
                Err(e) => err_r(shell, req, e, 400),
            };
        }
        "/api/engine/workspace-export" => {
            // (the top bar's Workspaces menu: Export this workspace, from the engine)
            let id = req.qs().get("id").and_then(|v| v.first().cloned()).unwrap_or_default();
            let r = match shell.engine_open(&format!("/api/workspaces/export?id={}", scc_core::util::quote(&id)), None, 4.0, false, "") {
                Ok(r) => r,
                Err(e) => return err_r(shell, req, e, 400),
            };
            let mut headers: Vec<(String, String)> = vec![];
            for h in ["Content-Type", "Content-Length", "Content-Disposition"] {
                if let Some(v) = r.header(h).filter(|v| !v.is_empty()) {
                    headers.push((h.to_string(), v.to_string()));
                }
            }
            let mut reader = r.body.into_reader();
            let ctype = headers.iter().find(|(k, _)| k == "Content-Type").map(|(_, v)| v.clone()).unwrap_or_default();
            let mut resp = Resp::stream(200, &ctype, move |tx| {
                use std::io::Read;
                let mut buf = vec![0u8; 1 << 20];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if !tx.send(buf[..n].to_vec()) {
                                break;
                            }
                        }
                    }
                }
            });
            resp.headers.retain(|(k, _)| k != "Access-Control-Allow-Origin" && (k != "Content-Type" || !ctype.is_empty()));
            for (k, v) in headers {
                if k != "Content-Type" {
                    resp = resp.header(&k, v);
                }
            }
            return resp;
        }
        _ => {}
    }
    let path = if path == "/" || path == "/index.html" { "/index.html" } else { path };
    let Some(f) = config::web_file(path) else {
        return send(shell, req, 404, b"Not found".to_vec(), "text/plain");
    };
    match std::fs::read(&f) {
        Ok(body) => send(shell, req, 200, body, &scc_core::http::mime_for(&f)),
        Err(_) => send(shell, req, 404, b"Not found".to_vec(), "text/plain"),
    }
}

fn origin_ok(origin: &str) -> bool {
    let host = config::url_parts(origin).map(|p| p.1).unwrap_or_default();
    ["127.0.0.1", "localhost", "::1"].contains(&host.as_str())
}

fn do_post(shell: &Arc<Shell>, req: &Req) -> Resp {
    let path = req.path.as_str();
    if let Some(origin) = req.header("origin").filter(|o| !o.is_empty()) {
        if !origin_ok(origin) {
            // (a web page open in a browser on this PC can't drive the app)
            return err_r(shell, req, "Only this PC's own pages can change SCC Broadcast Engine", 403).header("Connection", "close");
        }
    }
    if remote_of(req).is_some() && !(path.starts_with(REMOTE_POST[0]) || REMOTE_POST[1..].contains(&path)) {
        return err_r(shell, req, "Only in the app on that PC", 403).header("Connection", "close");
    }
    if path == "/api/engine/workspace-import" {
        // (the top bar's Workspaces menu: Import a workspace file, into the engine)
        let n: usize = req.header("content-length").and_then(|v| v.trim().parse().ok()).unwrap_or(0);
        if req.body.len() < n {
            return err_r(shell, req, "The upload was cut short", 400);
        }
        let filename = req.header("x-filename").filter(|v| !v.is_empty()).unwrap_or("workspace.sccws").to_string();
        let r = shell.engine_open("/api/workspaces/import", Some(&req.body[..n]), 600.0, true, &filename).and_then(|r| {
            let (base, _) = shell.engine_base();
            let b = r.bytes(256 << 20).map_err(|e| Shell::engine_err(&base, e))?;
            crate::net::json_of(&b).map_err(|e| e.to_string())
        });
        return match r {
            Ok(v) => json_r(shell, req, &v, 200),
            Err(e) => err_r(shell, req, e, 400),
        };
    }
    match post_inner(shell, req, path) {
        Ok(r) => r,
        Err(e) => err_r(shell, req, e, 400),
    }
}

fn post_inner(shell: &Arc<Shell>, req: &Req, path: &str) -> Result<Resp, String> {
    let n: usize = req.header("content-length").and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    let body = if n == 0 {
        json!({})
    } else {
        let text = String::from_utf8_lossy(&req.body[..n.min(req.body.len())]).into_owned();
        let text = if text.is_empty() { "{}".to_string() } else { text };
        let v = pyjson::loads(&text).map_err(|e| pyjson::loads_error(&text).unwrap_or_else(|| e.to_string()))?;
        if !v.is_object() {
            return Err("Expected a JSON object".into());
        }
        v
    };
    let g = |k: &str| body.get(k).cloned().unwrap_or(Value::Null);
    if path.starts_with("/api/ros/") {
        return Ok(json_r(shell, req, &shell.ros_post(path, &body)?, 200));
    }
    if path == "/api/companion" {
        return Ok(match shell.companion.act(&body) {
            Ok(v) => json_r(shell, req, &v, 200),
            Err(e) => {
                log(format!("Companion: {}", e), "warn");
                let mut st = shell.companion.state();
                st["error"] = json!(e);
                json_r(shell, req, &st, 400)
            }
        });
    }
    if path == "/api/engine/workspace" && (truthy(&g("delete")) || truthy(&g("restore"))) {
        // The Workspaces menu's trash button (never the open one) and putting a deleted one back.
        if truthy(&g("delete")) {
            shell.engine_call("/api/workspaces/delete", Some(&json!({"id": g("delete")})), 4.0)?;
        } else {
            shell.engine_call("/api/workspaces/restore", Some(&json!({"key": g("restore")})), 4.0)?;
        }
        return Ok(json_r(shell, req, &shell.engine_call("/api/workspaces", None, 4.0)?, 200));
    }
    if path == "/api/engine/workspace" {
        shell.engine_call("/api/workspaces/open", Some(&json!({"id": g("id")})), 4.0)?;
        shell.forget_engine();
        return Ok(json_r(shell, req, &shell.engine_call("/api/workspaces", None, 4.0)?, 200));
    }
    if path == "/api/engine/tournament" {
        // The tournament dropdown: open a saved one, or start a new one.
        let out = if !g("new").is_null() {
            shell.engine_call("/api/tournaments/new", Some(&json!({"name": g("new"), "copy": truthy(&g("copy"))})), 4.0)?
        } else {
            shell.engine_call("/api/tournaments/open", Some(&json!({"id": g("id")})), 4.0)?
        };
        shell.forget_engine();
        return Ok(json_r(shell, req, &out, 200));
    }
    if path == "/api/engine/cue" {
        // A graphic of the run of show onto Preview (by its name).
        let e = shell.engine_summary();
        let name = ros::pys(&g("name")).trim().to_lowercase();
        let comp = e["graphics"].as_array().into_iter().flatten().find(|c| ros::pys(c.get("name").unwrap_or(&Value::Null)).trim().to_lowercase() == name).cloned();
        let Some(comp) = comp else {
            return Err(format!("No graphic called {} in this workspace", pyjson::py_str(&g("name"))));
        };
        shell.engine_call("/api/cue", Some(&json!({"id": comp["id"], "on": true})), 4.0)?;
        return Ok(json_r(shell, req, &json!({"ok": true, "graphic": comp}), 200));
    }
    if path.starts_with("/api/network/") {
        match path {
            "/api/network/other" => {
                if !g("add").is_null() {
                    network::add_other(&shell.settings, &g("add"))?;
                }
                if !g("remove").is_null() {
                    network::remove_other(&shell.settings, &pyjson::py_str(&g("remove")))?;
                }
            }
            "/api/network/check" => return Ok(json_r(shell, req, &network::check(&ros::pys(&g("host")))?, 200)),
            "/api/network/share" => network::share(&ros::pys(&g("key")), truthy(&g("on")))?,
            "/api/network/firewall" => return Ok(json_r(shell, req, &network::firewall_fix()?, 200)),
            _ => return Ok(err_r(shell, req, "not found", 404)),
        }
        return Ok(json_r(shell, req, &network::status(&shell.settings, shell.ros_net.lock().is_some()), 200));
    }
    let io = |e: std::io::Error| crate::net::py_oserror(&e);
    match path {
        "/api/setup" => shell.setup(&body)?,
        "/api/part" => shell.set_part_v(&g("key"), truthy(&g("on")))?,
        "/api/part/restart" => {
            let part = Shell::part_of(&g("key"))?;
            shell.restart_part(part.key)?;
        }
        "/api/browser-control" => {
            // {"on": bool} and/or {"renew": true} (a new code signs every browser out)
            let on = body.get("on").map(truthy);
            remoteaccess::save(on, truthy(&g("renew")), None)?;
            let what = if truthy(&g("renew")) {
                "new code made"
            } else if truthy(&g("on")) {
                "on"
            } else if body.get("on").is_some() {
                "off"
            } else {
                "saved"
            };
            log(format!("Browser control: {}", what), "info");
        }
        "/api/settings" => {
            let allowed = ["name", "background", "solid_colour", "control_pc", "control_pc_key", "separate_huds", "own_program"];
            let mut changes: Map<String, Value> = body.as_object().unwrap().iter().filter(|(k, _)| allowed.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
            if let Some(b) = changes.get("background") {
                if b != &json!("solid") && b != &json!("loop") {
                    return Err("Background is solid or loop".into());
                }
            }
            if let Some(c) = changes.get("control_pc").cloned() {
                changes.insert("control_pc".into(), json!(control_pc_url(&ros::pys(&c))?));
            }
            if let Some(k) = changes.get("control_pc_key").cloned() {
                let digits: String = ros::pys(&k).chars().filter(|c| c.is_ascii_digit()).take(12).collect();
                changes.insert("control_pc_key".into(), json!(digits));
            }
            if let Some(s) = changes.get("separate_huds").cloned() {
                changes.insert("separate_huds".into(), json!(truthy(&s)));
            }
            if let Some(o) = changes.get("own_program").cloned() {
                // {"val": false}: that game HUD in the app (or on its own again); the others as they were
                let own: Map<String, Value> = o
                    .as_object()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|(k, _)| parts::by_key(k).map(|p| p.is_hud()).unwrap_or(false))
                    .map(|(k, v)| (k, json!(truthy(&v))))
                    .collect();
                changes.insert("own_program".into(), Value::Object(own));
            }
            shell.settings.update(&Value::Object(changes.clone())).map_err(io)?;
            if changes.contains_key("separate_huds") {
                shell.restart_games(None);
            } else if let Some(Value::Object(o)) = changes.get("own_program") {
                if !o.is_empty() {
                    let keys: Vec<String> = o.keys().cloned().collect();
                    shell.restart_games(Some(&keys));
                }
            }
        }
        "/api/update/check" => shell.updater.check(),
        "/api/update/channel" => shell.updater.set_channel(&ros::pys(&g("channel")))?,
        "/api/update/install" => shell.updater.install_in_background()?,
        "/api/update/rollback" => shell.updater.rollback_in_background()?,
        "/api/import-old" => {
            let result = shell.import_old(&ros::pys(&g("folder")));
            let mut st = shell.state();
            st["imported"] = result;
            return Ok(json_r(shell, req, &st, 200));
        }
        "/api/perf/record" => return Ok(json_r(shell, req, &shell.perf.record(crate::perfmon::RECORD_SECONDS), 200)),
        "/api/open-folder" => {
            let which = g("which");
            let data = config::data_dir();
            let p: PathBuf = match which.as_str() {
                Some("app") => config::app_dir(),
                Some("backups") => data.join("_backups"),
                Some("perf") => shell.perf.folder.clone(),
                _ => data,
            };
            open_folder(&p).map_err(io)?;
        }
        _ => return Ok(err_r(shell, req, "not found", 404)),
    }
    Ok(json_r(shell, req, &shell.state(), 200))
}

/// Serve the shell's pages on 127.0.0.1 and the run of show on the network.
/// Fails if the port is taken (the app is already open).
pub fn start(shell: &Arc<Shell>, port: Option<u16>) -> std::io::Result<u16> {
    let port = port.unwrap_or_else(|| shell.settings.key("http_port").as_u64().unwrap_or(8770) as u16);
    let me = shell.clone();
    let server = scc_core::http::serve("127.0.0.1", port, Arc::new(move |req| handle(&me, req)))?;
    let port = server.port;
    *shell.httpd.lock() = Some(server);
    *shell.port.lock() = port;
    // (the GFX Engine passes /sccbe/... from browsers on the network on to here)
    std::env::set_var("SCCBE_SHELL", format!("http://127.0.0.1:{}", port));
    let huds: rosnet::Huds = Arc::new(browser_huds);
    *shell.ros_net.lock() = rosnet::start(shell.ros.clone(), rosnet::NET_PORT, Some(huds));
    let me = shell.clone();
    let _ = std::thread::Builder::new().name("ros-to-engine".into()).spawn(move || me.feed_run_of_show(3.0));
    shell.updater.report_failed_update();
    shell.updater.clean_up_old_update();
    shell.updater.check_in_background();
    log(
        format!("SCC Broadcast Engine {} at http://127.0.0.1:{}/ (data in {})", crate::version::VERSION, port, config::data_dir().display()),
        "info",
    );
    Ok(port)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_names() {
        assert_eq!(file_name("Val · Night: 1/2"), "Val - Night 1 2");
        assert_eq!(file_name("Café"), "Cafe");
        assert_eq!(file_name("???"), "Run of show");
    }

    #[test]
    fn remote_header() {
        let mut r = Req::new("GET", "/api/state", "");
        r.headers.push(("x-sccbe-remote".into(), "http://pc.local:8782".into()));
        assert_eq!(remote_of(&r).as_deref(), Some("http://pc.local:8782"));
        r.headers[0].1 = "javascript:alert(1)".into();
        assert_eq!(remote_of(&r).as_deref(), Some("http://localhost"));
        assert!(origin_ok("http://127.0.0.1:8770"));
        assert!(origin_ok("http://localhost"));
        assert!(!origin_ok("http://evil.example"));
        assert!(!origin_ok("null"));
    }

    #[test]
    fn ints() {
        assert_eq!(py_int_arg(&json!("3")).unwrap(), 3);
        assert_eq!(py_int_arg(&json!("x")).unwrap_err(), "invalid literal for int() with base 10: 'x'");
        assert!(py_int_arg(&Value::Null).unwrap_err().contains("NoneType"));
    }

    #[test]
    fn tournament_chip() {
        let s = json!({"tournaments": {"active": "b", "tournaments": [{"id": "a"}, {"id": "b", "name": "Cup", "logo": "/logos/x.png"}]}});
        assert_eq!(tournament_of(&s, "http://e:1"), json!({"id": "b", "name": "Cup", "logo": "http://e:1/logos/x.png", "count": 2}));
        assert_eq!(tournament_of(&json!({}), "x"), Value::Null);
    }
}
