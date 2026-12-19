//! Port of apps/gfxengine/tests/test_adobe_fonts.py and test_cen_desk.py.

mod common;

use common::{engine, root, table};
use scc_gfxengine::adobefonts::{self, Kit};
use scc_gfxengine::error::{Error, R};
use scc_gfxengine::globalcfg as gc;
use scc_gfxengine::pack::signature;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<typekitSyncState>
  <fonts>
    <font><url>https://use.typekit.net/x</url><id>48850</id>
      <properties><fullName>DIN 2014 Bold</fullName><familyName>DIN 2014</familyName><variationName>Bold</variationName>
        <installState>OS</installState></properties></font>
    <font><id>48851</id>
      <properties><fullName>DIN 2014 Light Italic</fullName><familyName>DIN 2014</familyName><variationName>Light Italic</variationName></properties></font>
    <font><id>48852</id>
      <properties><fullName>Gone Regular</fullName><familyName>Gone</familyName><variationName>Regular</variationName>
        <installState>uninstalled</installState></properties></font>
  </fonts>
</typekitSyncState>"#;

const KIT_CSS: &str = r#"/*
 * The Typekit service used to deliver this font or fonts for use on websites
 * is provided by Adobe and is subject to these Terms of Use
 * http://www.adobe.com/products/eulas/tou_typekit. For font license
 * information, see the list below.
 *
 * din-2014:
 *   - http://typekit.com/eulas/00000000000000003b9b0f3a
 * tungsten:
 *   - http://typekit.com/eulas/00000000000000007735a0a5
 *
 * © 2009-2026 Adobe Systems Incorporated. All Rights Reserved.
 */
/*{"last_published":"2026-11-23 10:00:00 UTC"}*/

@import url("https://p.typekit.net/p.css?s=1&k=abc1234&ht=tk&f=1&a=2&app=typekit&e=css");

@font-face {
font-family:"din-2014";
src:url("https://use.typekit.net/af/1/l?primer=x&fvd=n7&v=3") format("woff2"),url("https://use.typekit.net/af/1/d?primer=x&fvd=n7&v=3") format("woff");
font-display:auto;font-style:normal;font-weight:700;font-stretch:normal;
}

@font-face {
font-family:"din-2014";
src:url("https://use.typekit.net/af/2/l?fvd=i3&v=3") format("woff2");
font-display:auto;font-style:italic;font-weight:300;font-stretch:normal;
}

@font-face {
font-family:"tungsten";
src:url("https://use.typekit.net/af/3/l?fvd=n6&v=3") format("woff2");
font-display:auto;font-style:normal;font-weight:600;font-stretch:normal;
}

.tk-din-2014 { font-family: "din-2014",sans-serif; }
.tk-tungsten { font-family: "tungsten",sans-serif; }
"#;

fn names(fonts: &[&Value]) -> HashSet<String> {
    fonts.iter().flat_map(|f| f["aliases"].as_array().unwrap().iter().map(|a| adobefonts::norm(a.as_str().unwrap()))).collect()
}

fn kit_css(_: &str) -> R<String> {
    Ok(KIT_CSS.to_string())
}

#[test]
fn creative_cloud_list() {
    let fonts = adobefonts::parse_entitlements(ENTITLEMENTS);
    let ps: Vec<&Value> = fonts.iter().map(|f| &f["postscript"]).collect();
    assert_eq!(ps, vec!["DIN2014-Bold", "DIN2014-LightItalic"]); // (not the uninstalled one)
    let (bold, light) = (&fonts[0], &fonts[1]);
    assert_eq!((&bold["weight"], &bold["italic"], &bold["adobe"], &bold["path"]), (&json!(700), &json!(false), &json!("pc"), &json!("")));
    assert_eq!((&light["weight"], &light["italic"]), (&json!(300), &json!(true)));
    assert!(bold["local"].as_array().unwrap().contains(&json!("DIN 2014 Bold"))); // (the browser finds the installed font by name)
    assert!(names(&[bold]).contains("din2014bold"));
    assert!(adobefonts::parse_entitlements("not xml").is_empty());
}

#[test]
fn kit_ids() {
    assert_eq!(adobefonts::kit_id("abc1234"), "abc1234");
    assert_eq!(adobefonts::kit_id(r#"<link rel="stylesheet" href="https://use.typekit.net/xyz9876.css">"#), "xyz9876");
    assert_eq!(adobefonts::kit_id(r#"@import url("https://use.typekit.net/xyz9876.css");"#), "xyz9876");
    assert_eq!(adobefonts::kit_id("Typekit.load({ kitId: 'qwe4567' })"), "qwe4567");
    assert_eq!(adobefonts::kit_id("not a kit at all"), "");
}

#[test]
fn kit_saved_and_listed() {
    let dir = tempfile::tempdir().unwrap();
    let kit = Kit::new(Some(dir.path()));
    let seen = std::cell::RefCell::new(vec![]);
    let fetch = |url: &str| -> R<String> {
        seen.borrow_mut().push(url.to_string());
        Ok(KIT_CSS.to_string())
    };
    let data = kit.set(r#"<link rel="stylesheet" href="https://use.typekit.net/abc1234.css">"#, Some(&fetch)).unwrap();
    assert_eq!(*seen.borrow(), vec!["https://use.typekit.net/abc1234.css"]);
    assert_eq!(data["id"], "abc1234");
    assert_eq!(data["faces"].as_array().unwrap().len(), 3);
    let fonts = kit.fonts();
    let by: HashMap<String, &Value> = fonts.iter().map(|f| (format!("{}{}", f["kit"]["family"].as_str().unwrap(), f["weight"]), f)).collect();
    let bold = by["din-2014700"];
    assert_eq!(bold["kit"], json!({"id": "abc1234", "family": "din-2014", "weight": 700, "style": "normal"}));
    // What a .fig / .psd records for it (family + style, or a PostScript name)
    for name in ["DIN2014-Bold", "DIN 2014 Bold", "din-2014-bold"] {
        assert!(names(&[bold]).contains(&adobefonts::norm(name)), "{}", name);
    }
    assert!(names(&[by["din-2014300"]]).contains("din2014lightitalic"));
    assert!(names(&[by["tungsten600"]]).contains("tungstensemibold"));
    assert!(!names(&[bold]).contains("din2014")); // (the bare family is the Regular)
    // Saved for every workspace, and removed again
    assert_eq!(Kit::new(Some(dir.path())).get()["id"], "abc1234");
    kit.set("", None).unwrap();
    assert!(kit.fonts().is_empty());
    assert!(matches!(kit.set("nope nope", None), Err(Error::Value(_))));
    let nothing = |_: &str| -> R<String> { Ok("/* nothing */".into()) };
    assert!(matches!(kit.set("abc1234", Some(&nothing)), Err(Error::Value(_))));
}

#[test]
fn pc_and_web_together() {
    let dir = tempfile::tempdir().unwrap();
    let kit = Kit::new(Some(dir.path()));
    kit.set("abc1234", Some(&kit_css)).unwrap();
    // (the Python test points entitlements_paths at a file: here the PC's list is given)
    let fonts = adobefonts::all_fonts_from(adobefonts::parse_entitlements(ENTITLEMENTS), Some(&kit));
    let pcs: Vec<&Value> = fonts.iter().filter(|f| f["adobe"] == "pc").collect();
    let webs: Vec<&Value> = fonts.iter().filter(|f| f["adobe"] == "web").collect();
    assert_eq!(pcs.len(), 2);
    // The PC's DIN 2014 Bold also names the web one (other PCs load that)
    assert_eq!(pcs[0]["kit"]["family"], "din-2014");
    // Only Tungsten is left as web-only (both DIN 2014 faces are on the PC)
    let fams: Vec<&Value> = webs.iter().map(|f| &f["kit"]["family"]).collect();
    assert_eq!(fams, vec!["tungsten"]);
}

#[test]
fn engine_lists_them_and_imports_find_them() {
    let dir = tempfile::tempdir().unwrap();
    let e = engine(dir.path(), false);
    // (the Python test patches adobefonts._fetch; here the kit is set with the same CSS)
    e.adobe_kit.set("abc1234", Some(&kit_css)).unwrap();
    let info = e.adobe_info();
    assert_eq!((&info["kit"], &info["kit_fonts"]), (&json!("abc1234"), &json!(3)));
    let st: Value = serde_json::from_str(&e.state_json(None, None)).unwrap();
    assert_eq!(st["adobe_fonts"]["kit"], "abc1234");
    let web = st["fonts"].as_array().unwrap().iter().filter(|f| f.get("adobe") == Some(&json!("web"))).count();
    assert_eq!(web, 3);
    // Not in exports: they aren't files
    assert!(!e.cur().assets.fonts().iter().any(|f| f.get("adobe").is_some_and(scc_gfxengine::py::truthy)));
    e.stop();
}

// --- test_cen_desk.py --------------------------------------------------------

const NAME: &str = "CEN Desk Front TV";

fn desk() -> (Value, Value) {
    let project: Value = scc_core::pyjson::loads(&std::fs::read_to_string(root().join("starter").join("project.json")).unwrap()).unwrap();
    let comp = project["compositions"].as_array().unwrap().iter().find(|c| c["name"] == NAME).unwrap().clone();
    (project, comp)
}

#[test]
fn cen_desk_in_the_pack() {
    let (project, comp) = desk();
    assert!(project["pack_new"].as_array().unwrap().contains(&json!(NAME)));
    assert!(project["pack_history"][NAME].as_array().unwrap().contains(&json!(signature(&comp))));
    assert_eq!(comp["kind"], "board");
    for l in comp["layers"].as_array().unwrap() {
        let src = l.get("src").and_then(Value::as_str).unwrap_or("");
        if !src.is_empty() && !src.contains("{{") {
            assert!(root().join("starter").join(src).is_file(), "{}", src);
        }
    }
}

#[test]
fn cen_desk_reads_global() {
    let (_, comp) = desk();
    let used = scc_core::pyjson::dumps(&comp["layers"]);
    for token in ["{{Global!BG loop}}", "{{Desk!Left color}}", "{{Desk!Right color}}", "{{Desk!Left logo}}", "{{Desk!Right logo}}",
                  "{{Global!Tournament logo}}", "{{Desk!Game logo}}", "{{Desk!Left score}}", "{{Global!Stage}}", "{{Desk!Right name big high}}"] {
        assert!(used.contains(token), "{}", token);
    }
    let types: Vec<&Value> = comp["layers"].as_array().unwrap()[..2].iter().map(|l| &l["type"]).collect();
    assert_eq!(types, vec!["image", "video"]);
}

#[test]
fn cen_desk_teams_and_game() {
    let teams = json!({"fuel esports": {"name": "Fuel Esports", "short": "FUEL", "logo": "library/teams/fuel.png", "color": "#ff0000", "game": "VALORANT"}});
    let find = |n: &str, _g: &str| teams.get(n.to_lowercase()).cloned();
    let g = json!({"left": {"name": "St. Clair Saints", "color": "#00aa00", "logo": "a.png", "score": 2, "game": "VALORANT"},
                   "right": {"name": "Away", "color": "#0000ff", "logo": "b.png", "score": 1}});
    // Nothing picked: the same as Global.
    assert_eq!(gc::desk_rows(&g, &find, ""), gc::rows(&g, "", None));
    let mut g2 = g.clone();
    g2["desk"] = json!({"right": {"name": "Fuel Esports", "game": "VALORANT"}, "game": "cod"});
    let rows = table(gc::desk_rows(&g2, &find, ""));
    let t = |k: &str| rows[k].as_str();
    assert_eq!((t("Right name"), t("Right color"), t("Right logo"), t("Right score")), ("Fuel Esports", "#ff0000", "library/teams/fuel.png", "0"));
    assert_eq!((t("Right name big high"), t("Right name small under")), ("Fuel", "Esports"));
    assert_eq!((t("Left name"), t("Left score"), t("Game logo")), ("St. Clair Saints", "2", "games/cod.png"));
    // Global's own team picked keeps its score; a team gone from the Teams tab keeps its name.
    let mut g3 = g.clone();
    g3["desk"] = json!({"left": {"name": "St. Clair Saints"}, "right": {"name": "Gone"}});
    let rows = table(gc::desk_rows(&g3, &find, ""));
    let t = |k: &str| rows[k].as_str();
    assert_eq!((t("Left score"), t("Right name"), t("Right color"), t("Right logo")), ("2", "Gone", "#0000ff", ""));
    // (cleaned: an unknown game is Global's; old Globals have none)
    assert_eq!(gc::clean(&json!({"desk": {"game": "nope"}}))["desk"], json!({"left": {"name": "", "game": ""}, "right": {"name": "", "game": ""}, "game": ""}));
    assert_eq!(gc::clean(&json!({}))["desk"]["game"], "");
}

#[test]
fn cen_desk_name_lines() {
    let s = |a: [&str; 4]| a.map(String::from);
    assert_eq!(gc::name_lines("St. Clair Saints"), s(["St. Clair", "Saints", "", ""]));
    assert_eq!(gc::name_lines("Fuel Esports"), s(["", "", "Fuel", "Esports"]));
    assert_eq!(gc::name_lines("Opponent"), s(["", "Opponent", "", ""]));
    assert_eq!(gc::name_lines(""), s(["", "", "", ""]));
}

#[test]
fn cen_desk_game_logo() {
    let g = gc::clean(&json!({"left": {"game": "VALORANT"}}));
    assert_eq!(gc::game_logo(&g, ""), "games/valorant.svg");
    assert_eq!(gc::game_logo(&g, "cod"), "games/cod.png"); // the connected HUD's game first
    assert_eq!(gc::game_logo(&gc::clean(&json!({"game_logo": "assets/logos/MW4.png"})), "lol"), "assets/logos/MW4.png"); // one set in Global wins
    assert_eq!(gc::game_logo(&gc::clean(&json!({})), ""), "");
    let rows = table(gc::rows(&json!({"left": {"name": "Fuel Esports"}}), "rl", None));
    assert_eq!((rows["Game logo"].as_str(), rows["Left name big high"].as_str()), ("games/rocketleague.png", "Fuel"));
    for code in ["lol", "valorant", "cod", "rl", "smash", "overwatch", "r6", "eafc"] {
        let path = gc::game_logo_of(code).unwrap();
        assert!(root().join("web").join(path).is_file(), "{}", path);
    }
}
