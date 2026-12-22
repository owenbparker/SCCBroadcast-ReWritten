//! The importers against the Python ones: fixtures imported by the Python
//! app (tests/fixtures/*.expected.json: its result, and each file it wrote
//! with its picture mode, size and RGBA pixels' sha256) must come out the
//! same field for field and pixel for pixel; plus the Python tests of
//! apps/gfxengine/tests/test_figimport.py and test_gfx.py's import tests.

use scc_gfximport::{docimport, figimport, AssetFolder, ImportError};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

/// Compares JSON field for field; ids (`.id`, `.group`) only have to map one to one.
fn cmp(a: &Value, b: &Value, path: &str, ids: &mut HashMap<String, String>, diffs: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let kx: Vec<&String> = x.keys().collect();
            let ky: Vec<&String> = y.keys().collect();
            if kx != ky {
                diffs.push(format!("{path}: keys {kx:?} != {ky:?}"));
            }
            for (k, v) in x {
                if let Some(w) = y.get(k) {
                    cmp(v, w, &format!("{path}.{k}"), ids, diffs);
                }
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                diffs.push(format!("{path}: len {} != {}", x.len(), y.len()));
            }
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                cmp(p, q, &format!("{path}[{i}]"), ids, diffs);
            }
        }
        (Value::String(x), Value::String(y)) if (path.ends_with(".id") || path.ends_with(".group")) && x.len() == y.len() => {
            let e = ids.entry(x.clone()).or_insert_with(|| y.clone());
            if e != y {
                diffs.push(format!("{path}: id {x} vs {y}"));
            }
        }
        _ => {
            // ints stay ints, floats floats, as Python wrote them
            let same = a == b && a.is_f64() == b.is_f64();
            if !same {
                diffs.push(format!("{path}: {a} != {b}"));
            }
        }
    }
}

fn pillow_mode(data: &[u8]) -> String {
    let dec = png::Decoder::new(std::io::Cursor::new(data));
    let r = dec.read_info().unwrap();
    let i = r.info();
    match (i.color_type, i.bit_depth) {
        (png::ColorType::Grayscale, png::BitDepth::Sixteen) => "I;16",
        (png::ColorType::Grayscale, png::BitDepth::One) => "1",
        (png::ColorType::Grayscale, _) => "L",
        (png::ColorType::GrayscaleAlpha, _) => "LA",
        (png::ColorType::Rgb, _) => "RGB",
        (png::ColorType::Rgba, _) => "RGBA",
        (png::ColorType::Indexed, _) => "P",
    }
    .to_string()
}

fn check_against_python(expected: &str, out: &Path, result: &Value) {
    let exp: Value = serde_json::from_str(&std::fs::read_to_string(fixture(expected)).unwrap()).unwrap();
    let mut diffs = vec![];
    cmp(&exp["result"], result, "$", &mut HashMap::new(), &mut diffs);
    let mut written = vec![];
    for e in walk(out) {
        let rel = e.strip_prefix(out).unwrap().to_string_lossy().replace('\\', "/");
        written.push(rel.clone());
        let Some(want) = exp["files"].get(&rel) else {
            diffs.push(format!("{rel}: not written by Python"));
            continue;
        };
        let data = std::fs::read(&e).unwrap();
        if rel.ends_with(".png") {
            let mode = pillow_mode(&data);
            if want["mode"] != mode.as_str() {
                diffs.push(format!("{rel}: mode {mode} != {}", want["mode"]));
            }
            if want["rgba"].is_string() {
                let im = scc_gfximport::pil::open_rgba(&data).unwrap();
                if want["size"] != serde_json::json!([im.w, im.h]) {
                    diffs.push(format!("{rel}: size {}x{} != {}", im.w, im.h, want["size"]));
                }
                let sha = format!("{:x}", Sha256::digest(&im.px));
                if want["rgba"] != sha.as_str() {
                    diffs.push(format!("{rel}: pixels differ"));
                }
            }
        } else if want["sha256"] != format!("{:x}", Sha256::digest(&data)).as_str() {
            diffs.push(format!("{rel}: bytes differ"));
        }
    }
    for k in exp["files"].as_object().unwrap().keys() {
        if !written.contains(k) {
            diffs.push(format!("{k}: written by Python only"));
        }
    }
    assert!(diffs.is_empty(), "{} differences:\n{}", diffs.len(), diffs.join("\n"));
}

fn walk(d: &Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(d) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}

#[test]
fn figma_file_as_python_makes_it() {
    // Pictures (fill, fit, tile, stretch, crop, rotated, flipped, faded, rounded,
    // elliptical), gradients, shadows, blur, outlines, vectors, a logo group, a
    // clipping frame, a gradient mask, wrapped text, loose layers, a missing picture.
    let tmp = tempfile::tempdir().unwrap();
    let ws = AssetFolder::new(tmp.path());
    let (comps, fonts, notes) = figimport::import_fig(&fixture("synth1.fig"), &ws, "synth1").unwrap();
    check_against_python("synth1.expected.json", tmp.path(), &serde_json::json!([comps, fonts, notes]));
}

#[test]
fn openraster_as_python_makes_it() {
    // Nested stacks, opacity, hidden, blend modes, an empty layer, a missing one,
    // a JPEG (skipped), palette / 1-bit / 16-bit / grey+alpha pictures kept in their modes.
    let tmp = tempfile::tempdir().unwrap();
    let ws = AssetFolder::new(tmp.path());
    let r = docimport::import_file(&fixture("test.ora"), &ws, "test.ora").unwrap();
    check_against_python("test.expected.json", tmp.path(), &r.to_json());
}

#[test]
fn figma_import() {
    // test_figimport.FigTests.test_import
    let tmp = tempfile::tempdir().unwrap();
    let ws = AssetFolder::new(tmp.path());
    let (comps, fonts, notes) = figimport::import_fig(&fixture("scc2027.fig"), &ws, "SCC 2027").unwrap();
    let names: Vec<&str> = comps.iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Scorebug", "Lower third"]);
    let by: HashMap<&str, &Value> = comps[0]["layers"].as_array().unwrap().iter().map(|l| (l["name"].as_str().unwrap(), l)).collect();
    assert_eq!(by["Scorebug background"]["visible"], false);
    let b = by["Rectangle 1"];
    assert_eq!((b["type"].as_str(), b["fill"].as_str()), (Some("rect"), Some("#1a334d")));
    assert_eq!((b["x"].as_f64(), b["y"].as_f64(), b["w"].as_f64(), b["h"].as_f64()), (Some(100.0), Some(900.0), Some(400.0), Some(80.0)));
    assert_eq!(b["field"], "");
    let t = by["TEAM NAME"];
    assert_eq!((t["type"].as_str(), t["text"].as_str(), t["font"].as_str()), (Some("text"), Some("SCC"), Some("Inter-Bold")));
    assert_eq!((t["size"].as_f64(), t["weight"].as_i64(), t["field"].as_str()), (Some(32.0), Some(700), Some("TEAM NAME")));
    // (outlined letters with no fill: just the outline, as wide as Figma's)
    let ol = by["OUTLINED"];
    assert_eq!((&ol["color"], &ol["outline"]), (&serde_json::json!("transparent"), &serde_json::json!({"width": 0.5, "color": "#ffffff"})));
    let dot = by["Ellipse 2"];
    assert_eq!((dot["type"].as_str(), dot["x"].as_f64(), dot["w"].as_f64()), (Some("image"), Some(600.0), Some(50.0)));
    assert!(dot["src"].as_str().unwrap().ends_with(".svg"));
    let logo = by["Team logo"];
    let src = logo["src"].as_str().unwrap();
    assert!(src.ends_with(".png") && tmp.path().join(src).is_file());
    assert_eq!(logo["field"], "Team logo");
    let im = scc_gfximport::pil::open_rgba(&std::fs::read(tmp.path().join(src)).unwrap()).unwrap();
    assert_eq!(im.px[3], 0); // rounded corner cut
    let cut = by["Rectangle 3"];
    let mask = std::fs::read_to_string(tmp.path().join(cut["mask"].as_str().unwrap())).unwrap();
    assert!(mask.contains("<mask"));
    assert!(!by.contains_key("Mask"));
    assert!(by["Rectangle 5"].get("group").is_some());
    assert_eq!(by["Rectangle 5"]["group"], by["SCORE"]["group"]);
    assert_eq!(by["SCORE"]["groupName"], "Score box");
    assert!(cut.get("group").is_none());
    assert!(b.get("group").is_none());
    let lower = &comps[1]["layers"][0];
    assert_eq!((lower["x"].as_f64(), lower["y"].as_f64(), lower["w"].as_f64(), lower["h"].as_f64()), (Some(560.0), Some(440.0), Some(800.0), Some(200.0)));
    assert_eq!(lower["fill"], "#00000080");
    assert_eq!(fonts, ["Inter-Bold"]);
    assert!(notes.iter().any(|n| n.contains("background")));
}

#[test]
fn not_a_figma_file() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("upload");
    std::fs::write(&p, b"nope").unwrap();
    let ws = AssetFolder::new(&tmp.path().join("ws"));
    match docimport::import_file(&p, &ws, "x.fig") {
        Err(ImportError::Value(m)) => assert!(m.contains("Figma"), "{m}"),
        other => panic!("{other:?}"),
    }
    std::fs::write(&p, b"fig-kiwi\x0f\x00\x00\x00\x05\x00\x00\x00abcde").unwrap();
    assert_eq!(figimport::import_fig(&p, &ws, "x").unwrap_err(), ImportError::Value("That Figma file is damaged".into()));
}

#[test]
fn import_button() {
    // test_gfx.PsdTests.test_import_button (OpenRaster, a picture, Affinity)
    use std::io::Write;
    let tmp = tempfile::tempdir().unwrap();
    let ws = AssetFolder::new(&tmp.path().join("ws"));
    let ora = tmp.path().join("up-Lower.ora");
    {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&ora).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        z.start_file("mimetype", o).unwrap();
        z.write_all(b"image/openraster").unwrap();
        z.start_file("stack.xml", o).unwrap();
        z.write_all(br#"<image w="1920" h="1080"><stack><layer name="Bar" src="data/bar.png" x="50" y="700" opacity="0.5"/><stack name="G" x="10" y="0"><layer name="Back" src="data/back.png" x="0" y="0"/></stack></stack></image>"#).unwrap();
        for (n, w, h, c) in [("bar", 400, 80, [255u8, 0, 0, 255]), ("back", 1920, 1080, [0, 0, 40, 255])] {
            z.start_file(format!("data/{n}.png"), o).unwrap();
            let px: Vec<u8> = (0..w * h).flat_map(|_| c).collect();
            z.write_all(&scc_gfximport::png_out::encode_rgba(w, h, &px)).unwrap();
        }
        z.finish().unwrap();
    }
    let r = docimport::import_file(&ora, &ws, "Lower.ora").unwrap();
    let layers = r.comps()[0]["layers"].as_array().unwrap().clone();
    let names: Vec<&str> = layers.iter().map(|l| l["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Back", "Bar"]);
    assert_eq!((layers[0]["x"].as_i64(), layers[1]["x"].as_i64(), layers[1]["y"].as_i64(), layers[1]["opacity"].as_f64()), (Some(10), Some(50), Some(700), Some(0.5)));
    assert!(tmp.path().join("ws").join(layers[1]["src"].as_str().unwrap()).is_file());

    let logo = tmp.path().join("up-Logo.png");
    let px: Vec<u8> = (0..400 * 200).flat_map(|_| [1u8, 2, 3, 255]).collect();
    std::fs::write(&logo, scc_gfximport::png_out::encode_rgba(400, 200, &px)).unwrap();
    let r = docimport::import_file(&logo, &ws, "Logo.png").unwrap();
    let l = &r.comps()[0]["layers"][0];
    assert_eq!((l["x"].as_i64(), l["y"].as_i64(), l["w"].as_i64(), l["h"].as_i64()), (Some(760), Some(440), Some(400), Some(200)));
    assert!(tmp.path().join("ws").join(l["src"].as_str().unwrap()).is_file());
    assert!(!logo.exists());

    let aff = tmp.path().join("x.afdesign");
    std::fs::write(&aff, b"\x00\xffKA").unwrap();
    match docimport::import_file(&aff, &ws, "Scorebug.afdesign") {
        Err(ImportError::Value(m)) => assert!(m.contains("Preserve Editability")),
        other => panic!("{other:?}"),
    }
}
