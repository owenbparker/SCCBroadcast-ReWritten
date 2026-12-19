//! Ports of apps/hudbuilder/tests/test_hudedit.py.

use super::*;
use scc_core::http::{Body, Req};
use serde_json::json;

fn dir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn rules(d: &Path, design: &str) -> Value {
    load(d, design).unwrap()["rules"].clone()
}

#[test]
fn blank_until_saved() {
    let d = dir();
    assert_eq!(load(d.path(), "val-scc2027").unwrap()["rev"], 0);
    assert_eq!(rules(d.path(), "val-scc2027"), json!({}));
}

#[test]
fn save_keeps_every_earlier_version() {
    let d = dir();
    let k = "lol-overlay:scc-2026";
    let a = save(d.path(), k, &json!({"rules": {"#a": {"x": 10}}}), None).unwrap();
    let b = save(d.path(), k, &json!({"rules": {"#a": {"x": 20}}}), Some(&a["rev"])).unwrap();
    assert_eq!(b["rev"], 2);
    assert_eq!(rules(d.path(), k)["#a"]["x"], 20.0);
    let hist = history(d.path(), k).unwrap();
    assert_eq!(hist.iter().map(|v| v["version"].as_i64().unwrap()).collect::<Vec<_>>(), vec![1]);
    let back = restore(d.path(), k, &json!(1)).unwrap();
    assert_eq!(back["rev"], 3);
    assert_eq!(back["rules"]["#a"]["x"], 10.0);
    let hist = history(d.path(), k).unwrap();
    assert_eq!(hist.iter().map(|v| v["version"].as_i64().unwrap()).collect::<Vec<_>>(), vec![2, 1]);
}

#[test]
fn conflict() {
    let d = dir();
    save(d.path(), "cod-overlay", &json!({}), None).unwrap();
    assert!(matches!(save(d.path(), "cod-overlay", &json!({}), Some(&json!(0))), Err(Error::Conflict(1))));
}

#[test]
fn cleaning_keeps_css_safe() {
    let doc = clean(&json!({"rules": {
        "#ok": {"x": 5, "color": "#ff0000", "font": "DIN 2014", "bogus": 1, "case": "upper"},
        "#bad{}": {"x": 1},
        "#evil": {"color": "red;} body{display:none", "font": "a\";}", "img": "../../x.png"},
    }, "added": [{"id": "abc", "type": "text", "text": "Hi", "x": 1}, {"id": "BAD!", "type": "box"}],
       "fonts": [{"family": "My Font", "file": "0123456789abcdef.ttf"}, {"family": "x", "file": "../a.ttf"}]}));
    assert_eq!(doc["rules"], json!({"#ok": {"x": 5.0, "color": "#ff0000", "font": "DIN 2014", "case": "upper"}}));
    assert_eq!(scc_core::pyjson::dumps(&doc["rules"]), r##"{"#ok": {"x": 5.0, "color": "#ff0000", "font": "DIN 2014", "case": "upper"}}"##);
    assert_eq!(doc["added"].as_array().unwrap().iter().map(|a| a["id"].clone()).collect::<Vec<_>>(), vec![json!("abc")]);
    assert_eq!(doc["fonts"].as_array().unwrap().len(), 1);
}

#[test]
fn locks_kept() {
    let doc = clean(&json!({"rules": {"#logo": {"lock": true}, "#x": {"lock": "yes"}},
                            "added": [{"id": "a1", "type": "text", "text": "Hi", "lock": true}]}));
    assert_eq!(doc["rules"], json!({"#logo": {"lock": true}}));
    assert_eq!(doc["added"][0]["lock"], true);
}

#[test]
fn deleted_parts_and_shapes_kept() {
    let doc = clean(&json!({"rules": {"#logo": {"del": true}, "#x": {"del": "yes"}},
        "added": [{"id": "s1", "type": "shape", "shape": "slant", "fill": "#ff0000", "fill2": "#0000ff", "angle": 45,
                   "stroke": "#fff", "strokeWidth": 2, "slant": -20, "x": 1, "y": 2, "w": 300, "h": 70},
                  {"id": "s2", "type": "shape", "shape": "hexagon<script>", "fill": "red;}"},
                  {"id": "t1", "type": "text", "text": "Hi", "italic": true, "shadow": true}]}));
    assert_eq!(doc["rules"], json!({"#logo": {"del": true}}));
    let a = doc["added"].as_array().unwrap();
    assert_eq!((a[0]["shape"].clone(), a[0]["fill2"].clone(), a[0]["slant"].clone(), a[0]["strokeWidth"].clone()), (json!("slant"), json!("#0000ff"), json!(-20.0), json!(2.0)));
    assert!(a[1].get("shape").is_none());
    assert!(a[1].get("fill").is_none());
    assert_eq!((a[2]["italic"].clone(), a[2]["shadow"].clone()), (json!(true), json!(true)));
}

#[test]
fn bad_design_names() {
    let d = dir();
    for bad in ["../x", "", "A B", "x/y"] {
        assert!(matches!(save(d.path(), bad, &json!({}), None), Err(Error::Value(_))), "{}", bad);
    }
}

#[test]
fn shipped_sakura_recolour_only_touches_the_sakura_copy() {
    let d = dir();
    let d = d.path();
    let sak = make_copy(d, &json!("val-scc2027"), &json!("/scc2027/index.html"), &json!("Sakura Class Broadcast HUD Val"), None).unwrap();
    let other = make_copy(d, &json!("val-scc2027"), &json!("/scc2027/index.html"), &json!("Other look"), None).unwrap();
    let sid = sak["id"].as_str().unwrap();
    let k = copy_key("val-scc2027", sid).unwrap();
    let cur = load(d, &k).unwrap();
    save(d, &k, &json!({"rules": {"#event": {"x": 5, "bg": "#000"}, "#keep": {"op": 0.5}}}), Some(&cur["rev"])).unwrap();
    let done = apply_presets(d, None).unwrap();
    assert_eq!(done, vec![("sakura-val-2026-11-24".to_string(), sid.to_string()), ("sakura-val-2026-11-25-topblend".to_string(), sid.to_string())]);
    let r = rules(d, &k);
    assert_eq!(r["#event"], json!({"x": 5.0, "bg": "#4A1F36"}));
    assert_eq!(r["#keep"], json!({"op": 0.5}));
    assert_eq!(r["#rwin > div:nth-of-type(6)"], json!({"color": "#FFF7FA"}));
    let top = &r["#top > div:nth-of-type(3) > div:nth-of-type(1)"];
    assert_eq!((top["bg"].clone(), top["imgKind"].clone()), (json!("#4A1F36"), json!("bg")));
    assert!(top["img"].as_str().unwrap().ends_with(".svg"));
    let pic = r["#board > div:nth-of-type(1)"]["img"].as_str().unwrap();
    assert!(folder(d).join("assets").join(pic).is_file());
    assert!(pic.ends_with(".svg"));
    assert!(!path(d, "val-scc2027").unwrap().exists());
    assert_eq!(rules(d, &copy_key("val-scc2027", other["id"].as_str().unwrap()).unwrap()), json!({}));
    assert!(!history(d, &k).unwrap().is_empty());
    let rev = load(d, &k).unwrap()["rev"].clone();
    assert!(apply_presets(d, None).unwrap().is_empty());
    assert_eq!(load(d, &k).unwrap()["rev"], rev);
}

#[test]
fn upload() {
    let d = dir();
    let name = store_upload(d.path(), "logo.PNG", b"\x89PNG....").unwrap();
    assert!(Regex::new(r"^[0-9a-f]{16}\.png$").unwrap().is_match(&name));
    assert!(d.path().join("hud-edits").join("assets").join(&name).is_file());
    assert!(store_upload(d.path(), "x.exe", b"MZ").is_err());
}

fn call(d: &Path, method: &str, target: &str, body: Option<Vec<u8>>) -> (u16, Vec<u8>, Vec<(String, String)>) {
    let req = Req::new(method, target, body.unwrap_or_default());
    let r = handle(&req, d).expect("handled");
    let b = match r.body {
        Body::Bytes(b) => b.to_vec(),
        Body::Stream(_) => vec![],
    };
    (r.status, b, r.headers)
}

fn js(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap()
}

fn post(d: &Path, target: &str, body: Value) -> (u16, Value) {
    let (st, b, _) = call(d, "POST", target, Some(scc_core::pyjson::dumps(&body).into_bytes()));
    (st, js(&b))
}

#[test]
fn http_round_trip() {
    let d = dir();
    let d = d.path();
    let (st, script, _) = call(d, "GET", "/hudedit.js", None);
    assert_eq!(st, 200);
    assert!(String::from_utf8_lossy(&script).contains("HudEdit"));
    let (st, body) = post(d, "/hudedit/save", json!({"design": "rl-newgerrit", "edits": {"rules": {"#x": {"op": 0.5}}}, "base_rev": null}));
    assert_eq!(st, 200, "{}", body);
    let rev = body["rev"].as_i64().unwrap();
    let (_, b, _) = call(d, "GET", &format!("/hudedit/edits?design=rl-newgerrit&rev={}", rev), None);
    assert_eq!(js(&b), json!({"rev": rev, "same": true}));
    let (_, b, _) = call(d, "GET", "/hudedit/edits?design=rl-newgerrit", None);
    assert_eq!(js(&b)["rules"], json!({"#x": {"op": 0.5}}));
    let (st, _) = post(d, "/hudedit/save", json!({"design": "rl-newgerrit", "edits": {}, "base_rev": 0}));
    assert_eq!(st, 409);
    let (_, b, _) = call(d, "POST", "/hudedit/upload?name=a.png", Some(b"\x89PNGdata".to_vec()));
    let name = js(&b)["name"].as_str().unwrap().to_string();
    let (_, got, h) = call(d, "GET", &format!("/hudedit/asset/{}", name), None);
    assert_eq!(got, b"\x89PNGdata");
    assert!(h.contains(&("Cache-Control".into(), "max-age=31536000, immutable".into())));
    // (from another PC: refused)
    let mut req = Req::new("POST", "/hudedit/save", "{}");
    req.client = "192.168.1.20".into();
    assert_eq!(handle(&req, d).unwrap().status, 403);
    assert!(handle(&Req::new("GET", "/control", ""), d).is_none());
}

#[test]
fn http_copies() {
    let d = dir();
    let d = d.path();
    let (st, body) = post(d, "/hudedit/copies", json!({"action": "make", "base": "rl-classic", "path": "/overlay-classic", "name": "Copy"}));
    assert_eq!(st, 200, "{}", body);
    let cid = body["copy"]["id"].as_str().unwrap().to_string();
    let (_, b, _) = call(d, "GET", "/hudedit/copies", None);
    assert!(js(&b)["copies"].as_array().unwrap().iter().any(|c| c["id"] == cid.as_str()));
    let (st, _) = post(d, "/hudedit/copies", json!({"action": "delete", "id": cid, "confirm": "nope"}));
    assert_eq!(st, 400);
    let (st, body) = post(d, "/hudedit/copies", json!({"action": "rename", "id": "00000000", "name": "x"}));
    assert_eq!(st, 404);
    // (Python's str(KeyError) of a message with an apostrophe keeps its double quotes)
    assert_eq!(body["error"], "\"That copy isn't there any more\"");
    post(d, "/hudedit/copies", json!({"action": "live", "base": "rl-classic", "id": cid}));
    let (_, b, _) = call(d, "GET", "/hudedit/edits?design=rl-classic&live=1", None);
    let doc = js(&b);
    assert_eq!(doc["served"], format!("rl-classic.c{}", cid));
    let (_, b, _) = call(d, "GET", &format!("/hudedit/edits?design=rl-classic&live=1&rev={}&served=rl-classic", doc["rev"]), None);
    assert!(js(&b).get("same").is_none());
    let (_, script, _) = call(d, "GET", "/hudedit/picker.js", None);
    assert!(String::from_utf8_lossy(&script).contains("HudPicker"));
    post(d, "/hudedit/copies", json!({"action": "live", "custom": {"src": "builder", "id": "habcdef1234", "port": 8800}}));
    let mut req = Req::new("GET", "/overlay", "");
    req.headers.push(("host".into(), "127.0.0.1:8781".into()));
    let r = handle(&req, d).unwrap();
    assert_eq!(r.status, 302);
    let loc = r.headers.iter().find(|(k, _)| k == "Location").unwrap().1.clone();
    assert!(loc.ends_with(":8800/hud/habcdef1234"), "{}", loc);
    assert_eq!(loc, "http://127.0.0.1:8800/hud/habcdef1234");
    // (a page asking for a design of its own stays)
    assert!(handle(&Req::new("GET", "/overlay?design=x", ""), d).is_none());
    post(d, "/hudedit/copies", json!({"action": "live", "custom": null}));
    assert!(handle(&Req::new("GET", "/overlay", ""), d).is_none());
}

#[test]
fn copy_starts_from_the_original_and_is_its_own() {
    let d = dir();
    let d = d.path();
    save(d, "val-scc2027", &json!({"rules": {"#a": {"x": 10}}, "settings": {"top.mode": "full"}}), None).unwrap();
    let c = make_copy(d, &json!("val-scc2027"), &json!("/overlay?design=scc2027"), &json!("Finals"), None).unwrap();
    let cid = c["id"].as_str().unwrap();
    let k = copy_key("val-scc2027", cid).unwrap();
    assert_eq!(k, format!("val-scc2027.c{}", cid));
    assert_eq!(rules(d, &k), json!({"#a": {"x": 10.0}}));
    save(d, &k, &json!({"rules": {"#a": {"x": 99}}}), None).unwrap();
    assert_eq!(rules(d, "val-scc2027")["#a"]["x"], 10.0);
    let c2 = make_copy(d, &json!("val-scc2027"), &json!("/overlay?design=scc2027"), &json!("Finals 2"), Some(&json!(cid))).unwrap();
    assert_eq!(rules(d, &copy_key("val-scc2027", c2["id"].as_str().unwrap()).unwrap())["#a"]["x"], 99.0);
    rename_copy(d, cid, &json!("  Grand   final ")).unwrap();
    assert_eq!(list_copies(d).iter().map(|x| x["name"].clone()).collect::<Vec<_>>(), vec![json!("Grand final"), json!("Finals 2")]);
    apply_copy(d, cid).unwrap();
    assert_eq!(rules(d, "val-scc2027")["#a"]["x"], 99.0);
    assert_eq!(history(d, "val-scc2027").unwrap().len(), 1);
}

#[test]
fn league_profile_keys() {
    let d = dir();
    let c = make_copy(d.path(), &json!("lol-overlay:scc-2026"), &json!("/overlay?profile=scc-2026"), &json!("B"), None).unwrap();
    let cid = c["id"].as_str().unwrap();
    save(d.path(), &copy_key("lol-overlay:scc-2026", cid).unwrap(), &json!({}), None).unwrap();
    assert!(d.path().join("hud-edits").join(format!("lol-overlay~scc-2026.c{}.json", cid)).exists());
}

#[test]
fn delete_needs_the_name_and_keeps_it() {
    let d = dir();
    let d = d.path();
    let c = make_copy(d, &json!("cod-overlay"), &json!("/overlay"), &json!("Side B"), None).unwrap();
    let cid = c["id"].as_str().unwrap();
    let k = copy_key("cod-overlay", cid).unwrap();
    save(d, &k, &json!({"rules": {"#b": {"op": 0.5}}}), None).unwrap();
    assert!(matches!(delete_copy(d, cid, &json!("side")), Err(Error::Value(_))));
    delete_copy(d, cid, &json!("side b")).unwrap();
    assert!(list_copies(d).is_empty());
    assert_eq!(load(d, &k).unwrap()["rev"], 0);
    let gone = deleted_copies(d);
    assert_eq!(gone.iter().map(|g| g["name"].clone()).collect::<Vec<_>>(), vec![json!("Side B")]);
    undelete_copy(d, &gone[0]["tid"]).unwrap();
    assert_eq!(list_copies(d).iter().map(|x| x["name"].clone()).collect::<Vec<_>>(), vec![json!("Side B")]);
    assert_eq!(rules(d, &k), json!({"#b": {"op": 0.5}}));
    assert_eq!(history(d, &k).unwrap().len(), 1);
    assert!(deleted_copies(d).is_empty());
}

#[test]
fn live_copy_and_custom() {
    let d = dir();
    let d = d.path();
    save(d, "val-scc2027", &json!({"rules": {"#a": {"x": 1}}}), None).unwrap();
    let c = make_copy(d, &json!("val-scc2027"), &json!("/overlay?design=scc2027"), &json!("Sakura"), None).unwrap();
    let cid = c["id"].as_str().unwrap();
    save(d, &copy_key("val-scc2027", cid).unwrap(), &json!({"rules": {"#a": {"x": 2}}}), None).unwrap();
    let (doc, served) = live_edits(d, "val-scc2027").unwrap();
    assert_eq!((doc["rules"]["#a"]["x"].clone(), served), (json!(1.0), "val-scc2027".to_string()));
    set_live(d, &json!({"base": "val-scc2027", "id": cid})).unwrap();
    let (doc, served) = live_edits(d, "val-scc2027").unwrap();
    assert_eq!((doc["rules"]["#a"]["x"].clone(), served), (json!(2.0), copy_key("val-scc2027", cid).unwrap()));
    let live = set_live(d, &json!({"custom": {"src": "builder", "id": "h0123456789", "name": "Mine", "port": 8800}})).unwrap();
    assert_eq!(live["custom"]["id"], "h0123456789");
    assert_eq!(live["active"], json!({"val-scc2027": cid}));
    let live = set_live(d, &json!({"base": "val-scc2027", "id": ""})).unwrap();
    assert_eq!((live["custom"].clone(), live["active"].clone()), (Value::Null, json!({})));
    assert!(matches!(set_live(d, &json!({"custom": {"src": "web", "id": "x", "port": 1}})), Err(Error::Value(_))));
    set_live(d, &json!({"base": "val-scc2027", "id": cid})).unwrap();
    delete_copy(d, cid, &json!("Sakura")).unwrap();
    assert_eq!(live_edits(d, "val-scc2027").unwrap().1, "val-scc2027");
    let gone = deleted_copies(d)[0].clone();
    undelete_copy(d, &gone["tid"]).unwrap();
    assert_eq!(get_live(d)["active"], json!({}));
}

#[test]
fn bad_input() {
    let d = dir();
    let d = d.path();
    assert!(matches!(make_copy(d, &json!("BAD KEY"), &json!("/overlay"), &json!("x"), None), Err(Error::Value(_))));
    assert!(matches!(make_copy(d, &json!("cod-overlay"), &json!("javascript:alert(1)"), &json!("x"), None), Err(Error::Value(_))));
    assert!(matches!(rename_copy(d, "deadbeef", &json!("x")), Err(Error::Key(_))));
    assert!(matches!(undelete_copy(d, &json!("../x")), Err(Error::Key(_))));
}

#[test]
fn every_game_and_design() {
    let keys: std::collections::HashSet<String> = DESIGNS.iter().map(|d| d.1.to_string()).collect();
    for k in ["val-scc2027", "val-default2026-hud", "cod-overlay", "rl-newgerrit", "rl-gerrit2026", "smash-scoreboard", "ow-overlay"] {
        assert!(keys.contains(k), "{}", k);
    }
    let games: std::collections::HashSet<&str> = GAMES.iter().map(|g| g.1).collect();
    assert_eq!(games, ["lol", "valorant", "cod", "rl", "smash", "overwatch", "r6"].into_iter().collect());
}

#[test]
fn pages_load_the_script_with_their_key() {
    // Every design key is loaded by a game HUD page (data-design="...").
    let apps = scc_core::paths::resource_root().join("apps");
    if !apps.join("valhud").is_dir() {
        return;
    }
    let re = Regex::new(r#"src="/hudedit\.js" data-design="([^"]+)""#).unwrap();
    let mut found = HashSet::new();
    fn walk(p: &Path, re: &Regex, found: &mut HashSet<String>) {
        let Ok(d) = fs::read_dir(p) else { return };
        for e in d.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, re, found);
            } else if p.extension().map(|e| e == "html").unwrap_or(false) {
                let t = String::from_utf8_lossy(&fs::read(&p).unwrap_or_default()).into_owned();
                for c in re.captures_iter(&t) {
                    found.insert(c[1].to_string());
                }
            }
        }
    }
    walk(&apps, &re, &mut found);
    for (_, k, ..) in DESIGNS {
        assert!(found.contains(k), "{}", k);
    }
    assert!(found.contains("lol-overlay"));
}
