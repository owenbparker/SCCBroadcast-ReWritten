//! Runs an importer like tools/pyimport.py: `import <kind> <file> <outdir>`
//! (kind: psd, file, gt, fig) writes <outdir>/result.json and the assets.
use scc_gfximport::*;
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (kind, path, out) = (&a[1], Path::new(&a[2]), Path::new(&a[3]));
    std::fs::create_dir_all(out).unwrap();
    let ws = AssetFolder::new(out);
    let title = project::splitext(project::basename(&a[2])).0.to_string();
    let t = std::time::Instant::now();
    let res: Result<serde_json::Value> = match kind.as_str() {
        "psd" => psdimport::import_psd(path, &ws, &title).map(|(c, f)| serde_json::json!([c, f])),
        "gt" => gtimport::import_gtzip(path, &ws, &title).map(|(c, f)| serde_json::json!([c, f])),
        "fig" => figimport::import_fig(path, &ws, &title).map(|(c, f, n)| serde_json::json!([c, f, n])),
        "file" => docimport::import_file(path, &ws, project::basename(&a[2])).map(|r| r.to_json()),
        _ => panic!("kind"),
    };
    eprintln!("took {:.2}", t.elapsed().as_secs_f64());
    match res {
        Ok(v) => std::fs::write(out.join("result.json"), scc_core::pyjson::dumps_indent(&v, 1)).unwrap(),
        Err(e) => {
            eprintln!("ERROR {e:?}");
            std::fs::write(out.join("result.json"), serde_json::json!({"error": format!("{e:?}")}).to_string()).unwrap();
        }
    }
}
