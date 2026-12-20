//! `design_import <huds dir> <file>`: a new HUD in <huds dir> with the design
//! imported into it (designimport::import_design), the result written to
//! <huds dir>/result.json: what tools/builder_import_parity.py compares with
//! the Python's.
use scc_hudbuilder::{designimport, store::Store};
use serde_json::json;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = std::path::Path::new(&a[1]);
    let store = Store::new(dir);
    let hud = store.create(&json!("Import"), "other", Some(&json!({"layers": [], "vars": []}))).unwrap();
    let id = hud["id"].as_str().unwrap().to_string();
    let blob = std::fs::read(&a[2]).unwrap();
    let name = std::path::Path::new(&a[2]).file_name().unwrap().to_string_lossy().into_owned();
    let t = std::time::Instant::now();
    let out = match designimport::import_design(&store, &id, &name, &blob) {
        Ok(r) => json!({"hud": id, "result": r, "assets": store.assets(&id).unwrap()}),
        Err(e) => json!({"hud": id, "error": e.to_string()}),
    };
    eprintln!("took {:.2}s", t.elapsed().as_secs_f64());
    std::fs::write(dir.join("result.json"), scc_core::pyjson::dumps_indent(&out, 1)).unwrap();
}
