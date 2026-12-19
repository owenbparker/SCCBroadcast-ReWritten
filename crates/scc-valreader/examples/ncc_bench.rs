//! Times the agent select bust matching's NCC (one find_card's full-scale step).
fn main() {
    let (a, n, o) = (28usize, 220 * 118, 81usize);
    let rgb: Vec<f64> = (0..a * n * 3).map(|i| ((i * 7919) % 255) as f64).collect();
    let mask: Vec<f64> = (0..a * n).map(|i| ((i * 31) % 3 != 0) as u8 as f64).collect();
    let bank = scc_vision::templates(&rgb, &mask, a, n).unwrap();
    let img: Vec<u8> = (0..(118 + 8) * (220 + 8) * 3).map(|i| ((i * 13) % 251) as u8).collect();
    let mut origins = vec![];
    for y in 0..9 {
        for x in 0..9 {
            origins.push((y, x));
        }
    }
    let t = std::time::Instant::now();
    let win = scc_vision::windows_from_image(&img, 118 + 8, 220 + 8, 3, &origins, 118, 220).unwrap();
    let tw = t.elapsed();
    let t = std::time::Instant::now();
    let reps = 5;
    for _ in 0..reps {
        let _ = scc_vision::ncc_many(&bank.as_bank(), &win.as_windows()).unwrap();
    }
    let el = t.elapsed().as_secs_f64() / reps as f64;
    let flops = (a * o * n * 2 * 8) as f64;
    println!("windows {:.1} ms; ncc_many {:.1} ms ({:.2} GFlop/s)", tw.as_secs_f64() * 1000.0, el * 1000.0, flops / el / 1e9);
}
