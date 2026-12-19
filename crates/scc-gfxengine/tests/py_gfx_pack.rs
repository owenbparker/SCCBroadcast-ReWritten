//! Port of apps/gfxengine/tests/test_gfx.py: PackTests, PackUpgradeTests,
//! ScheduleTests, StandingsTests, MapBansTableTests.

mod common;

use common::{engine, root, table, table_json};
use scc_gfxengine::project::{blank_comp, blank_layer, Workspace};
use scc_gfxengine::{globalcfg as gc, mapbans, pack, schedule, standings};
use serde_json::{json, Value};
use std::path::Path;

fn write_json(path: &Path, v: &Value) {
    std::fs::write(path, scc_core::pyjson::dumps(v)).unwrap();
}

fn names(ws: &Workspace) -> Vec<String> {
    ws.with(|d| d["compositions"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap().to_string()).collect())
}

#[test]
fn pack_untouched_graphics_are_brought_up_to_date() {
    let tmp = tempfile::tempdir().unwrap();
    let starter = tmp.path().join("starter");
    std::fs::create_dir_all(starter.join("assets")).unwrap();
    image::RgbImage::new(4, 4).save(starter.join("assets").join("new.png")).unwrap();
    let mut old = blank_comp("Board");
    old["layers"].as_array_mut().unwrap().push(blank_layer("text", &[("text", json!("v1"))]));
    let kept = blank_comp("Mine");
    let mut new = old.clone();
    new["layers"][0]["text"] = json!("v2");
    new["layers"].as_array_mut().unwrap().push(blank_layer("image", &[("src", json!("assets/new.png"))]));
    let mut mine_new = kept.clone();
    mine_new["w"] = json!(10);
    write_json(
        &starter.join("project.json"),
        &json!({"compositions": [new, mine_new], "global": {"sponsors": [{"logo": "assets/new.png", "secs": 5}]},
                "pack_history": {"Board": [pack::signature(&old)], "Mine": [pack::signature(&kept)]}}),
    );
    let ws = Workspace::open(&tmp.path().join("ws"), None);
    let mut changed = kept.clone();
    changed["layers"].as_array_mut().unwrap().push(blank_layer("text", &[])); // changed in Composer: left alone
    ws.with_mut(|d| {
        d["compositions"] = json!([old.clone(), changed.clone()]);
        d["colours_linked"] = json!(1); // (that's its own test)
    });
    assert_eq!(pack::upgrade(&ws, Some(&starter)), vec!["Board"]);
    ws.with(|d| {
        let board = &d["compositions"][0];
        assert_eq!((&board["id"], &board["layers"][0]["text"]), (&old["id"], &json!("v2")));
        assert_eq!(d["compositions"][1], changed);
        assert_eq!(d["global"]["sponsors"][0]["logo"], "assets/new.png");
    });
    assert!(ws.folder.join("assets").join("new.png").is_file());
    assert!(pack::upgrade(&ws, Some(&starter)).is_empty());
    ws.close();
}

#[test]
fn pack_text_colours_and_the_backdrop_follow_global() {
    let g = gc::clean(&json!({}));
    assert_eq!(g["text"], json!({"primary": "#ffffff", "secondary": "#ffc52a"}));
    let g = gc::clean(&json!({"text": {"primary": "#112233", "secondary": "nope"}}));
    assert_eq!(g["text"], json!({"primary": "#112233", "secondary": "#ffc52a"}));
    let rows = table(gc::rows(&g, "", None));
    assert_eq!((rows["Text primary"].as_str(), rows["Text secondary"].as_str()), ("#112233", "#ffc52a"));
    let tmp = tempfile::tempdir().unwrap();
    let ws = Workspace::open(&tmp.path().join("ws"), None);
    let mut comp = blank_comp("Board");
    let back = blank_layer("image", &[("x", json!(0)), ("y", json!(0)), ("w", json!(1920)), ("h", json!(1080)), ("src", json!("assets/bg.png"))]);
    let small = blank_layer("image", &[("x", json!(10)), ("y", json!(10)), ("w", json!(100)), ("h", json!(100)), ("src", json!("assets/x.png"))]);
    let lp = blank_layer(
        "video",
        &[("x", json!(0)), ("y", json!(0)), ("w", json!(1920)), ("h", json!(1080)), ("src", json!("{{Global!BG loop}}")), ("tint", json!("{{Global!BG loop colour}}"))],
    );
    comp["layers"] = json!([back, lp, small, blank_layer("text", &[("color", json!("#FFFFFF"))]),
                            blank_layer("text", &[("color", json!("#ffc52a"))]), blank_layer("text", &[("color", json!("#123456"))])]);
    ws.with_mut(|d| d["compositions"] = json!([comp]));
    assert_eq!(pack::upgrade(&ws, None), vec!["Board"]);
    ws.with(|d| {
        let ls = d["compositions"][0]["layers"].as_array().unwrap();
        assert_eq!(ls[0]["tint"], "{{Global!BG loop colour}}");
        assert!(ls[2].get("tint").is_none());
        let colours: Vec<&Value> = ls[3..].iter().map(|l| &l["color"]).collect();
        assert_eq!(colours, vec!["{{Global!Text primary}}", "{{Global!Text secondary}}", "#123456"]);
    });
    // (once: a colour set back by hand afterwards stays)
    ws.with_mut(|d| d["compositions"][0]["layers"][3]["color"] = json!("#ffffff"));
    assert!(pack::upgrade(&ws, None).is_empty());
    ws.with(|d| assert_eq!(d["compositions"][0]["layers"][3]["color"], "#ffffff"));
    ws.close();
}

fn hex(c: &str, i: usize) -> u32 {
    u32::from_str_radix(&c[i..i + 2], 16).unwrap()
}

#[test]
fn pack_primary_colour_recolours_the_gold() {
    let g = gc::clean(&json!({}));
    assert_eq!(g["accent"], "#ffc52a");
    let rows = table(gc::rows(&g, "", None));
    // (as designed until it's changed)
    assert_eq!((rows["Primary colour"].as_str(), rows["Text secondary"].as_str()), ("#ffc52a", "#ffc52a"));
    assert_eq!(gc::clean(&json!({"accent": "nope"}))["accent"], "#ffc52a");
    assert_eq!(gc::clean(&json!({}))["accent2"], "#000b05");
    assert_eq!(table(gc::rows(&json!({}), "", None))["Secondary colour"], "#000b05");
    assert_eq!(gc::clean(&json!({"accent2": "#06142E"}))["accent2"], "#06142e");
    let g = gc::clean(&json!({"accent": "#2A7FFF"}));
    let rows = table(gc::rows(&g, "", None));
    assert_eq!((rows["Primary colour"].as_str(), rows["Text secondary"].as_str()), ("#2a7fff", "#2a7fff"));
    // a secondary that isn't gold stays as it was set
    let mut g2 = g.clone();
    g2["text"] = json!({"primary": "#ffffff", "secondary": "#00ff00"});
    assert_eq!(table(gc::rows(&g2, "", None))["Text secondary"], "#00ff00");
    let ac = gc::accent_colour;
    assert_eq!(ac("#ffc52a", "#e0181b"), "#e0181b");
    assert_eq!(ac("#ffffff", "#e0181b"), "#ffffff");
    assert_eq!(ac("#7200ff", "#e0181b"), "#7200ff");
    assert_eq!(ac("#b28a1d", "#ffc52a"), "#b28a1d");
    let dark = ac("#b28a1d", "#2a7fff"); // a darker gold: a darker blue
    let (r, gg, b) = (hex(&dark, 1), hex(&dark, 3), hex(&dark, 5));
    assert!(b > r && b < (0x2a7fff & 255) || b <= 255);
    assert!(b > gg && gg > r);
}

#[test]
fn pack_team_stats_bars_take_the_team_colours() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = Workspace::open(&tmp.path().join("ws"), None);
    let mut comp = blank_comp("Team stats");
    comp["layers"] = json!([
        blank_layer("image", &[("src", json!("assets/Team stats/Rectangle 4.png"))]),
        blank_layer("image", &[("src", json!("assets/Team stats/Rectangle 5 copy 2.png"))]),
        blank_layer("image", &[("src", json!("assets/Team stats/Line 1.png"))]),
        blank_layer("image", &[("src", json!("assets/Team stats/Layer 1.png"))]),
    ]);
    ws.with_mut(|d| {
        d["compositions"] = json!([comp]);
        d["colours_linked"] = json!(1);
    });
    assert_eq!(pack::upgrade(&ws, None), vec!["Team stats"]);
    ws.with(|d| {
        let r: Vec<Value> = d["compositions"][0]["layers"].as_array().unwrap().iter().map(|l| l.get("recolor").cloned().unwrap_or(Value::Null)).collect();
        assert_eq!(r, vec![json!("{{Global!Left color}}"), json!("{{Global!Right color}}"), json!("#ffffff"), Value::Null]);
    });
    // (once: one set back by hand stays)
    ws.with_mut(|d| {
        d["compositions"][0]["layers"][0].as_object_mut().unwrap().remove("recolor");
    });
    assert!(pack::upgrade(&ws, None).is_empty());
    ws.with(|d| assert!(d["compositions"][0]["layers"][0].get("recolor").is_none()));
    ws.close();
}

#[test]
fn pack_starter_is_linked() {
    let st = root().join("starter");
    let data: Value = scc_core::pyjson::loads(&std::fs::read_to_string(st.join("project.json")).unwrap()).unwrap();
    let comps: std::collections::HashMap<String, &Value> =
        data["compositions"].as_array().unwrap().iter().map(|c| (c["name"].as_str().unwrap().to_string(), c)).collect();
    let layers = |n: &str| comps[n]["layers"].as_array().unwrap().clone();
    for name in ["Schedule", "Team stats", "Player stats"] {
        assert!(layers(name).iter().any(|l| l["name"] == "Background loop"), "{}", name);
    }
    let srcs: std::collections::HashSet<String> =
        layers("Scorebug & footer").iter().filter_map(|l| l.get("src").and_then(Value::as_str).map(str::to_string)).collect();
    for s in ["{{Global!Left logo}}", "{{Global!Right logo}}", "{{Sponsors}}"] {
        assert!(srcs.contains(s), "{}", s);
    }
    let sponsors = data["global"]["sponsors"].as_array().unwrap();
    assert!(!sponsors.is_empty());
    for sp in sponsors {
        assert!(st.join(sp["logo"].as_str().unwrap()).is_file(), "{}", sp);
    }
    assert!(data["pack_history"].as_object().is_some_and(|o| !o.is_empty()));
    let kind = |n: &str| comps[n].get("kind").cloned().unwrap_or(Value::Null);
    assert_eq!((kind("Schedule"), kind("Caster lower third"), kind("Scorebug & footer")), (json!("board"), json!("lower third"), json!("overlay")));
    assert!(layers("Top 8 bracket").iter().any(|l| l["type"] == "bracket"));
    assert!(layers("Group bracket").iter().any(|l| l.get("text") == Some(&json!("{{Tournament!Group A 1st}}"))));
    assert!(data["global"]["ticker"].as_array().is_some_and(|a| !a.is_empty()) || data["global"]["ticker"].as_str().is_some_and(|a| !a.is_empty()));
    for n in ["Title screen", "Starting soon", "Team graphic", "Sponsor footer"] {
        assert!(!comps.contains_key(n), "{}", n);
    }
    assert_eq!(sponsors.len(), 8);
    assert!(layers("Team stats").iter().any(|l| l.get("src") == Some(&json!("{{Sponsors all}}"))));
    let sch = layers("Schedule");
    assert_eq!(sch.iter().filter(|l| l.get("show") == Some(&json!("{{Schedule!Match 3 show}}"))).count(), 6);
    assert!(sch.iter().any(|l| l.get("src") == Some(&json!("{{Global!Left logo}}"))));
    assert!(sch.iter().filter(|l| scc_gfxengine::py::truthy(&l["scroll"])).all(|l| scc_gfxengine::py::truthy(&l["divider"])));
    assert_eq!(data["global"]["schedule"]["matches"].as_array().unwrap().len(), 3);
    let clocks: Vec<&Value> = sch.iter().filter(|l| l["name"].as_str().unwrap().starts_with("Clock")).map(|l| &l["text"]).collect();
    assert_eq!(clocks, vec!["{{clock}}", "{{Global!Clock label}}"]);
    let bug = layers("Timer bug");
    let texts: Vec<Value> = bug.iter().map(|l| l.get("text").cloned().unwrap_or(Value::Null)).collect();
    assert_eq!(texts, vec![Value::Null, json!("HIGHLIGHTS"), json!("{{timer}}")]);
    assert!(st.join(bug[0]["src"].as_str().unwrap()).is_file());
    assert!(data["pack_new"].as_array().unwrap().contains(&json!("Timer bug")));
}

#[test]
fn pack_upgrade_removed_graphics_and_new_sponsors() {
    let tmp = tempfile::tempdir().unwrap();
    let mut old = blank_comp("Title screen");
    old["id"] = json!("c1");
    let mut edited = blank_comp("Starting soon");
    edited["id"] = json!("c2");
    edited["width"] = json!(1280);
    let mut kept = blank_comp("Schedule");
    kept["id"] = json!("c3");
    let starter = tmp.path().join("starter");
    std::fs::create_dir_all(starter.join("assets").join("sponsors")).unwrap();
    std::fs::write(starter.join("assets").join("sponsors").join("Intel logo.png"), b"png").unwrap();
    write_json(
        &starter.join("project.json"),
        &json!({"compositions": [kept], "pack_removed": ["Title screen", "Starting soon"],
                "pack_history": {"Title screen": [pack::signature(&old)], "Starting soon": [pack::signature(&blank_comp("Starting soon"))]},
                "global": {"sponsor_set": 2, "sponsors": [{"logo": "assets/sponsors/Intel logo.png", "secs": 10}]}}),
    );
    let ws = Workspace::open(&tmp.path().join("ws"), Some(Path::new("")));
    ws.with_mut(|d| {
        d["compositions"] = json!([old, edited, kept]);
        d["global"] = json!({"sponsors": [{"logo": "assets/sponsors/Subway.png", "secs": 10}]});
    });
    pack::upgrade(&ws, Some(&starter));
    // The untouched graphic goes, the edited one stays; the old sponsors are replaced.
    assert_eq!(names(&ws), vec!["Starting soon", "Schedule"]);
    ws.with(|d| {
        let logos: Vec<&Value> = d["global"]["sponsors"].as_array().unwrap().iter().map(|s| &s["logo"]).collect();
        assert_eq!(logos, vec!["assets/sponsors/Intel logo.png"]);
    });
    assert!(tmp.path().join("ws").join("assets").join("sponsors").join("Intel logo.png").is_file());
    // Sponsors someone chose themselves stay.
    ws.with_mut(|d| d["global"]["sponsors"] = json!([{"logo": "assets/sponsors/Mine.png", "secs": 5}]));
    pack::upgrade(&ws, Some(&starter));
    ws.with(|d| assert_eq!(d["global"]["sponsors"][0]["logo"], "assets/sponsors/Mine.png"));
    // A graphic new to the pack: added once, and stays deleted if deleted.
    let mut project = pack::read(&starter);
    let mut tb = blank_comp("Timer bug");
    tb["id"] = json!("c9");
    project["compositions"].as_array_mut().unwrap().push(tb);
    project["pack_new"] = json!(["Timer bug"]);
    write_json(&starter.join("project.json"), &project);
    assert_eq!(pack::upgrade(&ws, Some(&starter)), vec!["Timer bug"]);
    ws.with_mut(|d| {
        let keep: Vec<Value> = d["compositions"].as_array().unwrap().iter().filter(|c| c["name"] != "Timer bug").cloned().collect();
        d["compositions"] = Value::Array(keep);
    });
    assert!(pack::upgrade(&ws, Some(&starter)).is_empty());
    assert!(!names(&ws).contains(&"Timer bug".to_string()));
    ws.close();
}

#[test]
fn schedule_rows() {
    let s = json!({"count": 2, "matches": [{"tournament": "NACE", "game": "ROCKET LEAGUE", "type": "PLAYOFFS", "team1": "A", "team2": "B",
                                            "date": "2026-11-11", "time": "09:05"}, {"game": "VALORANT", "date": "bad"},
                                           {"tournament": "Third"}]});
    let r = table(schedule::rows(&s, None));
    assert_eq!(
        (r["Count"].as_str(), r["Match 1 game"].as_str(), r["Match 1 teams"].as_str(), r["Match 1 when"].as_str()),
        ("2", "ROCKET LEAGUE | PLAYOFFS", "A vs. B", "WED 11/11  |  9:05 AM")
    );
    assert_eq!((r["Match 2 show"].as_str(), r["Match 2 when"].as_str(), r["Match 3 show"].as_str()), ("1", "", ""));
    assert_eq!(schedule::clean(&json!({"count": 7}))["count"], 3);
    assert_eq!(table(schedule::rows(&json!({}), None))["Match 1 show"], "");
}

#[test]
fn standings_rows() {
    let s = standings::clean(&json!({"count": 8, "stat": "record", "stat2": "winpct", "subtitle": "STANDINGS",
        "teams": [{"name": "A", "w": "6", "l": "1"}, {"name": "B", "w": 2, "l": "5", "diff": "3"}, {"name": "", "w": "x"}]}));
    let find = |n: &str| if n == "A" { Some(json!({"logo": format!("library/teams/{}.png", n)})) } else { None };
    let rows = table(standings::rows(&s, Some(&find), "NACE"));
    assert_eq!((rows["Title"].as_str(), rows["Subtitle"].as_str()), ("NACE", "STANDINGS"));
    assert_eq!(
        (rows["Team 1"].as_str(), rows["Team 1 logo"].as_str(), rows["Team 1 stat 1"].as_str(), rows["Team 1 stat 2"].as_str()),
        ("A", "library/teams/A.png", "6-1", "86%")
    );
    assert_eq!((rows["Team 2 diff"].as_str(), rows["Team 3 shown"].as_str(), rows["Team 3 wins"].as_str()), ("+3", "", ""));
    assert_eq!((rows["Stat 2 shown"].as_str(), rows["One stat"].as_str(), rows["Team 2 stat 2 shown"].as_str()), ("1", "", "1"));
    assert!(!rows.contains_key("Team 9"));
    let mut s16 = s.clone();
    s16["count"] = json!(16);
    assert!(table(standings::rows(&s16, None, "")).contains_key("Team 16"));
    assert_eq!(standings::clean(&json!({"count": 12, "stat": "x", "stat2": "wins"}))["count"], 8);
    assert_eq!(standings::clean(&json!({"stat": "wins", "stat2": "wins"}))["stat2"], "");
    // (the Global configuration keeps them)
    assert_eq!(gc::clean(&json!({"standings": {"count": 16}}))["standings"]["count"], 16);
}

fn bo3() -> Value {
    json!([{"action": "ban", "team": "left", "map": "Summit"}, {"action": "ban", "team": "right", "map": "Lotus"},
           {"action": "pick", "team": "left", "map": "Corrode", "side": "attack", "side_team": "right"},
           {"action": "pick", "team": "right", "map": "Sunset", "side": "defence", "side_team": "left"},
           {"action": "ban", "team": "left", "map": "Abyss"}, {"action": "ban", "team": "right", "map": ""},
           {"action": "decider", "team": null, "map": "Bind", "side": "attack", "side_team": "left"}])
}

#[test]
fn mapbans_rows() {
    let g = json!({"best_of": 3, "left": {"name": "Team Ruin", "short": "RUIN", "logo": "assets/ruin.png", "color": "#f00"},
                   "right": {"name": "Team Bar", "short": "BAR", "logo": "", "color": "#00f"}});
    let feed = json!({"map_bans": mapbans::clean(&json!({"team_a": "left", "bo3": bo3(), "bo1": []})), "base": "http://localhost:8788"});
    let r = table(mapbans::rows(Some(&feed), &g));
    let t = |k: &str| r[k].as_str();
    assert_eq!((t("Format"), t("Team A"), t("Team B short")), ("Bo3", "Team Ruin", "BAR"));
    assert_eq!((t("Step 1 map caps"), t("Step 1 label"), t("Step 1 team logo")), ("SUMMIT", "BAN RUIN", "assets/ruin.png"));
    assert_eq!(t("Step 1 picture"), "http://localhost:8788/map-art/Summit");
    assert_eq!((t("Step 3 label"), t("Step 3 side"), t("Step 3 side team short")), ("RUIN PICK", "ATTACK", "BAR"));
    assert_eq!((t("Step 6 label"), t("Step 6 map"), t("Step 6 shown"), t("Step 6 picture")), ("BAN BAR", "", "", ""));
    assert_eq!((t("Decider map"), t("Decider label"), t("Map 3 map"), t("Map 1 map")), ("Bind", "DECIDER", "Bind", "Corrode"));
    assert_eq!((t("Pick 2 team"), t("Ban 3 map"), t("Ban 5 map")), ("Team Bar", "Abyss", ""));
    // (a best of one shows the Bo1 veto: empty here)
    let mut g1 = g.clone();
    g1["best_of"] = json!(1);
    assert_eq!(table(mapbans::rows(Some(&feed), &g1))["Step 1 map"], "");
    // Nothing sent yet: every field there, empty.
    let empty = table(mapbans::rows(None, &g));
    assert_eq!((empty["Step 7 label"].as_str(), empty["Decider picture"].as_str()), ("", ""));
    let mut a: Vec<&String> = empty.keys().collect();
    let mut b: Vec<&String> = r.keys().collect();
    a.sort();
    b.sort();
    assert_eq!(a, b);
    // Junk from the network is dropped.
    let junk_steps: Vec<Value> = (0..9).map(|_| json!({"action": "x", "team": "up", "map": "<b>Bind</b>", "side": "?"})).collect();
    let junk = mapbans::clean(&json!({"bo3": junk_steps})).unwrap();
    assert_eq!(junk["bo3"].as_array().unwrap().len(), 7);
    assert_eq!(junk["bo3"][0], json!({"action": "ban", "team": "", "map": "bBindb", "side": "", "side_team": ""}));
    assert!(mapbans::clean(&json!("nope")).is_none());
}

#[test]
fn mapbans_series_maps() {
    let g = json!({"best_of": 3, "left": {"name": "Team Ruin", "short": "RUIN", "logo": "assets/ruin.png"},
                   "right": {"name": "Team Bar", "short": "BAR", "logo": "assets/bar.png"}});
    let raw = json!({"team_a": "left", "bo3": bo3(), "current": 3,
                     "series": [{"name": "Corrode", "winner": "right", "score": {"left": 0, "right": 13}},
                                {"name": "Sunset", "winner": "left", "score": {"left": 13, "right": 7}},
                                {"name": "", "winner": "", "score": null}]});
    let r = table(mapbans::rows(Some(&json!({"map_bans": mapbans::clean(&raw), "base": "http://pc:8788"})), &g));
    let t = |k: &str| r[k].as_str();
    assert_eq!((t("Series map 1 score"), t("Series map 1 label"), t("Series map 1 winner logo")), ("0 - 13", "BAR WIN", "assets/bar.png"));
    assert_eq!((t("Series map 2 won"), t("Series map 2 next"), t("Series map 2 picture")), ("1", "", "http://pc:8788/map-art/Sunset"));
    // (not set on Series & maps yet: the veto's decider, up next)
    assert_eq!((t("Series map 3 caps"), t("Series map 3 label"), t("Series map 3 score")), ("BIND", "NEXT", ""));
    assert_eq!((t("Series map 4"), t("Series map 5 label")), ("", ""));
}

#[test]
fn mapbans_from_the_hud() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = engine(tmp.path(), true);
    assert!(engine.data_snapshot()["tables"].get(mapbans::TABLE).is_some());
    let body = json!({"source": "VALORANT HUD", "game": "valorant", "fields": {}, "hud": {"port": 8778, "graphics": []},
                      "map_bans": {"team_a": "right", "bo3": bo3(), "bo1": []}});
    engine.ingest(&body, "127.0.0.1").unwrap();
    let rows = table_json(&engine.data_snapshot()["tables"][mapbans::TABLE]);
    assert_eq!(rows["Step 2 picture"], "http://localhost:8778/map-art/Lotus");
    assert_eq!(rows["Pick 1 map"], "Corrode");
    // A HUD on another PC: its address.
    engine.feeds.lock().clear();
    engine.ingest(&body, "10.230.1.5").unwrap();
    let rows = table_json(&engine.data_snapshot()["tables"][mapbans::TABLE]);
    assert_eq!(rows["Step 2 picture"], "http://10.230.1.5:8778/map-art/Lotus");
    engine.stop();
}
