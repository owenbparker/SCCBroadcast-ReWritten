//! Port of apps/hudbuilder/tests/test_hud_builder.py: the HUD store, .scchud
//! files, design import, game data and the web server.
//! (test_embedded_tables is in src/embed.rs, the hudedit tests in src/hudedit/tests.rs.)
//!
//! The fixtures were made by the Python test: bug.fig is `_fig_file()`,
//! red4k.psd is `PSDImage.frompil(Image.new("RGBA", (3840, 2160), red))`.

use scc_hudbuilder::store::{tables, Error, Store};
use scc_hudbuilder::{config, designimport, enginefeed, fontnames, gamedata, pack, templates, HudBuilderApp};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\
\x00\x00\x00\rIDATx\x9cc\xf8\x0f\x00\x00\x01\x01\x00\x05\x18\xd8N\x00\x00\x00\x00IEND\xaeB`\x82";

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap()
}

fn bebas() -> Vec<u8> {
    std::fs::read(config::web_dir().join("fonts/BebasNeue.ttf")).unwrap()
}

fn new_store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    (dir, store)
}

fn s(v: &str) -> Value {
    json!(v)
}

fn id(h: &Value) -> String {
    h["id"].as_str().unwrap().to_string()
}

fn is_value_err<T: std::fmt::Debug>(r: Result<T, Error>) -> bool {
    matches!(r, Err(Error::Value(_)))
}

fn is_key_err<T: std::fmt::Debug>(r: Result<T, Error>) -> bool {
    matches!(r, Err(Error::Key(_)))
}

fn rows(t: &Value) -> HashMap<String, String> {
    t.as_array().unwrap().iter().map(|r| (r[0].as_str().unwrap().to_string(), r[1].as_str().unwrap_or("").to_string())).collect()
}

// --- StoreTests -----------------------------------------------------------------------------------

#[test]
fn create_from_template() {
    let (_d, store) = new_store();
    let hud = store.create(&s("Cup bug"), "valorant", Some(&templates::make("scorebug"))).unwrap();
    assert_eq!(hud["name"], "Cup bug");
    assert_eq!(hud["game"], "valorant");
    assert!(!hud["layers"].as_array().unwrap().is_empty());
    assert!(hud["vars"].as_array().unwrap().iter().any(|v| v["name"] == "Left score"));
    let ids: Vec<Value> = store.list().iter().map(|s| s["id"].clone()).collect();
    assert_eq!(ids, vec![hud["id"].clone()]);
}

#[test]
fn values_follow_variables() {
    let (_d, store) = new_store();
    let t = json!({"vars": [{"name": "Score", "kind": "number", "value": "0"}, {"name": "Planted", "kind": "toggle", "value": ""}]});
    let hud = store.create(&s("A"), "other", Some(&t)).unwrap();
    store.set_values(&id(&hud), &json!({"score": "3", "Planted": "true"})).unwrap();
    let r = rows(&tables(&store.get(&id(&hud)).unwrap())["HUD"]);
    assert_eq!(r["Score"], "3");
    assert_eq!(r["Planted"], "1");
    assert!(is_value_err(store.set_values(&id(&hud), &json!({"Nope": "1"}))));
    // The editor's save keeps the values, and drops a removed variable's.
    store.save_design(&id(&hud), &json!({"layers": [], "vars": [{"name": "Score", "kind": "number", "value": "0"}]})).unwrap();
    assert_eq!(store.get(&id(&hud)).unwrap()["values"], json!({"Score": "3"}));
}

#[test]
fn duplicate_variable_names_refused() {
    let (_d, store) = new_store();
    let hud = store.create(&s("A"), "other", None).unwrap();
    assert!(is_value_err(store.save_design(&id(&hud), &json!({"vars": [{"name": "X"}, {"name": "x"}]}))));
}

#[test]
fn assets() {
    let (_d, store) = new_store();
    let h = id(&store.create(&s("A"), "other", None).unwrap());
    assert_eq!(store.add_asset(&h, "logo.png", PNG, "").unwrap(), "assets/logo.png");
    assert_eq!(store.add_asset(&h, "logo.png", PNG, "").unwrap(), "assets/logo.png"); // same file: kept once
    let mut other = PNG.to_vec();
    other.push(b'x');
    assert_eq!(store.add_asset(&h, "logo.png", &other, "").unwrap(), "assets/logo 2.png");
    assert!(is_value_err(store.add_asset(&h, "evil.exe", b"MZ", "")));
    assert_eq!(store.asset_file(&h, "../hud.json").unwrap(), None);
    assert!(is_key_err(store.get("../etc")));
}

#[test]
fn scchud_round_trip() {
    let (_d, store) = new_store();
    let hud = store.create(&s("Share me"), "rl", Some(&templates::make("scorebug"))).unwrap();
    let h = id(&hud);
    store.add_asset(&h, "logo.png", PNG, "").unwrap();
    store.set_values(&h, &json!({"Left score": "2"})).unwrap();
    let blob = pack::export(&store, &h).unwrap();
    let copy = pack::import(&store, &blob).unwrap();
    assert_ne!(copy["id"], hud["id"]);
    assert_eq!(copy["name"], "Share me");
    assert_eq!(copy["game"], "rl");
    assert_eq!(copy["layers"].as_array().unwrap().len(), hud["layers"].as_array().unwrap().len());
    assert_eq!(store.assets(&id(&copy)).unwrap(), vec!["assets/logo.png".to_string()]);
    assert_eq!(copy["values"], json!({})); // values aren't shared
    assert!(is_value_err(pack::import(&store, b"not a zip")));
}

#[test]
fn font_names() {
    let got = fontnames::names(&bebas());
    assert_eq!(got.get("postscript").map(String::as_str), Some("BebasNeue-Regular"));
    assert!(fontnames::names(b"not a font").is_empty());
}

fn sccgfx() -> Vec<u8> {
    let comp = json!({"name": "Scorebug", "width": 3840, "height": 2160, "layers": [
        {"id": "a", "type": "text", "name": "Left name", "field": "Left team", "text": "BLUE", "x": 100, "y": 200, "w": 800, "h": 100, "font": "BebasNeue-Regular"},
        {"id": "b", "type": "text", "name": "Event", "field": "Event", "text": "{{Global!Event}}", "x": 0, "y": 0, "w": 400, "h": 80},
        {"id": "c", "type": "image", "name": "Logo", "src": "assets/logos/blue.png", "x": 0, "y": 0, "w": 200, "h": 200}]});
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default();
    z.start_file("scc-gfx.json", o).unwrap();
    z.write_all(json!({"format": "scc-gfx", "compositions": [comp]}).to_string().as_bytes()).unwrap();
    z.start_file("files/assets/logos/blue.png", o).unwrap();
    z.write_all(b"\x89PNG fake").unwrap();
    z.start_file("files/library/BebasNeue.ttf", o).unwrap();
    z.write_all(&bebas()).unwrap();
    z.start_file("files/assets/../../escape.png", o).unwrap();
    z.write_all(b"x").unwrap();
    z.finish().unwrap().into_inner()
}

fn flat(layers: &Value) -> HashMap<String, Value> {
    let mut out = HashMap::new();
    for l in layers.as_array().unwrap() {
        out.insert(l["name"].as_str().unwrap_or("").to_string(), l.clone());
        for c in l.get("children").and_then(Value::as_array).into_iter().flatten() {
            out.insert(c["name"].as_str().unwrap_or("").to_string(), c.clone());
        }
    }
    out
}

#[test]
fn import_sccgfx() {
    let (d, store) = new_store();
    let h = id(&store.create(&s("Bug"), "other", Some(&json!({"layers": [], "vars": []}))).unwrap());
    let r = designimport::import_design(&store, &h, "bug.sccgfx", &sccgfx()).unwrap();
    let by = flat(&r["layers"]);
    // A field becomes a HUD variable; one already reading Global keeps its link.
    let vars: Vec<&Value> = r["vars"].as_array().unwrap().iter().map(|v| &v["name"]).collect();
    assert_eq!(vars, vec![&json!("Left team")]);
    assert_eq!(by["Left name"]["text"], "{{HUD!Left team}}");
    assert_eq!(by["Event"]["text"], "{{Global!Event}}");
    assert_eq!(r["linked"], 1);
    // Halved from 4K, pictures in the HUD's own assets, the font saved by its PostScript name.
    assert_eq!(by["Left name"]["w"], 400);
    let src = by["Logo"]["src"].as_str().unwrap();
    assert!(src.starts_with("assets/Scorebug/logos/"), "{src}");
    let assets = store.assets(&h).unwrap();
    assert!(assets.iter().any(|a| a == src));
    assert!(assets.iter().any(|a| a == "assets/BebasNeue-Regular.ttf"));
    assert_eq!(r["fonts_missing"], json!([]));
    assert!(!d.path().join("escape.png").exists());
}

#[test]
fn import_psd() {
    let (_d, store) = new_store();
    let h = id(&store.create(&s("Bug"), "other", Some(&json!({"layers": [], "vars": []}))).unwrap());
    let r = designimport::import_design(&store, &h, "overlay.psd", &fixture("red4k.psd")).unwrap();
    let layers = r["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0]["w"], 1920);
    let src = layers[0]["src"].as_str().unwrap();
    assert!(store.assets(&h).unwrap().iter().any(|a| a == src));
}

#[test]
fn import_figma() {
    let (_d, store) = new_store();
    let h = id(&store.create(&s("Bug"), "other", Some(&json!({"layers": [], "vars": []}))).unwrap());
    let r = designimport::import_design(&store, &h, "bug.fig", &fixture("bug.fig")).unwrap();
    let by: HashMap<String, Value> =
        r["layers"].as_array().unwrap().iter().map(|l| (l["name"].as_str().unwrap().to_string(), l.clone())).collect();
    assert_eq!(r["name"], "bug");
    // Positions inside the frame, halved from 3840 wide.
    let bar = &by["Bar"];
    assert_eq!((&bar["type"], &bar["x"], &bar["y"], &bar["w"]), (&json!("rect"), &json!(100), &json!(900), &json!(400)));
    assert_eq!((&bar["fill"], bar["radius"].as_f64()), (&json!("#ff0000"), Some(10.0)));
    let score = &by["Score"];
    assert_eq!((&score["type"], &score["text"], score["size"].as_f64()), (&json!("text"), &json!("3 - 1"), Some(32.0)));
    assert_eq!(by["Arrow"]["type"], "image");
    let src = by["Arrow"]["src"].as_str().unwrap();
    let file = store.asset_file(&h, &src["assets/".len()..]).unwrap().unwrap();
    assert!(std::fs::read_to_string(file).unwrap().contains(r#"d="M0 0 L100 0 L50 80 Z""#));
    assert_eq!((&score["font"], &r["fonts_missing"]), (&json!("Bebas Neue"), &json!([]))); // (one HUD Builder has)
}

#[test]
fn game_data() {
    for game in gamedata::GAMES {
        let cat = gamedata::catalog(game);
        let mut tokens = vec![];
        let mut guide = false;
        for g in &cat {
            for f in g["fields"].as_array().unwrap() {
                tokens.push(f["token"].as_str().unwrap().to_string());
                if g["table"] != "Global" && f["guide"] == json!(true) {
                    guide = true;
                }
            }
        }
        let n = tokens.len();
        tokens.sort();
        tokens.dedup();
        assert_eq!(n, tokens.len(), "{game}");
        assert!(guide, "{game}");
    }
    assert!(gamedata::catalog("lol")
        .iter()
        .flat_map(|g| g["fields"].as_array().unwrap().clone())
        .any(|f| f["token"] == "{{League HUD!KILLS LEFT}}"));
    assert_eq!(gamedata::samples("lol")["Global"][0], json!(["Field", "Value"]));
    assert_eq!(enginefeed::normalise("").unwrap(), "http://127.0.0.1:8782");
    assert_eq!(enginefeed::normalise("192.168.1.20").unwrap(), "http://192.168.1.20:8782");
    // Pictures in the engine's tables get its address (or the HUD's, for what a HUD sends).
    let changes = Arc::new(Mutex::new(0));
    let c2 = changes.clone();
    let feed = enginefeed::EngineFeed::new(String::new, move || *c2.lock().unwrap() += 1);
    feed.take("http://10.0.0.5:8782", &json!({"feeds": {"League HUD": {"game": "lol"}}, "tables": {
        "Global": [["Field", "Value"], ["Left logo", "global/left.png"], ["Left name", "Blue"]],
        "League HUD": [["Field", "Value"], ["LOGO LEFT", "assets/logos/a.png"], ["KILLS LEFT", "4"]],
        "HUDs": [["Field", "Value"], ["League HUD In-game HUD", "http://10.0.0.9:8777/overlay"]]}}));
    let t = feed.tables();
    assert_eq!(t["Global"][1][1], "http://10.0.0.5:8782/global/left.png");
    assert_eq!(t["League HUD"][1][1], "http://10.0.0.9:8777/assets/logos/a.png");
    assert_eq!(t["League HUD"][2][1], "4");
    assert_eq!(*changes.lock().unwrap(), 1);
}

#[test]
fn import_refuses_other_files() {
    let (_d, store) = new_store();
    let h = id(&store.create(&s("Bug"), "other", Some(&json!({"layers": [], "vars": []}))).unwrap());
    assert!(is_value_err(designimport::import_design(&store, &h, "x.sccgfx", b"not a zip")));
    assert!(is_value_err(designimport::import_design(&store, &h, "x.psd", b"not a psd")));
    assert!(is_value_err(designimport::import_design(&store, &h, "x.fig", b"not a fig")));
}

// --- DeleteDuplicateTests -------------------------------------------------------------------------

fn huds_store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("huds"));
    (dir, store)
}

#[test]
fn duplicate_is_its_own_hud() {
    let (_d, store) = huds_store();
    let hud = store.create(&s("Bug"), "valorant", Some(&templates::make("scorebug"))).unwrap();
    let h = id(&hud);
    store.add_asset(&h, "logo.png", PNG, "").unwrap();
    let a = store.duplicate(&h, None).unwrap();
    let b = store.duplicate(&h, None).unwrap();
    assert_eq!((a["name"].as_str(), b["name"].as_str()), (Some("Bug copy"), Some("Bug copy 2")));
    assert_eq!(a["layers"], hud["layers"]);
    assert_eq!(store.assets(&id(&a)).unwrap(), vec!["assets/logo.png".to_string()]);
    // (changing the copy leaves the original as it was)
    store.save_design(&id(&a), &json!({"layers": []})).unwrap();
    assert!(!store.get(&h).unwrap()["layers"].as_array().unwrap().is_empty());
}

#[test]
fn delete_keeps_a_backup_to_bring_back() {
    let (_d, store) = huds_store();
    let h = id(&store.create(&s("Bug"), "cod", None).unwrap());
    store.add_asset(&h, "logo.png", PNG, "").unwrap();
    store.delete(&h, true).unwrap();
    assert!(store.list().is_empty());
    let gone = store.deleted();
    let got: Vec<(Value, Value, Value)> = gone.iter().map(|d| (d["id"].clone(), d["name"].clone(), d["game"].clone())).collect();
    assert_eq!(got, vec![(json!(h), json!("Bug"), json!("cod"))]);
    // (a new HUD with the same name meanwhile: the one brought back gets "Bug 2")
    store.create(&s("Bug"), "other", None).unwrap();
    let back = store.undelete(gone[0]["tid"].as_str().unwrap()).unwrap();
    assert_eq!((back["id"].as_str(), back["name"].as_str()), (Some(h.as_str()), Some("Bug 2")));
    assert_eq!(store.assets(&h).unwrap(), vec!["assets/logo.png".to_string()]);
    assert!(store.deleted().is_empty());
    assert!(is_key_err(store.undelete("../../etc-1234567890")));
}

#[test]
fn half_made_import_really_goes() {
    let (_d, store) = huds_store();
    let h = id(&store.create(&s("Half"), "other", None).unwrap());
    store.delete(&h, false).unwrap();
    assert!(store.deleted().is_empty());
}

// --- ServerTests ----------------------------------------------------------------------------------

struct Server {
    app: Arc<HudBuilderApp>,
    base: String,
    _dir: tempfile::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.app.stop();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn server() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config::open(&dir.path().join("config.json"));
    cfg.update(&json!({"http_port": free_port()})).unwrap();
    let data: PathBuf = dir.path().to_path_buf();
    let app = HudBuilderApp::new(cfg, data.join("huds"), None, data, config::web_dir());
    let port = scc_hudbuilder::app::start(&app).unwrap();
    Server { app, base: format!("http://127.0.0.1:{port}"), _dir: dir }
}

enum Out {
    Json(Value),
    Bytes(Vec<u8>),
}

impl Out {
    fn json(self) -> Value {
        match self {
            Out::Json(v) => v,
            Out::Bytes(b) => panic!("not JSON: {}", String::from_utf8_lossy(&b)),
        }
    }
    fn bytes(self) -> Vec<u8> {
        match self {
            Out::Bytes(b) => b,
            Out::Json(v) => v.to_string().into_bytes(),
        }
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().http_status_as_error(false).proxy(None).build().into()
}

/// `call(path, body, raw)`: (status, body; JSON when the reply says it is).
fn call(srv: &Server, path: &str, body: Option<&[u8]>) -> (u16, Out) {
    let url = format!("{}{}", srv.base, path);
    let a = agent();
    let resp = match body {
        Some(b) => a.post(&url).send(b),
        None => a.get(&url).call(),
    }
    .unwrap();
    let status = resp.status().as_u16();
    let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let mut buf = vec![];
    resp.into_body().into_reader().read_to_end(&mut buf).unwrap();
    if ctype.starts_with("application/json") {
        (status, Out::Json(serde_json::from_slice(&buf).unwrap()))
    } else {
        (status, Out::Bytes(buf))
    }
}

fn ok(srv: &Server, path: &str, body: Option<&[u8]>) -> Out {
    let (st, out) = call(srv, path, body);
    assert_eq!(st, 200, "{path}");
    out
}

fn post(srv: &Server, path: &str, body: Value) -> Value {
    ok(srv, path, Some(body.to_string().as_bytes())).json()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn pages_and_flow() {
    let srv = server();
    for page in ["/", "/runtime.js", "/editor.js", "/app.js", "/panel.js", "/fonts/Inter.ttf", "/assets/app_icon.png"] {
        assert!(!ok(&srv, page, None).bytes().is_empty(), "{page}");
    }
    let hud = post(&srv, "/api/huds", json!({"name": "Live", "template": "scorebug"}))["hud"].clone();
    let hid = id(&hud);
    assert!(contains(&ok(&srv, &format!("/hud/{hid}"), None).bytes(), b"runtime.js"));
    assert!(contains(&ok(&srv, &format!("/control/{hid}"), None).bytes(), b"Panel.render"));
    // The player finds the web folder's files beside the HUD's own pictures.
    assert!(!ok(&srv, &format!("/huds/{hid}/fonts/BebasNeue.ttf"), None).bytes().is_empty());
    let up = ok(&srv, &format!("/api/huds/{hid}/asset?name=logo.png"), Some(PNG)).json();
    assert_eq!(up["path"], "assets/logo.png");
    assert_eq!(ok(&srv, &format!("/huds/{hid}/assets/logo.png"), None).bytes(), PNG);
    let out = post(&srv, &format!("/api/huds/{hid}/values"), json!({"values": {"Left score": "4"}}));
    assert_eq!(rows(&out["tables"]["HUD"])["Left score"], "4");
    assert_eq!(post(&srv, &format!("/api/huds/{hid}/shown"), json!({"shown": false}))["shown"], false);
    let saved = post(&srv, &format!("/api/huds/{hid}/save"), json!({"name": "Renamed", "layers": []}));
    assert!(saved["rev"].as_i64().unwrap() > 1);
    assert_eq!(ok(&srv, &format!("/api/huds/{hid}"), None).json()["name"], "Renamed");
    let blob = ok(&srv, &format!("/api/huds/{hid}/export"), None).bytes();
    assert!(blob.starts_with(b"PK"));
    assert_eq!(ok(&srv, "/api/import", Some(&blob)).json()["hud"]["name"], "Renamed");
    assert_eq!(call(&srv, "/api/huds/nothere1/save", Some(br#"{"layers": []}"#)).0, 404);
    // Delete only with the HUD's name typed, and it's kept to bring back.
    assert_eq!(call(&srv, &format!("/api/huds/{hid}/delete"), Some(b"{}")).0, 400);
    let dup = post(&srv, &format!("/api/huds/{hid}/duplicate"), json!({"name": "Renamed copy"}))["hud"].clone();
    assert_eq!(dup["name"], "Renamed copy");
    let st = post(&srv, &format!("/api/huds/{hid}/delete"), json!({"confirm": "renamed"}));
    let ids: Vec<&Value> = st["huds"].as_array().unwrap().iter().map(|h| &h["id"]).collect();
    assert!(!ids.contains(&&json!(hid)));
    assert!(ids.contains(&&dup["id"]));
    let tid = st["deleted"].as_array().unwrap().iter().find(|d| d["id"] == json!(hid)).unwrap()["tid"].clone();
    let back = post(&srv, "/api/huds/undelete", json!({"tid": tid}));
    assert_eq!(back["hud"]["id"], json!(hid));
    assert_eq!(ok(&srv, &format!("/huds/{hid}/assets/logo.png"), None).bytes(), PNG);
    assert!(!back["state"]["deleted"].as_array().unwrap().iter().any(|d| d["id"] == json!(hid)));
}

// --- Custom design (embed.py), as a game HUD starts it ----------------------------------------------

#[test]
fn embedded_custom_design() {
    use scc_hudbuilder::embed;
    let dir = tempfile::tempdir().unwrap();
    let kills = Arc::new(Mutex::new(5));
    let k2 = kills.clone();
    let snapshot: embed::SnapshotFn = Arc::new(move || {
        Ok(json!({"fields": {"KILLS LEFT": *k2.lock().unwrap()},
                  "series": {"left": {"name": "Blue", "score": 1}, "right": {"name": "Red", "score": 0}, "best_of": 3}}))
    });
    let port = free_port();
    let app = embed::start(embed::Options {
        game: "lol".into(),
        title: "League HUD".into(),
        snapshot,
        data_dir: dir.path().to_path_buf(),
        port: Some(port),
        host_url: embed::HostUrl::Fixed("http://127.0.0.1:8777".into()),
    })
    .expect("started");
    assert_eq!(embed::url(Some(&app)), format!("http://localhost:{port}/"));
    let srv = Server { app: app.clone(), base: format!("http://127.0.0.1:{port}"), _dir: tempfile::tempdir().unwrap() };
    let st = ok(&srv, "/api/state", None).json();
    assert_eq!(st["embed"], json!({"game": "lol", "title": "League HUD", "host_url": "http://127.0.0.1:8777"}));
    assert_eq!(st["app"]["update"], Value::Null);
    // (a new HUD is for the host's game, whatever the page asks)
    let hud = post(&srv, "/api/huds", json!({"name": "Mine", "game": "valorant"}))["hud"].clone();
    assert_eq!(hud["game"], "lol");
    let hid = id(&hud);
    let got = ok(&srv, &format!("/api/huds/{hid}"), None).json();
    assert_eq!(rows(&got["tables"]["League HUD"])["KILLS LEFT"], "5");
    assert_eq!(rows(&got["tables"]["Global"])["Left name"], "Blue");
    // Files in the game HUD's data folder.
    assert!(dir.path().join("hud-builder/config.json").exists());
    assert!(dir.path().join("hud-builder/huds").join(&hid).join("hud.json").exists());
    // The data follows the game HUD's (read every 0.2 s).
    *kills.lock().unwrap() = 7;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let got = ok(&srv, &format!("/api/huds/{hid}"), None).json();
        if rows(&got["tables"]["League HUD"])["KILLS LEFT"] == "7" {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the data didn't follow");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // A second one on the same port: None (logged), the first carries on.
    let again = embed::start(embed::Options {
        game: "lol".into(),
        title: "League HUD".into(),
        snapshot: Arc::new(|| Ok(json!({}))),
        data_dir: tempfile::tempdir().unwrap().path().to_path_buf(),
        port: Some(port),
        host_url: embed::HostUrl::Fixed(String::new()),
    });
    assert!(again.is_none());
    assert_eq!(embed::url(None), "");
    assert!(embed::open_window(None, "Custom design").is_err());
}

// --- the HUD page's live stream (/api/huds/<id>/stream) ----------------------------------------------

/// The next `data:` event (keep-alives skipped).
fn next_event(r: &mut impl std::io::BufRead) -> Value {
    loop {
        let mut line = String::new();
        assert!(r.read_line(&mut line).unwrap() > 0, "stream ended");
        if let Some(d) = line.strip_prefix("data: ") {
            return serde_json::from_str(d.trim_end()).unwrap();
        }
    }
}

#[test]
fn stream_follows_the_hud() {
    let srv = server();
    let hud = post(&srv, "/api/huds", json!({"name": "Live", "template": "scorebug"}))["hud"].clone();
    let hid = id(&hud);
    let resp = agent().get(&format!("{}/api/huds/{hid}/stream", srv.base)).call().unwrap();
    assert_eq!(resp.headers().get("content-type").unwrap(), "text/event-stream");
    let mut r = std::io::BufReader::new(resp.into_body().into_reader());
    let mut first = String::new();
    r.read_line(&mut first).unwrap();
    assert_eq!(first, "retry: 1000\n");
    // The whole HUD first (as GET /api/huds/<id> has it)...
    let ev = next_event(&mut r);
    let got = ok(&srv, &format!("/api/huds/{hid}"), None).json();
    assert_eq!(ev, got);
    // ...again when it changes (values: a new rev)...
    post(&srv, &format!("/api/huds/{hid}/values"), json!({"values": {"Left score": "2"}}));
    let ev = next_event(&mut r);
    assert_eq!(rows(&ev["tables"]["HUD"])["Left score"], "2");
    assert!(ev.get("layers").is_some());
    // ...and {"gone": true} when it's deleted.
    post(&srv, &format!("/api/huds/{hid}/delete"), json!({"confirm": "live"}));
    assert_eq!(next_event(&mut r), json!({"gone": true}));
    assert_eq!(call(&srv, "/api/huds/hnothere1/stream", None).0, 404);
}
