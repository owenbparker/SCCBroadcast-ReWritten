//! Port of apps/gfxengine/tests/test_gfx.py: HudBoardTests, HudLookTests,
//! ShareTests (a graphic exported as a .sccgfx file and imported into
//! another engine; layers pasted from another workspace).

mod common;

use common::{engine, root};
use scc_gfxengine::engine::Engine;
use scc_gfxengine::error::Error;
use scc_gfxengine::{export, share};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::Arc;

fn png(rgba: [u8; 4]) -> Vec<u8> {
    let im = image::RgbaImage::from_pixel(4, 4, image::Rgba(rgba));
    let mut out = std::io::Cursor::new(vec![]);
    im.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn add(e: &Engine, name: &str, blob: &[u8]) -> Value {
    e.upload(name, blob, blob.len(), None, false, None).unwrap()
}

fn hud_comps(e: &Engine) -> HashMap<String, Value> {
    e.ws().with(|d| {
        d["compositions"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c.get("hud").is_some_and(scc_gfxengine::py::truthy))
            .map(|c| (c["hud"].as_str().unwrap().to_string(), c.clone()))
            .collect()
    })
}

fn types(c: &Value) -> Vec<String> {
    c["layers"].as_array().unwrap().iter().map(|l| l["type"].as_str().unwrap().to_string()).collect()
}

#[test]
fn hud_board_gets_the_backdrop_and_loop() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine(tmp.path(), true);
    let hud = |bd: bool| {
        json!({"port": 8778, "graphics": [
            {"id": "agent-select", "name": "Agent select", "path": "/agent-select", "kind": "board"},
            {"id": "map-bans-bo3", "name": "Map bans Bo3", "path": "/map-bans?bo=3", "kind": "board", "backdrop": bd}]})
    };
    e.ingest(&json!({"source": "VALORANT HUD", "game": "valorant", "hud": hud(false)}), "127.0.0.1").unwrap();
    assert_eq!(types(&hud_comps(&e)["VALORANT HUD/map-bans-bo3"]), vec!["web"]);
    // A HUD that asks for the backdrop later: added to the graphic it made before.
    e.ingest(&json!({"source": "VALORANT HUD", "game": "valorant", "hud": hud(true)}), "127.0.0.1").unwrap();
    let comps = hud_comps(&e);
    let mb = &comps["VALORANT HUD/map-bans-bo3"];
    let names: Vec<&str> = mb["layers"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["Layer 1", "Background loop", "Map bans Bo3"]);
    assert_eq!(mb["layers"][1]["src"], "{{Global!BG loop}}");
    assert_eq!(types(&comps["VALORANT HUD/agent-select"]), vec!["web"]);
    e.stop();
}

#[test]
fn hud_look_add_a_graphic_to_the_rocket_league_hud() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine(tmp.path(), true);
    let comp = e.ws().add_comp(
        Some(json!({"id": "crl", "name": "RL HUD", "layers": [
            {"id": "l1", "type": "text", "text": "{{Rocket League HUD!target}}", "x": 0, "y": 0, "w": 10, "h": 10},
            {"id": "l2", "type": "rect", "fill": "#fff", "meter": {"value": "{{Rocket League HUD!target_boost}}"},
             "when": [{"value": "{{Rocket League HUD!target}}", "op": "has"}], "x": 0, "y": 0, "w": 10, "h": 10}]})),
        None,
    );
    let cid = comp["id"].as_str().unwrap();
    assert!(e.hud_look("rl").is_null());
    assert!(matches!(e.add_to_hud(cid, "lol"), Err(Error::Value(_))));
    e.ingest(&json!({"source": "Rocket League HUD", "game": "rl", "fields": {"target": "ATOMIC", "look_rev": ""}}), "127.0.0.1").unwrap();
    let meta = e.add_to_hud(cid, "rl").unwrap();
    assert_eq!((&meta["name"], &meta["rev"]), (&json!("RL HUD"), &json!(1)));
    assert_eq!(e.add_to_hud(cid, "rl").unwrap()["rev"], 2);
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(e.hud_look_file("rl").unwrap())).unwrap();
    let names: HashSet<String> = z.file_names().map(String::from).collect();
    for n in ["index.html", "gfx-data.js", "runtime.js"] {
        assert!(names.contains(n), "{}", n);
    }
    let mut data = String::new();
    z.by_name("gfx-data.js").unwrap().read_to_string(&mut data).unwrap();
    assert!(data.contains("Rocket League HUD")); // (the HUD's table, as it was)
    assert!(!data.contains("\"Teams\"")); // (not the data the graphic doesn't read)
    let huds = e.hud_looks();
    assert_eq!((&huds[0]["game"], &huds[0]["connected"], &huds[0]["look"]["rev"]), (&json!("rl"), &json!(true), &json!(2)));
    e.stop();
}

fn comp_names(r: &Value) -> Vec<String> {
    r["comps"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap().to_string()).collect()
}

fn read(e: &Engine, rel: &str) -> Vec<u8> {
    std::fs::read(e.cur().assets.path_of(rel).unwrap()).unwrap()
}

#[test]
fn share_export_and_import_a_graphic_with_its_files() {
    let (ta, tb) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (a, b): (Arc<Engine>, Arc<Engine>) = (engine(ta.path(), false), engine(tb.path(), false));
    let red = png([255, 0, 0, 255]);
    let logo = add(&a, "logo.png", &red)["assets"][0].as_str().unwrap().to_string();
    let font = add(&a, "Anton-Regular.ttf", &std::fs::read(root().join("web").join("fonts").join("Anton-Regular.ttf")).unwrap())["assets"][0]
        .as_str()
        .unwrap()
        .to_string();
    add(&a, "Match.csv", b"Field,Value\nCaster,Owen\n");
    let aws = a.ws();
    std::fs::create_dir_all(aws.assets_dir.join("spin").join("images")).unwrap();
    std::fs::write(
        aws.assets_dir.join("spin").join("spin.json"),
        r#"{"v": "5.7", "fr": 30, "ip": 0, "op": 30, "w": 10, "h": 10, "layers": [], "assets": [{"id": "i", "u": "images/", "p": "dot.png"}]}"#,
    )
    .unwrap();
    std::fs::write(aws.assets_dir.join("spin").join("images").join("dot.png"), &red).unwrap();
    let assets = a.cur().assets.clone();
    let ps = assets.fonts().into_iter().find(|x| x["path"] == json!(font)).unwrap()["postscript"].clone();
    let comp = aws.add_comp(
        Some(json!({"name": "Caster card", "layers": [
            {"id": "l1", "type": "image", "src": logo, "x": 0, "y": 0, "w": 4, "h": 4},
            {"id": "l2", "type": "text", "text": "{{Match!Caster}}", "font": ps, "x": 0, "y": 0, "w": 9, "h": 9},
            {"id": "l3", "type": "lottie", "src": "assets/spin/spin.json", "x": 0, "y": 0, "w": 9, "h": 9}]})),
        None,
    );
    aws.add_comp(Some(json!({"name": "Other", "layers": []})), None);
    let cid = comp["id"].as_str().unwrap().to_string();
    let blob = share::build(&aws, &assets, std::slice::from_ref(&cid)).unwrap();
    let names: HashSet<String> = zip::ZipArchive::new(std::io::Cursor::new(&blob)).unwrap().file_names().map(String::from).collect();
    for n in ["scc-gfx.json".to_string(), format!("files/{}", logo), format!("files/{}", font), "files/assets/Match.csv".into(),
              "files/assets/spin/spin.json".into(), "files/assets/spin/images/dot.png".into()] {
        assert!(names.contains(&n), "{} {:?}", n, names);
    }

    // The other engine already has a different logo.png.
    add(&b, "logo.png", &png([0, 0, 255, 255]));
    let r = add(&b, "Caster card.sccgfx", &blob);
    assert_eq!(comp_names(&r), vec!["Caster card"]);
    let made = b.ws().comp(r["comps"][0]["id"].as_str().unwrap()).unwrap();
    let src = made["layers"][0]["src"].as_str().unwrap().to_string();
    assert_eq!(src, "assets/logo-2.png"); // (the one there kept, this one beside it)
    assert_eq!(read(&b, &src), red);
    assert_eq!(made["layers"][2]["src"], "assets/spin/spin.json");
    assert!(b.ws().assets_dir.join("spin").join("images").join("dot.png").is_file());
    assert!(b.cur().assets.fonts().iter().any(|x| x["postscript"] == ps));
    let sources = b.ws().get()["sources"].clone();
    let snames: Vec<&Value> = sources.as_array().unwrap().iter().map(|s| &s["name"]).collect();
    assert_eq!(snames, vec!["Match"]);
    assert!(b.cur().assets.path_of(sources[0]["path"].as_str().unwrap()).unwrap().is_file());

    // Again: a second copy of the graphic, no new files, no second source.
    let r = add(&b, "Caster card.sccgfx", &blob);
    assert_eq!(r["comps"][0]["name"], "Caster card 2");
    assert_eq!(r["assets"], json!([]));
    assert_eq!(b.ws().get()["sources"].as_array().unwrap().len(), 1);

    // Everything at once, and an Export HTML zip.
    let r = add(&b, "all.sccgfx", &share::build(&aws, &assets, &[]).unwrap());
    assert_eq!(r["comps"].as_array().unwrap().len(), aws.get()["compositions"].as_array().unwrap().len());
    let n = comp_names(&r);
    assert_eq!(n[n.len() - 2..], ["Caster card 3".to_string(), "Other".to_string()]);
    let r = add(&b, "page.zip", &export::build(&aws, &assets, &[cid], &Value::Null, &Value::Null).unwrap());
    assert_eq!(b.ws().comp(r["comps"][0]["id"].as_str().unwrap()).unwrap()["layers"][0]["src"], "assets/logo-2.png");
    assert!(matches!(b.upload("broken.sccgfx", b"not a zip", 9, None, false, None), Err(Error::Value(_))));
    a.stop();
    b.stop();
}

#[test]
fn share_layers_pasted_from_another_workspace_bring_their_files() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine(tmp.path(), false);
    let a_id = e.workspace_id();
    let red = png([255, 0, 0, 255]);
    let logo = add(&e, "logo.png", &red)["assets"][0].as_str().unwrap().to_string();
    std::fs::create_dir_all(e.ws().assets_dir.join("spin")).unwrap();
    std::fs::write(e.ws().assets_dir.join("spin").join("spin.json"), r#"{"v": "5.7", "layers": []}"#).unwrap();
    let layers = json!([{"id": "l1", "type": "image", "src": logo, "x": 5, "y": 6, "w": 4, "h": 4},
                        {"id": "l2", "type": "lottie", "src": "assets/spin/spin.json", "x": 0, "y": 0, "w": 9, "h": 9},
                        {"id": "l3", "type": "text", "text": "{{Global!Left name}}", "x": 0, "y": 0, "w": 9, "h": 9}]);
    // (the same workspace: nothing to do)
    assert_eq!(e.paste_layers(&a_id, &layers).unwrap(), json!({"layers": layers, "assets": []}));
    e.create_workspace("Other", "scc", true).unwrap();
    assert_ne!(e.workspace_id(), a_id);
    add(&e, "logo.png", &png([0, 0, 255, 255]));
    let r = e.paste_layers(&a_id, &layers).unwrap();
    assert_eq!(r["layers"][0]["src"], "assets/logo-2.png");
    assert_eq!(read(&e, "assets/logo-2.png"), red);
    assert_eq!(r["layers"][1]["src"], "assets/spin/spin.json");
    assert!(e.ws().assets_dir.join("spin").join("spin.json").is_file());
    assert_eq!(r["layers"][2], layers[2]);
    assert_eq!(r["layers"][0]["x"], 5);
    // Again: the files are here now.
    assert_eq!(e.paste_layers(&a_id, &layers).unwrap()["assets"], json!([]));
    e.stop();
}
