//! Port of apps/gfxengine/tests/test_gfx.py: ServerTests.test_engine (the
//! web server end to end, on a free port).

mod common;

use common::{root, table_json};
use scc_gfxengine::engine::{Engine, Paths};
use scc_gfxengine::project::{blank_comp, blank_layer};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read};
use std::time::{Duration, Instant};

struct Client {
    base: String,
}

impl Client {
    fn agent(&self) -> &'static ureq::Agent {
        scc_shared::enginelink::agent()
    }

    fn get_status(&self, path: &str, headers: &[(&str, &str)]) -> (u16, Vec<u8>) {
        let mut req = self.agent().get(format!("{}{}", self.base, path));
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let mut r = req.call().unwrap();
        let st = r.status().as_u16();
        let mut out = vec![];
        r.body_mut().as_reader().read_to_end(&mut out).unwrap();
        (st, out)
    }

    fn get(&self, path: &str) -> Vec<u8> {
        let (st, body) = self.get_status(path, &[]);
        assert!(st < 400, "{} {} {}", path, st, String::from_utf8_lossy(&body));
        body
    }

    fn json(&self, path: &str) -> Value {
        serde_json::from_slice(&self.get(path)).unwrap()
    }

    fn state(&self) -> Value {
        self.json("/api/state")
    }

    fn try_post(&self, path: &str, body: &[u8], headers: &[(&str, &str)]) -> Result<Value, (u16, Value)> {
        let mut req = self.agent().post(format!("{}{}", self.base, path));
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let mut r = req.send(body).unwrap();
        let st = r.status().as_u16();
        let text = r.body_mut().read_to_string().unwrap();
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::String(text));
        if st >= 400 {
            Err((st, v))
        } else {
            Ok(v)
        }
    }

    fn post(&self, path: &str, body: Value) -> Value {
        self.try_post(path, body.to_string().as_bytes(), &[("Content-Type", "application/json")]).unwrap_or_else(|e| panic!("{} {:?}", path, e))
    }

    fn post_err(&self, path: &str, body: Value) -> (u16, Value) {
        self.try_post(path, body.to_string().as_bytes(), &[("Content-Type", "application/json")]).expect_err(path)
    }

    fn upload(&self, path: &str, body: &[u8], filename: &str) -> Value {
        self.try_post(path, body, &[("X-Filename", filename)]).unwrap_or_else(|e| panic!("{} {:?}", path, e))
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn read_event(r: &mut impl BufRead) -> Value {
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).unwrap() == 0 {
            panic!("stream ended");
        }
        if let Some(rest) = line.strip_prefix("data: ") {
            return serde_json::from_str(rest.trim_end()).unwrap();
        }
    }
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let im = image::RgbImage::from_pixel(w, h, image::Rgb([255, 0, 0]));
    let mut out = std::io::Cursor::new(vec![]);
    im.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn has_row(table: &Value, k: &str, v: &str) -> bool {
    table.as_array().unwrap().iter().any(|r| r[0] == k && r[1] == v)
}

#[test]
fn server_engine() {
    let tmp = tempfile::tempdir().unwrap();
    let port = free_port();
    let settings_path = tmp.path().join("settings.json");
    std::fs::write(&settings_path, format!("{{\"http_port\": {}}}", port)).unwrap();
    let engine = Engine::new(Paths {
        settings: settings_path,
        data_dir: tmp.path().to_path_buf(),
        workspaces_dir: tmp.path().join("workspaces"),
        starter: Some(root().join("starter")),
        library_dir: tmp.path().join("library"),
        legacy_dir: Some(tmp.path().join("none")),
    })
    .unwrap();
    scc_gfxengine::server::start(&engine).unwrap();
    let c = Client { base: format!("http://127.0.0.1:{}", port) };
    let base = c.base.clone();

    for path in ["/control", "/output", "/runtime.js", "/control.js", "/composer.js", "/pages.js", "/control.css", "/vendor/lottie.min.js",
                 "/fonts/Inter.ttf", "/assets-ui/icon.png", "/home.js", "/assets-ui/logo.png", "/assets-ui/badge.png"] {
        assert!(!c.get(path).is_empty(), "{}", path);
    }
    let state = c.state();
    assert!(state["project"]["compositions"].as_array().unwrap().len() >= 4); // the starter graphics
    assert_eq!(c.json("/api/hello")["app"], "scc-gfx-engine");
    // SCC Broadcast Engine's Settings > Performance: the output pages' frame reports.
    assert!(String::from_utf8_lossy(&c.get("/output")).contains("perfMeter"));
    let pf = c.try_post("/api/perf/frame", br#"{"page": "/output", "fps": 30, "long_frames": 1, "worst_ms": 61}"#, &[("Content-Type", "text/plain")]);
    eprintln!("perf/frame: {:?}", pf);
    let perf = c.json("/api/perf");
    assert_eq!(perf["pid"], std::process::id());
    assert!(perf["frames"].as_array().unwrap().iter().any(|f| f["page"] == "/output" && f["fps"].as_f64() == Some(30.0)));
    assert_eq!(c.json("/api/perf/watch")["watch"], true); // (asked for just now)
    // A new graphic with a text field, cued and taken.
    let mut comp = blank_comp("Test");
    comp["layers"].as_array_mut().unwrap().push(blank_layer("text", &[("field", json!("Name")), ("text", json!("{{Match!Left}}"))]));
    let cid = c.post("/api/comp/new", json!({"comp": comp}))["comp"]["id"].as_str().unwrap().to_string();
    c.post("/api/cue", json!({"id": cid}));
    c.post("/api/values", json!({"id": cid, "values": {"Name": "Owen"}}));
    c.post("/api/take", json!({"transition": "cut"}));
    let live = c.state()["live"].clone();
    assert!(live["program"]["on"].as_array().unwrap().contains(&json!(cid)));
    assert!(c.state()["data"].get("now").is_some());
    // Animations after a stinger TAKE: delayed by the take bar's setting (saved in the project).
    c.post("/api/project", json!({"stinger_anim_delay": "1200"}));
    let project = c.state()["project"].clone();
    assert_eq!((&project["stinger_anim_delay"], &project["name"]), (&json!(1200), &state["project"]["name"]));
    c.post_err("/api/project", json!({"stinger_anim_delay": "soon"}));
    // The stream: everything first, then only what changed (a cue: not the project).
    {
        let r = c.agent().get(format!("{}/api/stream", base)).call().unwrap();
        let mut rd = BufReader::new(r.into_body().into_reader());
        let first = read_event(&mut rd);
        for k in ["project", "live", "data"] {
            assert!(first.get(k).is_some(), "{}", k);
        }
        c.post("/api/cue", json!({"id": cid, "on": false}));
        let after = read_event(&mut rd);
        assert!(after.get("live").is_some());
        assert!(after.get("project").is_none());
    }
    assert_eq!(live["program"]["values"][&cid]["Name"], "Owen");
    // Bitfocus Companion: Preview, Program, Take and the quick functions.
    let cs = c.json("/api/companion");
    let mine = cs["graphics"].as_array().unwrap().iter().find(|g| g["id"] == json!(cid)).unwrap().clone();
    assert_eq!((&mine["name"], &mine["program"]), (&json!("Test"), &json!(true)));
    let r = c.post("/api/companion", json!({"action": "program", "id": "test", "mode": "toggle"})); // (by name)
    assert_eq!(r["graphics"].as_array().unwrap().iter().find(|g| g["id"] == json!(cid)).unwrap()["program"], false);
    let r = c.post("/api/companion", json!({"action": "preview", "id": cid, "mode": "on"}));
    assert_eq!((&r["variables"]["preview"], &r["states"]["preview_any"]), (&json!("Test"), &json!(true)));
    let r = c.post("/api/companion", json!({"action": "take", "transition": "cut"}));
    assert!(r["variables"]["program"].as_str().unwrap().contains("Test"));
    let mut r = Value::Null;
    for quick in ["score_left_up", "score_left_up", "score_right_up", "score_left_down", "clock_brb", "caster_3"] {
        r = c.post("/api/companion", json!({"action": "run", "id": quick}));
    }
    assert_eq!((&r["variables"]["left_score"], &r["variables"]["right_score"]), (&json!("1"), &json!("1")));
    assert!(r["states"]["clock_brb"] == true && r["states"]["caster_3"] == true);
    let r = c.post("/api/companion", json!({"action": "clear", "bus": "both"}));
    assert!(r["states"]["program_any"] == false && r["states"]["preview_any"] == false);
    c.post("/api/companion", json!({"action": "run", "id": "score_reset"}));
    // (SCC Broadcast Engine's module: swap sides, best of, scores, workspaces, tournaments)
    let g0 = (r["variables"]["left_name"].clone(), r["variables"]["right_name"].clone());
    let r = c.post("/api/companion", json!({"action": "run", "id": "swap_sides"}));
    assert_eq!((r["variables"]["right_name"].clone(), r["variables"]["left_name"].clone()), g0);
    c.post("/api/companion", json!({"action": "run", "id": "swap_sides"}));
    let r = c.post("/api/companion", json!({"action": "run", "id": "best_of_5"}));
    assert!(r["states"]["best_of_5"] == true && r["states"]["best_of_3"] == false);
    let r = c.post("/api/companion", json!({"action": "score", "side": "left", "value": 2}));
    assert_eq!((&r["variables"]["series"], &r["variables"]["game_number"]), (&json!("2-0"), &json!("3")));
    let r = c.post("/api/companion", json!({"action": "best_of", "value": 3}));
    c.post("/api/companion", json!({"action": "run", "id": "score_reset"}));
    assert!(!r["workspaces"].as_array().unwrap().is_empty() && scc_gfxengine::py::truthy(&r["workspace"]));
    c.post("/api/companion", json!({"action": "workspace", "id": r["workspaces"][0]["name"]})); // (by name: already open)
    c.post_err("/api/companion", json!({"action": "team", "side": "left", "team": "No such team"}));
    c.post_err("/api/companion", json!({"action": "preview", "id": "no such graphic"}));
    c.post("/api/cue", json!({"id": cid}));
    c.post("/api/take", json!({"transition": "cut"}));
    // Files: a picture, and a CSV (which becomes a data source).
    let buf = png(40, 20);
    let r = c.upload("/api/upload", &buf, "logo%20one.png");
    assert_eq!(r["assets"], json!(["assets/logo one.png"]));
    assert_eq!(c.get("/assets/logo%20one.png"), buf);
    let r = c.upload("/api/upload", b"Team,Score\nSCC,5\n", "scores.csv");
    assert_eq!(r["sources"][0]["path"], "assets/scores.csv");
    let want = json!([["Team", "Score"], ["SCC", "5"]]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && c.state()["data"]["tables"].get("scores") != Some(&want) {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(c.state()["data"]["tables"]["scores"], want);
    // Refused files say what to do instead.
    let (_, err) = c.try_post("/api/upload", b"x", &[("X-Filename", "intro.aep")]).unwrap_err();
    assert!(err["error"].as_str().unwrap().contains("Lottie"), "{}", err);
    // Video in parts (the outputs seek in it).
    let stinger = state["project"]["transitions"].as_array().unwrap().iter().find(|t| t["type"] == "stinger").unwrap().clone();
    let (st, body) = c.get_status(&format!("/{}", stinger["src"].as_str().unwrap()), &[("Range", "bytes=0-99")]);
    assert_eq!((st, body.len()), (206, 100));
    // HTML export: the page, the player and the graphic's files.
    let first = state["project"]["compositions"][0].clone();
    let zbytes = c.get(&format!("/api/export?comps={}", first["id"].as_str().unwrap()));
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(zbytes)).unwrap();
    let names: std::collections::HashSet<String> = z.file_names().map(String::from).collect();
    for n in ["index.html", "gfx-data.js", "runtime.js", "vendor/lottie.min.js"] {
        assert!(names.contains(n), "{}", n);
    }
    let srcs: Vec<String> = first["layers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|l| l.get("src").and_then(Value::as_str).filter(|s| !s.is_empty() && !s.contains("{{")).map(String::from))
        .collect();
    assert!(!srcs.is_empty() && srcs.iter().all(|s| names.contains(s)), "{:?}", srcs);
    if first["layers"].as_array().unwrap().iter().any(|l| l.get("src") == Some(&json!("{{Global!BG loop}}"))) {
        assert!(names.contains("loops/scc-bg-loop.webm")); // (from the data)
    }
    let mut index = String::new();
    z.by_name("index.html").unwrap().read_to_string(&mut index).unwrap();
    assert!(index.contains("src=\"gfx-data.js\""));
    // Transitions are checked.
    c.post_err("/api/transitions", json!({"transitions": [{"type": "spin"}]}));
    // Fonts go in the library every workspace shares, and are known by their other names.
    let font = std::fs::read(root().join("web").join("fonts").join("Inter.ttf")).unwrap();
    let r = c.upload("/api/upload", &font, "MyFont.ttf");
    assert_eq!(r["assets"], json!(["library/fonts/MyFont.ttf"]));
    assert_eq!(c.get("/library/fonts/MyFont.ttf"), font);
    let fonts = c.state()["fonts"].clone();
    let mine = fonts.as_array().unwrap().iter().find(|f| f["path"] == "library/fonts/MyFont.ttf").unwrap().clone();
    assert!(mine["aliases"].as_array().unwrap().contains(&json!("MyFont")));
    // Global configuration: set, a logo, and what HUDs read.
    let g = c.post("/api/global", json!({"global": {"left": {"name": "St. Clair Saints", "short": "SCC"}, "best_of": 5}}))["global"].clone();
    assert_eq!((&g["left"]["short"], &g["best_of"]), (&json!("SCC"), &json!(5)));
    let g = c.upload("/api/global/logo?side=right&name=gmu.png", &buf, "gmu.png")["global"].clone();
    assert!(g["right"]["logo"].as_str().unwrap().starts_with("assets/logos/"));
    let hud_view = c.json("/api/global")["global"].clone();
    assert_eq!(hud_view["right"]["logo_url"], json!(format!("{}/{}", base, g["right"]["logo"].as_str().unwrap())));
    assert!(has_row(&c.state()["data"]["tables"]["Global"], "Left short", "SCC"));
    // The tournament logo, sponsors and background loop.
    let g = c.upload("/api/global/logo?side=tournament&name=t.png", &buf, "t.png")["global"].clone();
    assert!(g["tournament_logo"].as_str().unwrap().starts_with("assets/logos/"));
    let g = c.upload("/api/global/logo?side=sponsor&name=s.png", &buf, "s.png")["global"].clone();
    assert!(g["sponsors"].as_array().unwrap().last().unwrap()["logo"].as_str().unwrap().ends_with(".png"));
    assert!(c.try_post("/api/global/logo?side=bgloop&name=x.png", &buf, &[("X-Filename", "x.png")]).is_err());
    let g = c.post("/api/global", json!({"global": {"bgloop": {"color": "#ff0000"}}}))["global"].clone();
    assert_eq!((&g["bgloop"]["color"], &g["bgloop"]["on"]), (&json!("#ff0000"), &json!(true)));
    let tables = c.state()["data"]["tables"].clone();
    assert!(has_row(&tables["Global"], "BG loop colour", "#ff0000"));
    assert_eq!(tables["Sponsors"].as_array().unwrap().last().unwrap()[0], g["sponsors"].as_array().unwrap().last().unwrap()["logo"]);
    // The ticker, the team list and the tournament.
    c.post("/api/global", json!({"global": {"ticker": ["Welcome", " ", "Follow us"]}}));
    assert!(has_row(&c.state()["data"]["tables"]["Global"], "Ticker", "Welcome  |  Follow us  |  "));
    let r = c.upload("/api/teams/import", b"Name,Short name\nHumber Hawks,HUM\nDurham Lords,DUR\n", "teams.csv");
    assert_eq!(r["added"], 2);
    let r = c.upload("/api/teams/logo?team=Humber%20Hawks&name=h.png", &buf, "h.png");
    let logo = r["logo"].as_str().unwrap().to_string();
    assert_eq!(c.get(&format!("/{}", logo.replace(' ', "%20"))), buf);
    assert!(String::from_utf8_lossy(&c.get("/library/teams.csv")).contains("Humber Hawks,HUM"));
    c.post("/api/global", json!({"global": {"tournament": {"top": {"size": 8, "teams": ["Humber Hawks", "Durham Lords"], "scores": {"R1 M1": ["3", "1"]}}}}}));
    let s2 = c.state();
    let tn = table_json(&s2["data"]["tables"]["Tournament"]);
    assert_eq!((tn["Top R2 M1 team 1"].as_str(), tn["Top R2 M1 team 1 short"].as_str(), tn["Top R2 M1 team 1 logo"].as_str()), ("Humber Hawks", "HUM", logo.as_str()));
    assert_eq!(s2["teams"].as_array().unwrap().len(), 2);
    c.post("/api/teams", json!({"teams": [s2["teams"][0]]}));
    let tnames: Vec<Value> = c.state()["teams"].as_array().unwrap().iter().map(|t| t["name"].clone()).collect();
    assert_eq!(tnames, vec![json!("Humber Hawks")]);
    // The clock: a countdown for Starting Soon.
    c.post("/api/global", json!({"global": {"clock": {"mode": "soon", "until": "19:30"}}}));
    let gl = table_json(&c.state()["data"]["tables"]["Global"]);
    assert_eq!((gl["Clock mode"].as_str(), gl["Clock until"].as_str(), gl["Clock label"].as_str(), gl["Clock zone"].as_str()), ("soon", "19:30", "STARTING SOON", "EST"));
    c.post("/api/global", json!({"global": {"clock": {"mode": "nope", "until": "later"}}}));
    assert_eq!(c.state()["global"]["clock"]["mode"], "time");
    // The upcoming schedule.
    c.post("/api/global", json!({"global": {"schedule": {"count": 1, "matches": [
        {"tournament": "NACE", "game": "VALORANT", "team1": "Humber Hawks", "team2": "SCC", "date": "2026-10-20", "time": "19:30"},
        {"tournament": "CRL"}]}}}));
    let sc = table_json(&c.state()["data"]["tables"]["Schedule"]);
    assert_eq!(
        (sc["Count"].as_str(), sc["Match 1 when"].as_str(), sc["Match 1 team 1 logo"].as_str(), sc["Match 1 show"].as_str(), sc["Match 2 show"].as_str()),
        ("1", "TUE 10/20  |  7:30 PM", logo.as_str(), "1", "")
    );
    // A game HUD's data: its own table, and the series score into Global
    // (a score it changes: the one it connects with stays out).
    c.post("/api/ingest", json!({"source": "League HUD", "game": "lol", "fields": {"Blue kills": 7, "Game time": "12:34"},
                                 "series": {"left": {"score": 3}, "right": {"score": 3}, "best_of": 7}}));
    assert_eq!(c.state()["global"]["left"]["score"], 0);
    // Nor the best of it connects with (Global's stays until the HUD's moves).
    let bo_before = c.state()["global"]["best_of"].clone();
    assert_ne!(bo_before, json!(7));
    c.post("/api/ingest", json!({"source": "League HUD", "game": "lol", "fields": {"Blue kills": 7, "Game time": "12:34"},
                                 "series": {"left": {"score": 2}, "right": {"score": 1}, "best_of": 7}}));
    let state2 = c.state();
    assert!(has_row(&state2["data"]["tables"]["League HUD"], "Blue kills", "7"));
    assert_eq!((&state2["global"]["left"]["score"], &state2["global"]["right"]["score"]), (&json!(2), &json!(1)));
    assert_eq!(state2["global"]["best_of"], bo_before);
    assert!(has_row(&state2["data"]["tables"]["Global"], "Game", "4"));
    assert!(state2["data"]["feeds"].get("League HUD").is_some());
    // Never its teams: Global's stay (a HUD's old match's teams kept replacing them).
    let pick = |g: &Value, s: &str| json!({"name": g[s]["name"], "short": g[s]["short"], "color": g[s]["color"]});
    let before = [pick(&state2["global"], "left"), pick(&state2["global"], "right")];
    for _ in 0..2 {
        c.post("/api/ingest", json!({"source": "League HUD", "game": "lol", "fields": {"Blue kills": 7},
            "series": {"left": {"name": "Bearrett + 2019 Kawhi", "short": "BK", "score": 2, "color": "#00ff00"},
                       "right": {"name": "Vixed + DnD", "short": "VD", "score": 1}}}));
    }
    let after = c.state()["global"].clone();
    assert_eq!([pick(&after, "left"), pick(&after, "right")], before);
    c.post("/api/ingest", json!({"source": "League HUD", "game": "lol", "fields": {"P1 NAME": "Faker", "P1 KDA": "5/0/2"}}));
    let stats = table_json(&c.state()["data"]["tables"]["Stats"]);
    assert_eq!((stats["Status"].as_str(), stats["MVP"].as_str(), stats["MVP team"].as_str()), ("LIVE", "Faker", "St. Clair Saints"));
    c.post("/api/stats/clear", json!({}));
    assert_eq!(table_json(&c.state()["data"]["tables"]["Stats"])["Status"], "");
    // Workspaces: a new empty one with a picture, opened; the SCC pack added to it; back again.
    let first_id = state2["workspace"]["id"].clone();
    let wid = c.post("/api/workspaces/create", json!({"name": "NACE Spring", "template": "empty", "open": false}))["id"].as_str().unwrap().to_string();
    c.upload(&format!("/api/workspaces/picture?id={}&name=cover.png", wid), &buf, "cover.png");
    let listed = c.json("/api/workspaces")["workspaces"].clone();
    let w = listed.as_array().unwrap().iter().find(|w| w["id"] == json!(wid)).unwrap().clone();
    assert!(scc_gfxengine::py::truthy(&w["picture"]));
    assert_eq!(c.get(&format!("/api/workspace-picture/{}", wid)), buf);
    c.post("/api/workspaces/open", json!({"id": wid}));
    let s3 = c.state();
    assert_eq!((&s3["workspace"]["id"], s3["project"]["compositions"].as_array().unwrap().len()), (&json!(wid), 0));
    assert_eq!(s3["global"]["left"]["name"], ""); // its own global configuration
    assert!(s3["fonts"].as_array().unwrap().iter().any(|f| f["path"] == "library/fonts/MyFont.ttf")); // the same fonts
    let pack = c.json("/api/pack")["graphics"].clone();
    let added = c.post("/api/pack/import", json!({}))["added"].clone();
    assert_eq!(added.as_array().unwrap().len(), pack.as_array().unwrap().len());
    let s3 = c.state();
    let comp0 = &s3["project"]["compositions"][0];
    let src = comp0["layers"].as_array().unwrap().iter().find_map(|l| l.get("src").and_then(Value::as_str).filter(|s| !s.is_empty())).unwrap();
    let quoted: String = src.split('/').map(|p| scc_core::util::quote(p)).collect::<Vec<_>>().join("/");
    assert!(!c.get(&format!("/{}", quoted)).is_empty());
    c.post_err("/api/workspaces/delete", json!({"id": wid})); // (it's open)
    c.post("/api/workspaces/open", json!({"id": first_id}));
    c.post("/api/workspaces/delete", json!({"id": wid}));
    assert!(!c.json("/api/workspaces")["workspaces"].as_array().unwrap().iter().any(|w| w["id"] == json!(wid)));
    assert_eq!(engine.settings.get()["workspace"], first_id);
    // The stream sends the whole state.
    {
        let r = c.agent().get(format!("{}/api/stream", base)).call().unwrap();
        let mut rd = BufReader::new(r.into_body().into_reader());
        assert!(read_event(&mut rd).get("live").is_some());
    }
    engine.stop();
}
