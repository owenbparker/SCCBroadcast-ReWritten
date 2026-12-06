//! Rough timing of the matching kernel alone (no Python):
//! cargo run --release -p scc-vision --example ncc_timing
use std::time::Instant;

fn main() {
    let (a, s, slack) = (30usize, 40usize, 3i64);
    let (hh, ww) = (46usize, 46usize);
    let n = s * s;
    let mut seed = 7u64;
    let mut rnd = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((seed >> 33) % 256) as f64
    };
    let rgb: Vec<f64> = (0..a * n * 3).map(|_| rnd()).collect();
    let mask: Vec<f64> = (0..a * n).map(|i| if i % 7 == 0 { 0.0 } else { 1.0 }).collect();
    let bank = scc_vision::templates(&rgb, &mask, a, n).unwrap();
    let img: Vec<u8> = (0..hh * ww * 3).map(|_| rnd() as u8).collect();
    let origins: Vec<(i64, i64)> = (-slack..=slack).flat_map(|y| (-slack..=slack).map(move |x| (y, x))).collect();
    let reps = 300;
    let t = Instant::now();
    let mut wins = scc_vision::Prepared::default();
    for _ in 0..reps {
        scc_vision::windows_from_image_into(&mut wins, &img, hh, ww, 3, &origins, s, s).unwrap();
    }
    let build = t.elapsed().as_secs_f64() * 1000.0 / reps as f64;
    let t = Instant::now();
    for _ in 0..reps {
        scc_vision::ncc_many(&bank.as_bank(), &wins.as_windows()).unwrap();
    }
    let ncc = t.elapsed().as_secs_f64() * 1000.0 / reps as f64;
    let fma = (a * origins.len() * n * 8) as f64;
    println!(
        "{a} templates x {} windows of {s}x{s}: build windows {build:.3} ms, ncc_many {ncc:.3} ms ({:.1} GFMA/s), threads {}",
        origins.len(),
        fma / ncc / 1e6,
        scc_vision::ncc::threads()
    );
}
