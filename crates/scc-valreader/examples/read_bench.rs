//! Times read_frame (no text recognition) on fixture frames, for profiling:
//!     cargo run --release -p scc-valreader --example read_bench -- FRAME... [-n N]
use scc_valreader::pil::{Image, Mode};
use scc_valreader::reader::{self, Agents, Frame};

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut n = 5;
    if let Some(i) = args.iter().position(|a| a == "-n") {
        n = args[i + 1].parse().unwrap();
        args.drain(i..i + 2);
    }
    for path in &args {
        let img = Image::open(std::path::Path::new(path)).unwrap().convert(Mode::RGB);
        let mut best = f64::INFINITY;
        for _ in 0..n {
            reader::reset_timeout_ocr();
            let t = std::time::Instant::now();
            let _ = reader::read_frame(&Frame::new(img.clone()), None, &Agents::new(), None).unwrap();
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        println!("{best:7.2} ms  {path}");
    }
}
