//! `pilcheck <picture> <out.png> [w h]`: opens a picture as Pillow's
//! `Image.open(..).convert("RGBA")` would (and fits it to w x h with
//! ImageOps.fit / LANCZOS), for comparing with Pillow.
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let data = std::fs::read(&a[1]).unwrap();
    let mut img = scc_gfximport::pil::open_rgba(&data).unwrap();
    if a.len() > 4 {
        img = img.fit(a[3].parse().unwrap(), a[4].parse().unwrap()).unwrap();
    }
    std::fs::write(&a[2], img.png()).unwrap();
}
