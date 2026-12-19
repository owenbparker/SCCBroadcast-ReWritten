//! Port of apps/gfxengine/tests/test_gfx.py: OpponentLineupTests,
//! PastResultsTests, MatchupTests, NewPackGraphicsTests,
//! MostPlayedAgentTests, CasterVersionTests, NewNamePlateTests,
//! StatsTests.test_agent_pictures_in_installed_app.

mod common;

use common::{engine, root, table, table_json};
use scc_gfxengine::project::{blank_comp, blank_layer, caster_version, copy_animations, Workspace, CASTER_GAP};
use scc_gfxengine::teams::{mains, player_named, roster_rows, Teams};
use scc_gfxengine::{globalcfg as gc, matchup, pack, results, stats};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

fn comp_named<'a>(comps: &'a [Value], n: &str) -> &'a Value {
    comps.iter().find(|c| c["name"] == n).unwrap()
}

#[test]
fn opponent_lineup_shows_the_other_team() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine(tmp.path(), true);
    let comps = e.ws().get()["compositions"].as_array().unwrap().clone();
    let names: Vec<&str> = comps.iter().map(|c| c["name"].as_str().unwrap()).collect();
    for n in 1..6 {
        assert!(names.contains(&format!("Opponent lineup ({})", n).as_str()), "{}", n);
    }
    let opp = comp_named(&comps, "Opponent lineup (5)");
    let mine = comp_named(&comps, "Player graphic (5)");
    let text = scc_core::pyjson::dumps(opp);
    assert!(!text.contains("Roster!"));
    assert!(text.contains("{{Opponent!Player 5 headshot}}"));
    assert_eq!(opp["layers"].as_array().unwrap().len(), mine["layers"].as_array().unwrap().len()); // (the same design)
    e.save_teams(&[
        json!({"name": "Home", "game": "", "players": [{"name": "Owen", "ign": "o", "country": "ca", "photo": "library/teams/players/o.png"}]}),
        json!({"name": "Away", "game": "", "players": [{"name": "Zed", "ign": "z", "country": "", "photo": "library/teams/players/z.png"}]}),
    ])
    .unwrap();
    e.set_global(&json!({"left": {"name": "Home"}, "right": {"name": "Away"}, "roster": "left"})).unwrap();
    let tabs = || e.data_snapshot()["tables"].clone();
    let t = tabs();
    let (roster, other) = (table_json(&t["Roster"]), table_json(&t["Opponent"]));
    assert_eq!((roster["Team"].as_str(), roster["Player 1"].as_str()), ("Home", "Owen"));
    assert_eq!(
        (other["Team"].as_str(), other["Side"].as_str(), other["Player 1"].as_str(), other["Player 1 headshot"].as_str()),
        ("Away", "right", "Zed", "library/teams/players/z.png")
    );
    e.set_global(&json!({"roster": "right"})).unwrap();
    let t = tabs();
    assert_eq!((table_json(&t["Roster"])["Team"].as_str(), table_json(&t["Opponent"])["Team"].as_str()), ("Away", "Home"));
    // Any team from the Teams tab instead of Global's.
    let mut all = e.teams.list();
    all.push(json!({"name": "Visitors", "game": "VALORANT", "players": [{"name": "Vee", "ign": "v", "country": "", "photo": ""}]}));
    e.save_teams(&all).unwrap();
    e.set_global(&json!({"roster": "team", "roster_team": {"name": "Visitors", "game": "VALORANT"}})).unwrap();
    let t = tabs();
    let roster = table_json(&t["Roster"]);
    assert_eq!((roster["Team"].as_str(), roster["Player 1"].as_str(), roster["Side"].as_str()), ("Visitors", "Vee", "team"));
    assert_eq!(table_json(&t["Opponent"])["Team"], "Away");
    assert_eq!(table_json(&t["Results"]).get("Team").map(String::as_str).unwrap_or("Visitors"), "Visitors");
    // (a Global team picked from the Teams tab: its opponent is the other side)
    e.set_global(&json!({"roster": "team", "roster_team": {"name": "Away", "game": ""}})).unwrap();
    let t = tabs();
    assert_eq!((table_json(&t["Roster"])["Team"].as_str(), table_json(&t["Opponent"])["Team"].as_str()), ("Away", "Home"));
    // Back to Global's: the team picked is kept, Global's left team shows.
    e.set_global(&json!({"roster": "left"})).unwrap();
    assert_eq!(e.global_config()["roster_team"]["name"], "Away");
    assert_eq!(table_json(&tabs()["Roster"])["Team"], "Home");
    // (no team named: Global's left)
    e.set_global(&json!({"roster": "team", "roster_team": {"name": ""}})).unwrap();
    assert_eq!(e.global_config()["roster"], "left");
    e.stop();
}

#[test]
fn past_results_for_a_team_newest_first_team_on_the_left() {
    let rs = results::clean(&json!([
        {"label": "Week 1", "date": "2026-10-01", "team1": "SCC", "score1": "3", "team2": "FAL", "score2": "1"},
        {"label": "Week 2", "date": "2026-10-08", "team1": "HUM", "score1": "2", "team2": "SCC", "score2": "0"},
        {"label": "Week 2", "date": "2026-10-08", "team1": "FAL", "score1": "2", "team2": "HUM", "score2": "1"}]));
    let find = |n: &str| Some(json!({"logo": format!("{}.png", n), "short": n}));
    let r = table(results::rows(&rs, "scc", Some(&find), "NACE RESULTS", ""));
    let t = |k: &str| r[k].as_str();
    assert_eq!((t("Count"), t("Record"), t("Title")), ("2", "1-1", "NACE RESULTS"));
    assert_eq!((t("Match 1 label"), t("Match 1 score"), t("Match 1 opponent"), t("Match 1 result")), ("Week 2", "0-2", "HUM", "L"));
    assert_eq!((t("Match 2 score"), t("Match 2 opponent logo"), t("Match 2 show")), ("3-1", "FAL.png", "1"));
    assert_eq!(t("Match 3 show"), "");
}

fn rows_of(v: &[&[&str]]) -> Vec<Vec<String>> {
    v.iter().map(|r| r.iter().map(|s| s.to_string()).collect()).collect()
}

#[test]
fn past_results_import_with_or_without_titles() {
    let got = results::from_rows(&rows_of(&[&["Date", "Week", "Home", "Score", "Away"], &["10/02/2026", "Week 1 - Game 1", "SCC", "3-1", "FAL"]]));
    let picked: Map<String, Value> = results::KEYS.iter().map(|k| (k.to_string(), got[0][*k].clone())).collect();
    assert_eq!(Value::Object(picked), json!({"label": "Week 1 - Game 1", "date": "2026-10-02", "team1": "SCC", "score1": "3", "team2": "FAL", "score2": "1"}));
    let got = results::from_rows(&rows_of(&[&["Week 2", "2026-10-09", "SCC", "2", "0", "HUM"]]));
    assert_eq!((&got[0]["team1"], &got[0]["score1"], &got[0]["score2"], &got[0]["team2"]), (&json!("SCC"), &json!("2"), &json!("0"), &json!("HUM")));
    let got = results::from_rows(&rows_of(&[&["Week 3", "SCC", "1-2", "FAL"]]));
    assert_eq!((&got[0]["label"], &got[0]["team1"], &got[0]["score2"], &got[0]["team2"]), (&json!("Week 3"), &json!("SCC"), &json!("2"), &json!("FAL")));
    let merged = results::merge(&got, &results::from_rows(&rows_of(&[&["Week 3", "SCC", "2-2", "FAL"]])));
    assert_eq!((merged.as_array().unwrap().len(), &merged[0]["score1"]), (1, &json!("2")));
}

#[test]
fn matchup_eafc_typed_names_and_half_time() {
    let g = gc::clean(&json!({"left": {"name": "SCC"}, "right": {"name": "FUEL"}}));
    let teams = json!({"left": {"name": "SCC", "players": [{"name": "Hyper", "ign": "", "country": "", "photo": ""}]}, "right": {"name": "FUEL", "players": []}});
    let find = |s: &str| teams.get(s).cloned();
    let rows = |eafc: Value| table(matchup::spotlight_rows(&g, &find, eafc.as_object().unwrap_or(&Map::new())));
    let sp = rows(Value::Null);
    assert_eq!(
        (sp["Left solo"].as_str(), sp["Right solo"].as_str(), sp["Pitch left name"].as_str(), sp["Pitch right name"].as_str()),
        ("Hyper", "FUEL", "Hyper", "FUEL")
    );
    let sp = rows(json!({"right_typed": "Max", "half": "1"}));
    assert_eq!((sp["Left solo"].as_str(), sp["Right solo"].as_str()), ("Hyper", "Max"));
    assert_eq!((sp["Pitch left name"].as_str(), sp["Pitch right name"].as_str()), ("Max", "Hyper"));
}

#[test]
fn matchup_spotlight_and_head_to_head() {
    let g = gc::clean(&json!({"left": {"name": "SCC", "short": "SCC"}, "right": {"name": "FAL"}, "spotlight": "right 2", "h2h": {"right": "2"}}));
    let teams = json!({"left": {"name": "SCC", "game": "VALORANT", "players": [{"name": "Jazii", "ign": "Jazii#1", "country": "ca", "photo": "j.png"}]},
                       "right": {"name": "FAL", "game": "VALORANT", "players": [{"name": "A", "ign": "A#1", "country": "", "photo": ""},
                                                                                {"name": "Cale", "ign": "Cale#1", "country": "", "photo": "c.png"}]}});
    let find = |s: &str| teams.get(s).cloned();
    let sp = table(matchup::spotlight_rows(&g, &find, &Map::new()));
    assert_eq!((sp["Name"].as_str(), sp["Headshot"].as_str(), sp["Line"].as_str(), sp["Left player 1"].as_str()), ("Cale", "c.png", "FAL VALORANT", "Jazii"));
    let mut f = json!({"SCORE LEFT": 5, "SCORE RIGHT": 3});
    for (side, names) in [("LEFT", ["Jazii#1", "B#1"]), ("RIGHT", ["A#1", "Cale#1"])] {
        for (i, nm) in names.iter().enumerate() {
            let n = i + 1;
            f[format!("{} P{} NAME", side, n)] = json!(nm);
            f[format!("{} P{} K", side, n)] = json!(10 * (3 - n as i64));
            f[format!("{} P{} D", side, n)] = json!(5);
            f[format!("{} P{} A", side, n)] = json!(2);
        }
    }
    let data = stats::read("valorant", &f);
    let ign = |t: &Value, n: &str| player_named(t, n);
    let hh = table(matchup::h2h_rows(&g, data.as_ref(), &find, &ign, &[]));
    assert_eq!((hh["Left name"].as_str(), hh["Left headshot"].as_str(), hh["Left row 1"].as_str(), hh["Row 2 title"].as_str()), ("Jazii", "j.png", "20/5/2", "FK"));
    assert_eq!((hh["Right name"].as_str(), hh["Right row 1"].as_str(), hh["Right row 3"].as_str()), ("Cale", "10/5/2", "40%"));
    let none_find = |_: &str| None;
    let none = table(matchup::h2h_rows(&gc::clean(&json!({})), None, &none_find, &ign, &[]));
    assert_eq!((none["Left row 1"].as_str(), none["Row 1 title"].as_str(), none["Status"].as_str()), ("0/0/0", "K/D/A", ""));
}

const NEW: [&str; 8] = ["Footer", "Back in bug", "Back soon bug", "Head chicklet", "Caster 1x lower third", "Caster 3x lower third", "Recent results", "Head to head"];

fn starter_project() -> Value {
    scc_core::pyjson::loads(&std::fs::read_to_string(root().join("starter").join("project.json")).unwrap()).unwrap()
}

#[test]
fn new_pack_graphics_in_the_pack_linked_up_with_their_files() {
    let data = starter_project();
    let comps: HashMap<String, &Value> = data["compositions"].as_array().unwrap().iter().map(|c| (c["name"].as_str().unwrap().to_string(), c)).collect();
    for name in NEW {
        assert!(data["pack_new"].as_array().unwrap().contains(&json!(name)), "{}", name);
        assert!(data["pack_history"].get(name).is_some(), "{}", name);
        for l in comps[name]["layers"].as_array().unwrap() {
            let src = l.get("src").and_then(Value::as_str).unwrap_or("");
            if !src.is_empty() && !src.contains("{{") {
                assert!(root().join("starter").join(src).is_file(), "{} {}", name, src);
            }
        }
    }
    let text = |n: &str| scc_core::pyjson::dumps(comps[n]);
    assert!(text("Footer").contains("{{Run of show!Now text}}"));
    assert!(text("Footer").contains("{{countdown:Run of show!Next map at}}"));
    assert!(text("Back in bug").contains("{{Global!Left logo}}"));
    let bug: HashMap<String, &Value> = comps["Back in bug"]["layers"].as_array().unwrap().iter().map(|l| (l["name"].as_str().unwrap().to_string(), l)).collect();
    assert_eq!((&bug["Left colour"]["fill"], &bug["Right colour"]["fill"]), (&json!("{{Global!Left color}}"), &json!("{{Global!Right color}}")));
    assert_eq!(bug["Background loop"]["show"], "{{Global!Bug loop}}");
    assert_eq!(bug["Background loop"]["zoom"], "{{Global!Bug loop zoom}}");
    let g = gc::clean(&json!({"bug_loop_zoom": 150}));
    assert_eq!(table(gc::rows(&g, "", None))["Bug loop zoom"], "1.5");
    assert_eq!(gc::clean(&json!({"bug_loop_zoom": 9999}))["bug_loop_zoom"], 400);
    assert_eq!(gc::clean(&json!({}))["bug_loop_zoom"], 100);
    assert!(root().join("starter").join(bug["Background loop"]["mask"].as_str().unwrap()).is_file());
    assert!(text("Back soon bug").contains("{{clock}}"));
    assert!(text("Head chicklet").contains("{{Spotlight!Headshot}}"));
    let casters = comps["Caster 3x lower third"]["layers"].as_array().unwrap().iter().filter(|l| l["field"].as_str().unwrap_or("").starts_with("Caster")).count();
    assert_eq!(casters, 6);
    assert!(text("Recent results").contains("{{Results!Match 4 score}}"));
    assert!(text("Head to head").contains("{{Head to head!Right row 4}}"));
}

#[test]
fn new_pack_graphics_old_workspaces_get_them() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = Workspace::open(tmp.path(), Some(Path::new("")));
    let mut c = blank_comp("Schedule");
    c["id"] = json!("c1");
    ws.with_mut(|d| d["compositions"] = json!([c]));
    let added = pack::upgrade(&ws, Some(&root().join("starter")));
    for name in NEW {
        assert!(added.contains(&name.to_string()), "{}", name);
    }
    let comp = ws.with(|d| comp_named(d["compositions"].as_array().unwrap(), "Footer").clone());
    let files: Vec<String> = comp["layers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|l| l.get("src").and_then(Value::as_str).filter(|s| s.starts_with("assets/")).map(String::from))
        .collect();
    assert!(!files.is_empty() && files.iter().all(|f| ws.asset_path(f).unwrap().is_file()));
    ws.close();
}

#[test]
fn most_played_agent_stands_in_for_a_missing_headshot() {
    let agents = mains()["VALORANT"].as_array().unwrap();
    assert!(agents.contains(&json!("Jett")));
    for a in agents {
        assert!(root().join("web").join("agents").join("bust").join(format!("{}.png", a.as_str().unwrap())).is_file(), "{}", a);
    }
    let tmp = tempfile::tempdir().unwrap();
    let teams = Teams::open(tmp.path(), true);
    teams
        .save(&[json!({"name": "Saints", "game": "valorant", "players": [
            {"name": "A", "ign": "a", "photo": "library/teams/players/a.png", "main": "Jett"},
            {"name": "B", "ign": "b", "main": "sova"},
            {"name": "C", "ign": "c"},
            {"name": "D", "ign": "d", "main": "Someone"}]})])
        .unwrap();
    let again = Teams::open(tmp.path(), true); // (kept in teams.csv)
    let team = again.find("Saints", "VALORANT").unwrap();
    let ms: Vec<&Value> = team["players"].as_array().unwrap().iter().map(|p| &p["main"]).collect();
    assert_eq!(ms, vec!["Jett", "Sova", "", "Someone"]);
    let first_line = std::fs::read_to_string(tmp.path().join("teams.csv")).unwrap().lines().next().unwrap().to_string();
    assert!(first_line.contains("Player 1 agent"));
    let r = table(roster_rows(Some(&team), "left", None, 5));
    assert_eq!(r["Player 1 headshot"], "library/teams/players/a.png"); // headshot wins
    assert_eq!(r["Player 1 agent picture"], "agents/bust/Jett.png");
    assert_eq!(r["Player 2 headshot"], "agents/bust/Sova.png");
    assert_eq!((r["Player 3 headshot"].as_str(), r["Player 4 headshot"].as_str()), ("", ""));
    assert_eq!(r["Player 2 agent"], "Sova");
    // a team with only agents still shows them, not the "no headshots" silhouettes
    teams
        .save(&[json!({"name": "Hawks", "game": "VALORANT", "players": [{"name": "E", "main": "Omen"}]}),
                json!({"name": "Rockets", "game": "Rocket League", "players": [{"name": "F", "main": "Jett"}]})])
        .unwrap();
    assert_eq!(table(roster_rows(teams.find("Hawks", "VALORANT").as_ref(), "left", None, 5))["No headshots"], "");
    let rl = table(roster_rows(teams.find("Rockets", "Rocket League").as_ref(), "left", None, 5)); // (agents are VALORANT's)
    assert_eq!((rl["Player 1 headshot"].as_str(), rl["No headshots"].as_str()), ("", "1"));
    // an old teams.csv (no agent columns) reads as before
    std::fs::write(tmp.path().join("teams.csv"), "Name,Game,Player 1,Player 1 ID,Player 1 country,Player 1 headshot\nSaints,VALORANT,A,a,ca,a.png\n").unwrap();
    let p = Teams::open(tmp.path(), true).find("Saints", "VALORANT").unwrap()["players"][0].clone();
    assert_eq!((&p["name"], &p["photo"], &p["main"]), (&json!("A"), &json!("library/teams/a.png"), &json!("")));
}

fn sorted_dump(v: &Value) -> String {
    scc_core::pyjson::dumps(&pack::sorted_keys(v))
}

fn kv(pairs: &[(&str, Value)]) -> Vec<(&'static str, Value)> {
    pairs.iter().map(|(k, v)| (Box::leak(k.to_string().into_boxed_str()) as &'static str, v.clone())).collect()
}

#[test]
fn caster_version_two_and_three_caster_name_plates() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = Workspace::open(&tmp.path().join("ws"), Some(Path::new("")));
    let mut solo = blank_comp("Name Plate Solo");
    let anim = json!({"in": {"type": "wipe-right", "dur": 450, "delay": 60, "ease": "out"}, "out": {"type": "fade", "dur": 250, "delay": 30}});
    solo["layers"] = json!([
        blank_layer("rect", &kv(&[("name", json!("Box")), ("x", json!(726)), ("y", json!(870)), ("w", json!(478)), ("h", json!(124)), ("anim", anim.clone()), ("origin", json!([965, 932]))])),
        blank_layer("image", &kv(&[("name", json!("Logo")), ("x", json!(726)), ("y", json!(870)), ("w", json!(124)), ("h", json!(124)), ("field", json!("Logo")), ("anim", anim.clone())])),
        blank_layer("text", &kv(&[("name", json!("Caster 1")), ("x", json!(860)), ("y", json!(880)), ("w", json!(330)), ("h", json!(50)), ("field", json!("Caster 1")), ("anim", anim.clone()), ("text", json!("{{Global!Caster 1}}"))])),
        blank_layer("text", &kv(&[("name", json!("Hidden")), ("x", json!(0)), ("y", json!(0)), ("w", json!(1920)), ("h", json!(1080)), ("visible", json!(false))])),
    ]);
    let solo = ws.add_comp(Some(solo), None);
    let sid = solo["id"].as_str().unwrap();
    let before = sorted_dump(&ws.comp(sid).unwrap());
    let made = ws.caster_versions(sid, &[2, 3], CASTER_GAP).unwrap();
    let (duo, trio) = (&made[0], &made[1]);
    assert_eq!((&duo["name"], &trio["name"]), (&json!("Name Plate Duo"), &json!("Name Plate Trio")));
    assert_eq!(sorted_dump(&ws.comp(sid).unwrap()), before); // the solo is as it was
    let names: Vec<Value> = ws.get()["compositions"].as_array().unwrap().iter().map(|c| c["name"].clone()).collect();
    assert_eq!(names, vec![json!("Name Plate Solo"), json!("Name Plate Duo"), json!("Name Plate Trio")]);
    for (comp, n) in [(duo, 2usize), (trio, 3usize)] {
        let ls = comp["layers"].as_array().unwrap();
        let boxes: Vec<&Value> = ls.iter().filter(|l| l["name"] == "Box").collect();
        assert_eq!(ls.len(), 4 * n);
        let x = |l: &Value| l["x"].as_f64().unwrap();
        assert!((0..n - 1).all(|i| x(boxes[i + 1]) - x(boxes[i]) - 478.0 == 20.0)); // 20 px gaps
        let row = x(boxes[n - 1]) + 478.0 - x(boxes[0]);
        assert_eq!(x(boxes[0]) + row / 2.0, 965.0); // centred where the solo was
        assert!(ls.iter().filter(|l| l["name"] != "Hidden").all(|l| l["anim"] == anim));
        let origins: Vec<f64> = boxes.iter().map(|b| b["origin"][0].as_f64().unwrap() - x(b)).collect();
        assert_eq!(origins, vec![239.0; n]);
        let logos: Vec<String> = ls.iter().filter(|l| l["type"] == "image").map(|l| l["field"].as_str().unwrap().to_string()).collect();
        let mut want = vec!["Logo".to_string()];
        want.extend((2..=n).map(|k| format!("Logo {}", k)));
        assert_eq!(logos, want);
        let texts: Vec<String> = ls.iter().filter(|l| l["field"].as_str().unwrap_or("").starts_with("Caster")).map(|l| l["text"].as_str().unwrap().to_string()).collect();
        assert_eq!(texts, (1..=n).map(|k| format!("{{{{Global!Caster {}}}}}", k)).collect::<Vec<_>>());
        let groups: Vec<String> = ls.iter().step_by(4).map(|l| l["groupName"].as_str().unwrap().to_string()).collect();
        assert_eq!(groups, (1..=n).map(|k| format!("Caster {}", k)).collect::<Vec<_>>());
        let ids: HashSet<&str> = ls.iter().map(|l| l["id"].as_str().unwrap()).collect();
        assert_eq!(ids.len(), 4 * n);
    }
    // (made again: new graphics, the first ones kept)
    let again = ws.caster_versions(sid, &[2], CASTER_GAP).unwrap();
    assert_eq!(again[0]["name"], "Name Plate Duo copy");
    ws.close();
}

fn a(t: &str, d: i64, dl: i64, ot: &str) -> Value {
    json!({"in": {"type": t, "dur": d, "delay": dl, "ease": "linear"}, "out": {"type": ot, "dur": 250, "delay": 0}})
}

fn plate_solo() -> Value {
    let mut solo = blank_comp("Name Plate Solo");
    solo["layers"] = json!([
        blank_layer("rect", &kv(&[("name", json!("Box")), ("x", json!(700)), ("y", json!(900)), ("w", json!(520)), ("h", json!(120)), ("anim", a("wipe-right", 600, 0, "wipe-left"))])),
        blank_layer("rect", &kv(&[("name", json!("Accent")), ("x", json!(700)), ("y", json!(1018)), ("w", json!(520)), ("h", json!(4)), ("anim", a("grow-x", 500, 250, "fade"))])),
        blank_layer("image", &kv(&[("name", json!("Logo")), ("x", json!(710)), ("y", json!(910)), ("w", json!(100)), ("h", json!(100)), ("field", json!("Logo")), ("anim", a("pop", 500, 300, "scale"))])),
        blank_layer("text", &kv(&[("name", json!("Caster 1")), ("x", json!(830)), ("y", json!(915)), ("w", json!(380)), ("h", json!(55)), ("size", json!(48)), ("field", json!("Caster 1")), ("anim", a("slide-left", 450, 420, "fade"))])),
        blank_layer("text", &kv(&[("name", json!("Handle")), ("x", json!(830)), ("y", json!(970)), ("w", json!(380)), ("h", json!(35)), ("size", json!(26)), ("field", json!("Handle")), ("anim", a("slide-left", 450, 520, "fade"))])),
    ]);
    solo
}

fn anims(c: &Value) -> HashMap<String, Value> {
    c["layers"].as_array().unwrap().iter().map(|l| (l["name"].as_str().unwrap().to_string(), l["anim"].clone())).collect()
}

#[test]
fn new_name_plate_starter_graphic() {
    let project = starter_project();
    let comp = comp_named(project["compositions"].as_array().unwrap(), "Name Plate Solo (New)");
    assert!(project["pack_new"].as_array().unwrap().contains(&json!("Name Plate Solo (New)")));
    assert_eq!(comp["animFrom"], "Name Plate Solo");
    let fields: HashSet<&str> = comp["layers"].as_array().unwrap().iter().filter_map(|l| l.get("field").and_then(Value::as_str).filter(|s| !s.is_empty())).collect();
    assert_eq!(fields, HashSet::from(["Caster 1", "Caster 1 handle", "Caster 1 logo"]));
    for l in comp["layers"].as_array().unwrap() {
        for key in ["src", "mask"] {
            if let Some(s) = l.get(key).and_then(Value::as_str).filter(|s| s.starts_with("assets/")) {
                assert!(root().join("starter").join(s).is_file(), "{}", s);
            }
        }
    }
}

#[test]
fn new_name_plate_animations_follow_the_old_plate() {
    let tmp = tempfile::tempdir().unwrap();
    let mut new = blank_comp("Name Plate Solo (New)");
    new["animFrom"] = json!("Name Plate Solo");
    new["layers"] = json!([
        blank_layer("image", &kv(&[("name", json!("Plate")), ("x", json!(847)), ("y", json!(899)), ("w", json!(360)), ("h", json!(130))])),
        blank_layer("image", &kv(&[("name", json!("Logo frame")), ("x", json!(715)), ("y", json!(897)), ("w", json!(134)), ("h", json!(134))])),
        blank_layer("text", &kv(&[("name", json!("Caster 1")), ("x", json!(862)), ("y", json!(931)), ("w", json!(340)), ("h", json!(53)), ("size", json!(43)), ("field", json!("Caster 1"))])),
        blank_layer("text", &kv(&[("name", json!("Caster 1 handle")), ("x", json!(862)), ("y", json!(977)), ("w", json!(340)), ("h", json!(34)), ("size", json!(28)), ("field", json!("Caster 1 handle"))])),
        blank_layer("rect", &kv(&[("name", json!("Line top")), ("x", json!(962)), ("y", json!(891)), ("w", json!(130)), ("h", json!(2))])),
        blank_layer("image", &kv(&[("name", json!("Logo")), ("x", json!(740)), ("y", json!(922)), ("w", json!(85)), ("h", json!(85)), ("field", json!("Caster 1 logo"))])),
    ]);
    let solo = plate_solo();
    let by = anims(&solo);
    let mut got = new.clone();
    assert_eq!(copy_animations(&mut got, &solo), 6);
    let an = anims(&got);
    assert_eq!(an["Plate"], by["Box"]);
    assert_eq!(an["Caster 1"], by["Caster 1"]);
    assert_eq!(an["Caster 1 handle"], by["Handle"]);
    assert_eq!(an["Logo"], by["Logo"]);
    assert_eq!(an["Logo frame"], by["Logo"]);
    assert_eq!(an["Line top"], by["Accent"]);
    // (a workspace with its own Name Plate Solo gets the new one animating like it)
    let starter = tmp.path().join("starter");
    std::fs::create_dir_all(&starter).unwrap();
    let mut new_cn = new.clone();
    new_cn["id"] = json!("cn");
    let mut other = blank_comp("Other");
    other["id"] = json!("co");
    std::fs::write(
        starter.join("project.json"),
        scc_core::pyjson::dumps(&json!({"compositions": [new_cn, other.clone()], "pack_new": [new["name"]],
                                        "pack_history": {"Name Plate Solo (New)": [pack::signature(&new)]}})),
    )
    .unwrap();
    let ws = Workspace::open(&tmp.path().join("ws"), Some(Path::new("")));
    let mut solo_cs = solo.clone();
    solo_cs["id"] = json!("cs");
    ws.with_mut(|d| {
        d["compositions"] = json!([solo_cs, other]);
        d["colours_linked"] = json!(true);
        d["team_bars_linked"] = json!(true);
    });
    let before = sorted_dump(&ws.comp("cs").unwrap());
    assert_eq!(pack::upgrade(&ws, Some(&starter)), vec!["Name Plate Solo (New)"]);
    let added = ws.with(|d| comp_named(d["compositions"].as_array().unwrap(), "Name Plate Solo (New)").clone());
    assert_eq!(anims(&added), an);
    assert_eq!(sorted_dump(&ws.comp("cs").unwrap()), before); // the old plate is as it was
    // (and by hand in the Composer: "Animations from…")
    let o = ws.add_comp(Some(new.clone()), None);
    assert_eq!(anims(&ws.copy_animations(o["id"].as_str().unwrap(), "cs").unwrap()), an);
    ws.close();
}

#[test]
fn new_name_plate_turned_lines_count_as_drawn_for_the_gap() {
    let mut comp = blank_comp("Name Plate Solo (New)");
    comp["layers"] = json!([
        blank_layer("rect", &kv(&[("name", json!("Box")), ("x", json!(715)), ("y", json!(899)), ("w", json!(492)), ("h", json!(130))])),
        // (a 65 px line turned upright: 2 px wide where it's drawn, at x 697-699)
        blank_layer("rect", &kv(&[("name", json!("Tick")), ("x", json!(665.5)), ("y", json!(962.5)), ("w", json!(65)), ("h", json!(2)), ("rotation", json!(90))])),
    ]);
    let duo = caster_version(&comp, 2, CASTER_GAP).unwrap();
    let ls = duo["layers"].as_array().unwrap();
    let boxes: Vec<&Value> = ls.iter().filter(|l| l["name"] == "Box").collect();
    let ticks: Vec<&Value> = ls.iter().filter(|l| l["name"] == "Tick").collect();
    assert_eq!(ticks[1]["x"].as_f64().unwrap() + 32.5 - 1.0 - (boxes[0]["x"].as_f64().unwrap() + 492.0), 20.0);
}

#[test]
fn stats_agent_pictures_in_installed_app() {
    // (the Python test runs a frozen copy of the package: here the web folder
    // is the resource folder's apps/gfxengine/web, wherever the app runs from)
    assert!(root().join("web").join("agents").join("Jett.png").is_file());
    assert_eq!(stats::agent_icon(&json!("Jett")), "agents/Jett.png");
    assert_eq!(stats::agent_icon(&json!("Nobody")), "");
}
