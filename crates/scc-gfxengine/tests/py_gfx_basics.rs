//! Port of apps/gfxengine/tests/test_gfx.py: DataTests, FontTests, LiveTests.

use scc_gfxengine::live::Live;
use scc_gfxengine::project::{blank_comp, Workspace};
use scc_gfxengine::{config, data, fonts};
use serde_json::{json, Value};
use std::io::Write;

fn rows(v: &[&[&str]]) -> Vec<Vec<String>> {
    v.iter().map(|r| r.iter().map(|s| s.to_string()).collect()).collect()
}

#[test]
fn data_google_links() {
    let base = "https://docs.google.com/spreadsheets/d/ABC123/edit#gid=42";
    assert_eq!(data::gsheet_csv_url(base, "").unwrap(), "https://docs.google.com/spreadsheets/d/ABC123/export?format=csv&gid=42");
    assert!(data::gsheet_csv_url(base, "Scores 1").unwrap().contains("gviz/tq?tqx=out:csv&sheet=Scores%201"));
    let pubd = "https://docs.google.com/spreadsheets/d/e/2PACX-xyz/pubhtml?gid=7";
    assert_eq!(data::gsheet_csv_url(pubd, "").unwrap(), "https://docs.google.com/spreadsheets/d/e/2PACX-xyz/pub?output=csv&gid=7");
    assert!(data::gsheet_csv_url("https://example.com/nope", "").is_err());
}

#[test]
fn data_parsing_and_references() {
    let (r, _) = data::parse("x.csv", b"Team,Score\nSCC,3\nGMU,1\n", "").unwrap();
    assert_eq!(data::lookup(&r, "B2"), "3");
    assert_eq!(data::lookup(&r, "Score#2"), "1");
    assert_eq!(data::lookup(&r, "SCC"), "3");
    assert_eq!(data::lookup(&r, "Z9"), "");
    let (r, _) = data::parse("x.json", br#"[{"a": 1, "b": "x"}, {"a": 2}]"#, "").unwrap();
    assert_eq!(r, rows(&[&["a", "b"], &["1", "x"], &["2", ""]]));
    let (r, _) = data::parse("x.json", br#"{"Score": 4, "Team": "SCC"}"#, "").unwrap();
    assert_eq!(data::lookup(&r, "Team"), "SCC");
    let (r, _) = data::parse("x.txt", b"one\ntwo\n", "").unwrap();
    assert_eq!(data::lookup(&r, "A2"), "two");
    assert_eq!(data::col_letters(27), "AB");
    assert_eq!(data::col_index("AB"), 27);
}

/// A two-sheet workbook ("First": Team/Score, SCC/3.0; "Second": x), as openpyxl writes one.
fn workbook() -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default();
    let files: [(&str, &str); 6] = [
        ("[Content_Types].xml", r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#),
        ("_rels/.rels", r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#),
        ("xl/workbook.xml", r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="First" sheetId="1" r:id="rId1"/><sheet name="Second" sheetId="2" r:id="rId2"/></sheets></workbook>"#),
        ("xl/_rels/workbook.xml.rels", r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/></Relationships>"#),
        ("xl/worksheets/sheet1.xml", r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Team</t></is></c><c r="B1" t="inlineStr"><is><t>Score</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>SCC</t></is></c><c r="B2"><v>3</v></c></row></sheetData></worksheet>"#),
        ("xl/worksheets/sheet2.xml", r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>x</t></is></c></row></sheetData></worksheet>"#),
    ];
    for (n, t) in files {
        z.start_file(n, o).unwrap();
        z.write_all(t.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

#[test]
fn data_excel() {
    let wb = workbook();
    let (r, sheets) = data::parse("t.xlsx", &wb, "").unwrap();
    assert_eq!(r, rows(&[&["Team", "Score"], &["SCC", "3"]]));
    assert_eq!(sheets, vec!["First".to_string(), "Second".to_string()]);
    let (r, _) = data::parse("t.xlsx", &wb, "Second").unwrap();
    assert_eq!(r, rows(&[&["x"]]));
}

#[test]
fn font_names() {
    let web = config::resource_dir().join("web").join("fonts");
    let n = fonts::names(&web.join("Inter.ttf"));
    assert!(n["postscript"].as_str().unwrap().starts_with("Inter"), "{}", n);
    assert_eq!(n["family"], "Inter");
    assert_eq!(fonts::names(&web.join("Montserrat-700.woff2"))["postscript"], "Montserrat-700");
}

struct LiveSetup {
    _dir: tempfile::TempDir,
    ws: std::sync::Arc<Workspace>,
    a: String,
    b: String,
    live: Live,
}

fn live_setup() -> LiveSetup {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::open(dir.path(), None);
    let a = ws.add_comp(Some(blank_comp("A")), None)["id"].as_str().unwrap().to_string();
    let b = ws.add_comp(Some(blank_comp("B")), None)["id"].as_str().unwrap().to_string();
    let live = Live::new(ws.clone(), None);
    LiveSetup { _dir: dir, ws, a, b, live }
}

fn on(live: &Live, bus: &str) -> Vec<String> {
    live.get()[bus]["on"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
}

#[test]
fn live_preview_take_program() {
    let s = live_setup();
    let (live, a, b) = (&s.live, &s.a, &s.b);
    live.cue(b, true).unwrap();
    live.cue(a, true).unwrap();
    assert_eq!(on(live, "preview"), vec![a.clone(), b.clone()]);
    live.set_values(a, &json!({"Name": "Owen"}), "preview").unwrap();
    let t = live.take(Some(&json!("fade"))).unwrap();
    let state = live.get();
    assert_eq!(t["type"], "fade");
    assert_eq!(on(live, "program"), vec![a.clone(), b.clone()]);
    assert_eq!(state["program"]["values"][a], json!({"Name": "Owen"}));
    assert_eq!(state["take"]["seq"], 1);
    assert_eq!(on(live, "preview"), Vec::<String>::new());
    live.set_values(a, &json!({"Name": "Sam"}), "preview").unwrap();
    assert_eq!(live.get()["program"]["values"][a]["Name"], "Owen");
    live.send_values(a);
    assert_eq!(live.get()["program"]["values"][a]["Name"], "Sam");
    assert_eq!(live.get()["take"]["seq"], 1);
    live.program(b, false, "animate").unwrap();
    let state = live.get();
    assert_eq!(on(live, "program"), vec![a.clone()]);
    assert_eq!(state["take"]["comps"], json!([b]));
    live.take(Some(&json!("cut"))).unwrap();
    assert_eq!(on(live, "program"), vec![a.clone()]);
    live.clear("program", "animate");
    assert_eq!(on(live, "program"), Vec::<String>::new());
    assert!(matches!(live.take(Some(&json!("nope"))), Err(scc_gfxengine::error::Error::Key(_))));
    assert!(matches!(live.cue("nope", true), Err(scc_gfxengine::error::Error::Key(_))));
    live.cue(b, true).unwrap();
    let again = Live::new(s.ws.clone(), None);
    assert_eq!(on(&again, "preview"), vec![b.clone()]);
}

fn with_kind(c: Value, kind: &str) -> Value {
    let mut c = c;
    c["kind"] = json!(kind);
    c
}

#[test]
fn live_one_board_and_one_lower_third() {
    let s = live_setup();
    let (live, ws, a, b) = (&s.live, &s.ws, &s.a, &s.b);
    let id = |c: Value| c["id"].as_str().unwrap().to_string();
    let board2 = id(ws.add_comp(Some(with_kind(blank_comp("Board 2"), "board")), None));
    let lt1 = id(ws.add_comp(Some(with_kind(blank_comp("LT 1"), "lower third")), None));
    let lt2 = id(ws.add_comp(Some(with_kind(blank_comp("LT 2"), "lower third")), None));
    ws.put_comp(with_kind(ws.comp(a).unwrap(), "board")).unwrap();
    live.cue(a, true).unwrap();
    live.cue(&board2, true).unwrap();
    assert_eq!(on(live, "preview"), vec![board2.clone()]);
    live.cue(&lt1, true).unwrap();
    live.cue(b, true).unwrap();
    live.take(Some(&json!("cut"))).unwrap();
    let set = |v: Vec<String>| v.into_iter().collect::<std::collections::BTreeSet<_>>();
    assert_eq!(set(on(live, "program")), set(vec![board2.clone(), lt1.clone(), b.clone()]));
    live.cue(&lt2, true).unwrap();
    live.take(Some(&json!("cut"))).unwrap();
    assert_eq!(set(on(live, "program")), set(vec![board2.clone(), lt2.clone(), b.clone()]));
    live.cue(a, true).unwrap();
    live.program(a, true, "animate").unwrap();
    assert_eq!(set(on(live, "program")), set(vec![a.clone(), lt2.clone(), b.clone()]));
    assert_eq!(on(live, "preview"), Vec::<String>::new());
}

#[test]
fn live_delete_takes_it_off() {
    let s = live_setup();
    s.live.cue(&s.a, true).unwrap();
    s.live.take(Some(&json!("cut"))).unwrap();
    s.ws.delete_comp(&s.a);
    s.live.forget(&s.a);
    assert_eq!(on(&s.live, "program"), Vec::<String>::new());
}
