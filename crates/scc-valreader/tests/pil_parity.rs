//! Pillow parity of the resize: vectors written by tools/pil_vectors.py
//! (VALREADER_PIL_VECTORS=dir); skipped when not there.
use scc_valreader::pil::{Filter, Image, Mode};

#[test]
fn resize_same_bytes_as_pillow() {
    let Ok(dir) = std::env::var("VALREADER_PIL_VECTORS") else { return };
    let dir = std::path::Path::new(&dir);
    let cases: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("cases.json")).unwrap()).unwrap();
    let mut bad = vec![];
    for c in cases.as_array().unwrap() {
        let name = c["name"].as_str().unwrap();
        let mode = match c["mode"].as_str().unwrap() { "L" => Mode::L, "RGB" => Mode::RGB, _ => Mode::RGBA };
        let f = match c["filter"].as_str().unwrap() { "box" => Filter::Box, "bilinear" => Filter::Bilinear, "bicubic" => Filter::Bicubic, _ => Filter::Lanczos };
        let g = |k: &str| c[k].as_u64().unwrap() as usize;
        let img = Image::from_raw(mode, g("w"), g("h"), std::fs::read(dir.join(format!("{name}.in"))).unwrap());
        let want = std::fs::read(dir.join(format!("{name}.out"))).unwrap();
        let got = img.resize(g("ow"), g("oh"), f);
        if got.data != want { bad.push(format!("{c}")); }
    }
    assert!(bad.is_empty(), "{} differ: {:?}", bad.len(), &bad[..bad.len().min(5)]);
}
