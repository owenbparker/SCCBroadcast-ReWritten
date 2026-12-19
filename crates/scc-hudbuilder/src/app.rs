//! Port of apps/hudbuilder/hudbuilder/app.py: the running app: the web server
//! for the editor, each HUD's page (the browser source) and each HUD's
//! control panel.
//!
//! ```text
//! /                       the app (HUDs, editor, control panels, settings)
//! /hud/<id>               the HUD, 1920x1080 on transparent (OBS / vMix browser source)
//! /control/<id>           the HUD's control panel on its own (another PC, a phone...)
//! /huds/<id>/assets/...   its pictures; /huds/<id>/<file> is the web folder's file
//! ```

use crate::embed::{Embed, LocalFeed};
use crate::enginefeed::{self, EngineFeed};
use crate::store::{self, tables, Error, Store};
use crate::{config, designimport, gamedata, hudedit, log, pack, templates};
use parking_lot::Mutex;
use regex::Regex;
use scc_core::http::{self, Req, Resp, Server};
use scc_core::pyjson::{self, truthy};
use scc_core::store::JsonStore;
use scc_shared::appearance;
use scc_shared::updater::Updater;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Where the game data comes from: the GFX Engine (`EngineFeed`), or the host
/// game HUD's own data (`LocalFeed`, built into a game HUD).
pub trait Feed: Send + Sync {
    fn start(self: Arc<Self>);
    fn stop(&self);
    fn reconnect(&self);
    fn tables(&self) -> Map<String, Value>;
    fn status(&self) -> Value;
}

impl Feed for EngineFeed {
    fn start(self: Arc<Self>) {
        EngineFeed::start(&self)
    }
    fn stop(&self) {
        EngineFeed::stop(self)
    }
    fn reconnect(&self) {
        EngineFeed::reconnect(self)
    }
    fn tables(&self) -> Map<String, Value> {
        EngineFeed::tables(self)
    }
    fn status(&self) -> Value {
        EngineFeed::status(self)
    }
}

const PAGES: [(&str, &str); 3] = [("/", "app.html"), ("/app", "app.html"), ("/editor", "app.html")];

macro_rules! regex {
    ($name:ident, $pat:expr) => {
        fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| Regex::new($pat).unwrap())
        }
    };
}

regex!(hud_page, r"^/hud/([a-z0-9]{6,40})$");
regex!(control_page, r"^/control/([a-z0-9]{6,40})$");
regex!(hud_file, r"^/huds/([a-z0-9]{6,40})/(.+)$");
regex!(gamedata_re, r"^/api/gamedata/(\w+)$");
regex!(api_hud, r"^/api/huds/([a-z0-9]{6,40})$");
regex!(api_stream, r"^/api/huds/([a-z0-9]{6,40})/stream$");
regex!(api_export, r"^/api/huds/([a-z0-9]{6,40})/export$");
regex!(api_values, r"^/api/huds/([a-z0-9]{6,40})/(values|reset|shown)$");
regex!(api_asset, r"^/api/huds/([a-z0-9]{6,40})/asset$");
regex!(api_import_design, r"^/api/huds/([a-z0-9]{6,40})/import-design$");
regex!(api_action, r"^/api/huds/([a-z0-9]{6,40})/(save|delete|duplicate)$");
regex!(bad_file_chars, r#"[\\/:*?"<>|]+"#);

/// The GFX Engine's shared library folder (fonts installed on this PC, Adobe Fonts).
fn library_dir() -> PathBuf {
    scc_gfximport::sysfonts::gfx_library_dir()
}

/// `system_fonts()`: the fonts installed on this PC, as the GFX Engine lists them.
pub fn system_fonts() -> Vec<Value> {
    scc_gfximport::sysfonts::shared(Some(&library_dir())).fonts(false).as_ref().clone()
}

/// `adobe_fonts()`: the GFX Engine's Adobe Fonts (on this PC and its web project).
pub fn adobe_fonts() -> Vec<Value> {
    scc_gfximport::adobefonts::all_fonts(Some(&library_dir()))
}

/// The content type of a file HUD Builder serves (`mimetypes` with app.py's additions).
pub fn mime(path: &Path) -> &'static str {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "js" => "application/javascript",
        "ttc" => "font/collection",
        "map" => "application/octet-stream",
        e => http::mime_for_ext(e),
    }
}

/// `HudBuilderApp`.
pub struct HudBuilderApp {
    pub config: JsonStore,
    pub store: Arc<Store>,
    pub updater: Updater,
    pub data_dir: PathBuf,
    pub web_dir: PathBuf,
    /// Built into a game HUD app (embed.rs): its game, and its data instead of the GFX Engine's.
    pub embed: Option<Embed>,
    server: Mutex<Option<(Server, String)>>,
    /// Goes up when the game data changes (the pages follow it).
    pub data_rev: Arc<AtomicU64>,
    pub engine: Arc<dyn Feed>,
    local: Option<Arc<LocalFeed>>,
}

fn err_resp(e: Error) -> Resp {
    match e {
        Error::Key(m) => Resp::error(hudedit::key_text(&m), 404),
        Error::Value(m) => Resp::error(m, 400),
    }
}

fn hud_err(e: hudedit::Error) -> Error {
    match e {
        hudedit::Error::Key(m) => Error::Key(m),
        other => Error::Value(other.to_string()),
    }
}

impl HudBuilderApp {
    pub fn new(config: JsonStore, huds_dir: PathBuf, embed: Option<Embed>, data_dir: PathBuf, web_dir: PathBuf) -> Arc<HudBuilderApp> {
        let store = Arc::new(Store::new(huds_dir));
        let data_rev = Arc::new(AtomicU64::new(0));
        let on_change = {
            let (store, data_rev) = (store.clone(), data_rev.clone());
            move || {
                data_rev.fetch_add(1, Ordering::SeqCst);
                store.changed();
            }
        };
        let (engine, local): (Arc<dyn Feed>, Option<Arc<LocalFeed>>) = match &embed {
            Some(e) => {
                let lf = LocalFeed::new(e.clone(), on_change);
                (lf.clone(), Some(lf))
            }
            None => {
                let path = config.path.clone();
                let cfg_url = Arc::new(Mutex::new(String::new()));
                let _ = path;
                let c2 = cfg_url.clone();
                let feed = EngineFeed::new(move || c2.lock().clone(), on_change);
                *cfg_url.lock() = config.with(|c| c.get("engine_url").and_then(Value::as_str).unwrap_or("").to_string());
                ENGINE_URL.with_store(cfg_url);
                (feed, None)
            }
        };
        let updater = Updater::new(data_dir.clone(), Some(log()));
        Arc::new(HudBuilderApp {
            config,
            store,
            updater,
            data_dir,
            web_dir,
            embed,
            server: Mutex::new(None),
            data_rev,
            engine,
            local,
        })
    }

    /// The LocalFeed's first read (embed.start does it before serving).
    pub fn read_local(&self) {
        if let Some(l) = &self.local {
            l.read();
        }
    }

    pub fn cfg(&self) -> Value {
        self.config.get()
    }

    fn engine_url(&self) -> String {
        self.config.with(|c| match c.get("engine_url") {
            Some(v) if truthy(v) => pyjson::py_str(v),
            _ => String::new(),
        })
    }

    /// `set_engine(url)`.
    pub fn set_engine(&self, url: &Value) -> store::Result<()> {
        let url = store::strip(&store::py_str_or_empty(url)).to_string();
        if !url.is_empty() {
            enginefeed::normalise(&url).map_err(Error::Value)?;
        }
        self.config.update(&json!({"engine_url": url}))?;
        ENGINE_URL.set(&url);
        self.engine.reconnect();
        log().info(format!("Game data from the GFX Engine at {}", enginefeed::normalise(&url).unwrap_or_default()));
        Ok(())
    }

    /// `host()`.
    pub fn host(&self) -> String {
        self.config.with(|c| {
            if truthy(c.get("allow_network").unwrap_or(&Value::Null)) {
                "0.0.0.0".into()
            } else {
                c.get("http_host").and_then(Value::as_str).unwrap_or("127.0.0.1").to_string()
            }
        })
    }

    /// `set_network(on)`.
    pub fn set_network(self: &Arc<Self>, on: bool) -> store::Result<()> {
        self.config.update(&json!({"allow_network": on}))?;
        self.restart_server();
        log().info(if on { "Other PCs on your network can now show the HUDs" } else { "The HUDs are now only reachable from this PC" });
        Ok(())
    }

    pub fn server_port(&self) -> Option<u16> {
        self.server.lock().as_ref().map(|(s, _)| s.port)
    }

    /// `info()`.
    pub fn info(&self) -> Value {
        let cfg = self.cfg();
        let port = self.server_port().map(|p| json!(p)).unwrap_or_else(|| cfg["http_port"].clone());
        let network = truthy(cfg.get("allow_network").unwrap_or(&Value::Null));
        let lan_url = if network { json!(format!("http://{}:{}", scc_core::util::lan_ip(), pyjson::py_str(&port))) } else { Value::Null };
        let mut engine = self.engine.status();
        engine["setting"] = cfg.get("engine_url").cloned().unwrap_or(json!(""));
        json!({"port": port, "lan_url": lan_url, "network": network, "engine": engine,
               "update": if self.embed.is_some() { Value::Null } else { self.updater.info() },
               "data_dir": self.data_dir.to_string_lossy()})
    }

    /// `state()`.
    pub fn state(&self) -> Value {
        let mut deleted = self.store.deleted();
        deleted.truncate(50);
        let embed = match &self.embed {
            Some(e) => json!({"game": e.game, "title": e.title, "host_url": self.engine.status()["url"]}),
            None => Value::Null,
        };
        json!({"app": self.info(), "huds": self.store.list(), "deleted": deleted, "games": store::games_json(), "kinds": store::KINDS,
               "embed": embed, "templates": templates::titles()})
    }

    fn all_tables(&self, hud: &Value) -> Value {
        let mut t = self.engine.tables();
        for (k, v) in tables(hud) {
            t.insert(k, v);
        }
        Value::Object(t)
    }

    /// `hud_payload(hud_id)`.
    pub fn hud_payload(&self, hud_id: &str) -> store::Result<Value> {
        let mut hud = self.store.get(hud_id)?;
        hud["tables"] = self.all_tables(&hud);
        hud["assets"] = json!(self.store.assets(hud_id)?);
        hud["adobe_fonts"] = Value::Array(adobe_fonts());
        hud["system_fonts"] = Value::Array(system_fonts());
        hud["engine"] = self.engine_brief();
        Ok(hud)
    }

    /// `engine_brief()`.
    pub fn engine_brief(&self) -> Value {
        let st = self.engine.status();
        let mut feeds: Vec<String> = st["feeds"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
        feeds.sort();
        json!({"connected": st["connected"], "name": st["name"], "url": st["url"], "error": st["error"], "feeds": feeds})
    }

    /// `data_payload(hud_id)`: just the data (the game moved on, the design didn't).
    pub fn data_payload(&self, hud_id: &str) -> store::Result<Value> {
        let hud = self.store.get(hud_id)?;
        Ok(json!({"id": hud_id, "data_only": true, "tables": self.all_tables(&hud), "engine": self.engine_brief()}))
    }

    /// `stop()`.
    pub fn stop(&self) {
        self.engine.stop();
        if let Some((s, _)) = self.server.lock().take() {
            s.stop();
        }
    }

    fn bind(self: &Arc<Self>, host: &str, port: u16) -> std::io::Result<Server> {
        let w = Arc::downgrade(self);
        http::serve(
            host,
            port,
            Arc::new(move |req: Req| match w.upgrade() {
                Some(app) => app.handle(req),
                None => Resp::error("HUD Builder stopped", 503),
            }),
        )
    }

    /// `Server.restart(host)`: listens again on the same port when the host changed.
    fn restart_server(self: &Arc<Self>) {
        let host = self.host();
        let mut slot = self.server.lock();
        let Some((old, old_host)) = slot.take() else { return };
        if old_host == host {
            *slot = Some((old, old_host));
            return;
        }
        let port = old.port;
        old.stop();
        drop(old);
        for _ in 0..100 {
            match self.bind(&host, port) {
                Ok(s) => {
                    *slot = Some((s, host));
                    return;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(30)),
            }
        }
        log().error(format!("Couldn't listen on port {} again ({})", port, host));
    }

    /// The handler (`do_GET` / `do_POST` / `do_OPTIONS`).
    pub fn handle(self: &Arc<Self>, req: Req) -> Resp {
        match req.method.as_str() {
            "OPTIONS" => Resp::options(),
            "GET" => {
                if let Some(r) = appearance::handle(&req, &self.data_dir) {
                    return r;
                }
                self.do_get(&req).unwrap_or_else(err_resp)
            }
            "POST" => {
                if let Some(r) = appearance::handle(&req, &self.data_dir) {
                    return r;
                }
                self.do_post(&req).unwrap_or_else(err_resp)
            }
            _ => Resp::error("Unsupported method", 501),
        }
    }

    fn file(&self, full: &Path) -> Resp {
        match std::fs::read(full) {
            Ok(b) => Resp::send(b, mime(full), 200),
            Err(e) => Resp::error(scc_shared::enginelink::py_oserror(&e), 500),
        }
    }

    fn page(&self, name: &str) -> Resp {
        match config::web_file(&self.web_dir, name) {
            Some(p) => self.file(&p),
            None => Resp::not_found(),
        }
    }

    fn do_get(self: &Arc<Self>, req: &Req) -> store::Result<Resp> {
        let path = req.path.as_str();
        if let Some((_, page)) = PAGES.iter().find(|(p, _)| *p == path) {
            return Ok(self.page(page));
        }
        if let Some(m) = hud_page().captures(path) {
            self.store.get(&m[1])?;
            return Ok(self.page("hud.html"));
        }
        if let Some(m) = control_page().captures(path) {
            self.store.get(&m[1])?;
            return Ok(self.page("control.html"));
        }
        if let Some(m) = hud_file().captures(path) {
            let rel = scc_core::util::unquote(&m[2]);
            let full = if rel.starts_with("sysfonts/") {
                // (a font installed on this PC: only files in its font folders)
                scc_gfximport::sysfonts::shared(Some(&library_dir())).file(&rel)
            } else if let Some(r) = rel.strip_prefix("assets/") {
                self.store.asset_file(&m[1], r)?
            } else {
                config::web_file(&self.web_dir, &rel)
            };
            return Ok(match full {
                Some(p) => self.file(&p),
                None => Resp::not_found(),
            });
        }
        match path {
            "/api/state" => return Ok(Resp::json(&self.state())),
            "/api/game-huds" => {
                let g = req.q("game");
                return Ok(Resp::json(&json!({"games": hudedit::catalog(g.as_deref())})));
            }
            "/api/log" => {
                let after = req.q("after").unwrap_or_else(|| "0".into());
                let after: i64 = after.trim().parse().unwrap_or(0);
                return Ok(Resp::json(&json!({"lines": log().since(after.max(0) as u64)})));
            }
            _ => {}
        }
        if let Some(m) = gamedata_re().captures(path) {
            let g = &m[1];
            return Ok(Resp::json(&json!({"catalog": gamedata::catalog(g), "samples": gamedata::samples(g), "source": gamedata::source(g).unwrap_or("")})));
        }
        if let Some(m) = api_hud().captures(path) {
            return Ok(Resp::json(&self.hud_payload(&m[1])?));
        }
        if let Some(m) = api_stream().captures(path) {
            return self.stream(m[1].to_string());
        }
        if let Some(m) = api_export().captures(path) {
            let hud = self.store.get(&m[1])?;
            let blob = pack::export(&self.store, &m[1])?;
            let hname = hud["name"].as_str().map(str::to_string).unwrap_or_else(|| pyjson::py_str(&hud["name"]));
            let cleaned = bad_file_chars().replace_all(&hname, "");
            let name = match store::strip(&cleaned) {
                "" => "HUD".to_string(),
                n => n.to_string(),
            };
            return Ok(Resp::send(blob, "application/zip", 200).header(
                "Content-Disposition",
                format!("attachment; filename=\"{}.scchud\"; filename*=UTF-8''{}.scchud", name, scc_core::util::quote(&name)),
            ));
        }
        Ok(match config::web_file(&self.web_dir, &scc_core::util::unquote(path)) {
            Some(p) => self.file(&p),
            None => Resp::not_found(),
        })
    }

    /// `_stream(hud_id)`: server-sent events, the HUD each time it changes.
    fn stream(self: &Arc<Self>, hud_id: String) -> store::Result<Resp> {
        self.store.get(&hud_id)?;
        let app = self.clone();
        Ok(Resp::sse(move |tx| {
            let mut rev: Option<Value> = None;
            let mut data_rev: u64 = 0;
            let mut version: Option<u64> = None;
            loop {
                let v = match version {
                    None => app.store.version(),
                    Some(seen) => app.store.wait(seen, Duration::from_secs(15)),
                };
                version = Some(v);
                let hud = match app.store.get(&hud_id) {
                    Ok(h) => h,
                    Err(_) => {
                        tx.send("data: {\"gone\": true}\n\n");
                        return;
                    }
                };
                let dr = app.data_rev.load(Ordering::SeqCst);
                let ok = if rev.as_ref() != Some(&hud["rev"]) {
                    rev = Some(hud["rev"].clone());
                    data_rev = dr;
                    match app.hud_payload(&hud_id) {
                        Ok(p) => tx.event(&p),
                        Err(_) => tx.send(": keep-alive\n\n"),
                    }
                } else if dr != data_rev {
                    data_rev = dr;
                    match app.data_payload(&hud_id) {
                        Ok(p) => tx.event(&p),
                        Err(_) => tx.send(": keep-alive\n\n"),
                    }
                } else {
                    tx.send(": keep-alive\n\n")
                };
                if !ok {
                    return;
                }
            }
        }))
    }

    fn body(req: &Req) -> store::Result<Value> {
        if req.body.is_empty() {
            return Ok(json!({}));
        }
        let text = String::from_utf8_lossy(&req.body).into_owned();
        pyjson::loads(&text).map_err(|_| Error::Value(pyjson::loads_error(&text).unwrap_or_else(|| "Expecting value".into())))
    }

    fn get<'a>(body: &'a Value, k: &str) -> store::Result<&'a Value> {
        match body {
            Value::Object(o) => Ok(o.get(k).unwrap_or(&Value::Null)),
            other => Err(Error::Value(format!("'{}' object has no attribute 'get'", store::py_type(other)))),
        }
    }

    fn with_state(&self, mut v: Value) -> Value {
        v["state"] = self.state();
        v
    }

    fn do_post(self: &Arc<Self>, req: &Req) -> store::Result<Resp> {
        let path = req.path.as_str();
        let local = req.client == "127.0.0.1" || req.client == "::1" || req.client.starts_with("127.");
        // A HUD's control panel works from other PCs; making and changing HUDs only on this one.
        if let Some(m) = api_values().captures(path) {
            let body = Self::body(req)?;
            let id = &m[1];
            match &m[2] {
                "reset" => {
                    self.store.reset_values(id)?;
                }
                "shown" => {
                    self.store.set_shown(id, Self::get(&body, "shown")?)?;
                }
                _ => {
                    let v = Self::get(&body, "values")?;
                    let v = if truthy(v) { v.clone() } else { json!({}) };
                    self.store.set_values(id, &v)?;
                }
            }
            return Ok(Resp::json(&self.hud_payload(id)?));
        }
        if !local {
            return Ok(Resp::error("HUDs can only be changed on HUD Builder's own PC", 403));
        }
        if let Some(m) = api_asset().captures(path) {
            let name = req.q("name").unwrap_or_else(|| "picture.png".into());
            let rel = self.store.add_asset(&m[1], &name, &req.body, "")?;
            return Ok(Resp::json(&json!({"path": rel, "assets": self.store.assets(&m[1])?})));
        }
        if let Some(m) = api_import_design().captures(path) {
            let name = req.q("name").unwrap_or_else(|| "design.sccgfx".into());
            let mut out = designimport::import_design(&self.store, &m[1], &name, &req.body)?;
            out["assets"] = json!(self.store.assets(&m[1])?);
            return Ok(Resp::json(&out));
        }
        if path == "/api/import" {
            let name = req.q("name").unwrap_or_else(|| "hud.scchud".into());
            let blob = &req.body;
            if designimport::is_design(&name) && !pack::is_hud(blob) {
                // A design from elsewhere: a new HUD made from it.
                let game = self.embed.as_ref().map(|e| e.game.clone()).unwrap_or_else(|| "other".into());
                let hud = self.store.create(&json!(store::split_name(&name).0), &game, None)?;
                let id = hud["id"].as_str().unwrap_or("").to_string();
                let made = designimport::import_design(&self.store, &id, &name, blob).and_then(|out| {
                    let hud = self.store.save_design(&id, &json!({"name": out["name"], "layers": out["layers"], "vars": out["vars"]}))?;
                    Ok((out, hud))
                });
                let (out, hud) = match made {
                    Ok(x) => x,
                    Err(e) => {
                        let _ = self.store.delete(&id, false); // (the half-made HUD from this import)
                        return Err(e);
                    }
                };
                return Ok(Resp::json(&self.with_state(json!({"hud": hud, "notes": out["notes"], "fonts_missing": out["fonts_missing"]}))).map_order());
            }
            let hud = pack::import(&self.store, blob)?;
            log().info(format!("Imported {}", hud["name"].as_str().unwrap_or("")));
            return Ok(Resp::json(&self.with_state(json!({"hud": hud}))));
        }
        let body = Self::body(req)?;
        if path == "/api/huds" {
            let t = Self::get(&body, "template")?;
            let tkey = if truthy(t) { t.as_str().unwrap_or("blank").to_string() } else { "blank".into() };
            let template = templates::make(&tkey);
            let game = match &self.embed {
                Some(e) => e.game.clone(),
                None => match Self::get(&body, "game")? {
                    g if truthy(g) => pyjson::py_str(g),
                    _ => "other".into(),
                },
            };
            let hud = self.store.create(Self::get(&body, "name")?, &game, Some(&template))?;
            log().info(format!("New HUD: {}", hud["name"].as_str().unwrap_or("")));
            return Ok(Resp::json(&self.with_state(json!({"hud": hud}))));
        }
        if let Some(m) = api_action().captures(path) {
            let id = &m[1];
            match &m[2] {
                "save" => {
                    if !body.is_object() {
                        return Err(Error::Value(format!("argument of type '{}' is not iterable", store::py_type(&body))));
                    }
                    let hud = self.store.save_design(id, &body)?;
                    return Ok(Resp::json(&json!({"rev": hud["rev"], "updated": hud["updated"]})));
                }
                "delete" => {
                    // (the name typed to confirm must be the HUD's: a slip can't delete the wrong one)
                    let name = self.store.get(id)?["name"].as_str().unwrap_or("").to_string();
                    let confirm = store::py_str_or_empty(Self::get(&body, "confirm")?);
                    if store::strip(&confirm).to_lowercase() != store::strip(&name).to_lowercase() {
                        return Err(Error::Value(format!("Type {} to delete it", name)));
                    }
                    self.store.delete(id, true)?;
                    log().info(format!("Deleted {} (kept in Recently deleted)", name));
                    return Ok(Resp::json(&self.state()));
                }
                _ => {
                    let n = Self::get(&body, "name")?;
                    let hud = self.store.duplicate(id, Some(n))?;
                    log().info(format!("Duplicated as {}", hud["name"].as_str().unwrap_or("")));
                    return Ok(Resp::json(&self.with_state(json!({"hud": hud}))));
                }
            }
        }
        match path {
            "/api/huds/undelete" => {
                let tid = store::py_str_or_empty(Self::get(&body, "tid")?);
                let hud = self.store.undelete(&tid)?;
                log().info(format!("Brought back {}", hud["name"].as_str().unwrap_or("")));
                Ok(Resp::json(&self.with_state(json!({"hud": hud}))))
            }
            "/api/game-huds/copies" => {
                Self::get(&body, "part")?;
                Ok(Resp::json(&hudedit::copies_action(&body).map_err(hud_err)?))
            }
            "/api/network" => {
                let on = truthy(Self::get(&body, "on")?);
                self.set_network(on)?;
                Ok(Resp::json(&self.state()))
            }
            "/api/engine" => {
                self.set_engine(Self::get(&body, "url")?)?;
                std::thread::sleep(Duration::from_millis(1200)); // (time to reach it, so the page shows how it went)
                Ok(Resp::json(&self.state()))
            }
            "/api/update/check" => {
                self.updater.check();
                Ok(Resp::json(&self.state()))
            }
            "/api/update/install" => Err(Error::Value("Updates can only be installed in the desktop app".into())),
            "/api/update/rollback" => Err(Error::Value("Going back only works in the desktop app".into())),
            _ => Ok(Resp::not_found()),
        }
    }
}

trait MapOrder {
    fn map_order(self) -> Self;
}

impl MapOrder for Resp {
    fn map_order(self) -> Self {
        self
    }
}

/// The engine address the feed reads (`lambda: config.get().get("engine_url", "")`).
struct EngineUrl(Mutex<Option<Arc<Mutex<String>>>>);

impl EngineUrl {
    fn with_store(&self, s: Arc<Mutex<String>>) {
        *self.0.lock() = Some(s);
    }
    fn set(&self, url: &str) {
        if let Some(s) = self.0.lock().as_ref() {
            *s.lock() = url.to_string();
        }
    }
}

static ENGINE_URL: EngineUrl = EngineUrl(Mutex::new(None));

/// `start(app)`: the web server (an error when the port is taken), the game
/// data feed.
pub fn start(app: &Arc<HudBuilderApp>) -> std::io::Result<u16> {
    let port = scc_core::util::int(&app.cfg()["http_port"], 8800) as u16;
    let host = app.host();
    let server = app.bind(&host, port)?;
    let port = server.port;
    *app.server.lock() = Some((server, host));
    clean_up_old_update(&app.data_dir);
    app.engine.clone().start();
    if app.embed.is_some() {
        log().info(format!("Custom design (HUD Builder) - http://localhost:{}/", port));
    } else {
        log().info(format!("HUD Builder {} running - http://localhost:{}/", app.updater.current, port));
    }
    Ok(port)
}

/// `clean_up_old_update()`: the previous update's download, once the new version runs.
fn clean_up_old_update(data_dir: &Path) {
    let dir = data_dir.join("_update");
    if dir.is_dir() {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(30));
            let _ = std::fs::remove_dir_all(dir);
        });
    }
}

/// The part (`PartApp`) the app runs.
pub struct Part {
    pub app: Arc<HudBuilderApp>,
}

impl scc_core::part::PartApp for Part {
    fn port(&self) -> u16 {
        self.app.server_port().unwrap_or(8800)
    }
    fn version(&self) -> String {
        self.app.updater.current.clone()
    }
    fn busy(&self) -> Option<String> {
        self.app.updater.busy()
    }
    fn stop(&self) {
        self.app.stop();
    }
}

#[allow(dead_code)]
fn unused(_: &HudBuilderApp) -> String {
    String::new()
}
