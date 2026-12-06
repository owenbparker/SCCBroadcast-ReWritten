//! Normalised cross-correlation of many windows against many templates.
//!
//! A port of `reader.templates`, `reader.windows` and `reader.ncc_many` from
//! the Python VALORANT reader (`apps/valhud/valhud/reader.py` in
//! SCCBroadcastEngine). The numbers are the same as the numpy version (the
//! same sums, in double precision; only the order of additions differs, so
//! results agree to ~1e-12), but the work is one fused pass over the pixels
//! per (template, window) pair instead of six matrix products, and it runs
//! without Python's GIL.
//!
//! Layout (all row-major, `f64`):
//! - a template bank holds `count` templates of `n` pixels: `mask` (count, n),
//!   `tflat` (count, 3n) = rgb * mask, `tsum` (count, n) = per-pixel sum of
//!   the three masked channels, `tsq` (count, n) = per-pixel sum of their
//!   squares;
//! - a window set holds `count` windows of `n` pixels: `flat` (count, 3n)
//!   (0 where the window is outside the picture), `inside` (count, n),
//!   `wsum` (count, n), `wsq` (count, n).

use rayon::prelude::*;
use std::sync::OnceLock;

/// Borrowed template bank (what `reader.templates()` returns).
#[derive(Clone, Copy, Debug)]
pub struct Bank<'a> {
    pub count: usize,
    pub n: usize,
    pub mask: &'a [f64],
    pub tflat: &'a [f64],
    pub tsum: &'a [f64],
    pub tsq: &'a [f64],
}

/// Borrowed window set (what `reader.windows()` returns).
#[derive(Clone, Copy, Debug)]
pub struct Windows<'a> {
    pub count: usize,
    pub n: usize,
    pub flat: &'a [f64],
    pub inside: &'a [f64],
    pub wsum: &'a [f64],
    pub wsq: &'a [f64],
}

/// Owned counterpart of [`Bank`] / [`Windows`]: four row-major arrays.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prepared {
    pub count: usize,
    pub n: usize,
    /// (count, n): template mask or window "inside".
    pub weight: Vec<f64>,
    /// (count, 3n): the (masked) pixel values.
    pub flat: Vec<f64>,
    /// (count, n): per-pixel channel sum.
    pub sum: Vec<f64>,
    /// (count, n): per-pixel sum of squared channels.
    pub sq: Vec<f64>,
}

impl Prepared {
    pub fn as_bank(&self) -> Bank<'_> {
        Bank { count: self.count, n: self.n, mask: &self.weight, tflat: &self.flat, tsum: &self.sum, tsq: &self.sq }
    }

    pub fn as_windows(&self) -> Windows<'_> {
        Windows { count: self.count, n: self.n, flat: &self.flat, inside: &self.weight, wsum: &self.sum, wsq: &self.sq }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShapeError {
    Mismatch(&'static str, usize, usize),
}

impl std::fmt::Display for ShapeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ShapeError::Mismatch(what, want, got) => write!(f, "{what}: expected {want} values, got {got}"),
        }
    }
}

impl std::error::Error for ShapeError {}

fn check(what: &'static str, want: usize, got: usize) -> Result<(), ShapeError> {
    if want == got {
        Ok(())
    } else {
        Err(ShapeError::Mismatch(what, want, got))
    }
}

impl Bank<'_> {
    pub fn validate(&self) -> Result<(), ShapeError> {
        check("bank mask", self.count * self.n, self.mask.len())?;
        check("bank rgb", self.count * self.n * 3, self.tflat.len())?;
        check("bank sum", self.count * self.n, self.tsum.len())?;
        check("bank squares", self.count * self.n, self.tsq.len())
    }
}

impl Windows<'_> {
    pub fn validate(&self) -> Result<(), ShapeError> {
        check("window inside", self.count * self.n, self.inside.len())?;
        check("window rgb", self.count * self.n * 3, self.flat.len())?;
        check("window sum", self.count * self.n, self.wsum.len())?;
        check("window squares", self.count * self.n, self.wsq.len())
    }
}

/// `reader.templates(rgb, mask)`: rgb is (count, n, 3), mask (count, n).
pub fn templates(rgb: &[f64], mask: &[f64], count: usize, n: usize) -> Result<Prepared, ShapeError> {
    check("templates rgb", count * n * 3, rgb.len())?;
    check("templates mask", count * n, mask.len())?;
    let mut flat = vec![0.0; count * n * 3];
    let mut sum = vec![0.0; count * n];
    let mut sq = vec![0.0; count * n];
    for i in 0..count * n {
        let m = mask[i];
        let (r, g, b) = (rgb[3 * i] * m, rgb[3 * i + 1] * m, rgb[3 * i + 2] * m);
        flat[3 * i] = r;
        flat[3 * i + 1] = g;
        flat[3 * i + 2] = b;
        sum[i] = r + g + b;
        sq[i] = r * r + g * g + b * b;
    }
    Ok(Prepared { count, n, weight: mask.to_vec(), flat, sum, sq })
}

/// Per-pixel channel sums and sums of squares of packed RGB values
/// (`reader.windows`' third and fourth arrays).
pub fn pixel_sums(rgb: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let n = rgb.len() / 3;
    let mut sum = vec![0.0; n];
    let mut sq = vec![0.0; n];
    for (i, p) in rgb.chunks_exact(3).enumerate() {
        let (r, g, b) = (p[0], p[1], p[2]);
        sum[i] = r + g + b;
        sq[i] = r * r + g * g + b * b;
    }
    (sum, sq)
}

/// `reader.windows(win, inside)`: win is (count, n, 3) (0 outside the
/// picture), inside (count, n).
pub fn windows(win: &[f64], inside: &[f64], count: usize, n: usize) -> Result<Prepared, ShapeError> {
    check("windows rgb", count * n * 3, win.len())?;
    check("windows inside", count * n, inside.len())?;
    let (sum, sq) = pixel_sums(win);
    Ok(Prepared { count, n, weight: inside.to_vec(), flat: win.to_vec(), sum, sq })
}

/// Windows of size (h, w) cut straight out of an image (no Python-side
/// sliding_window_view copy): `image` is (height, width, channels) row-major,
/// channels 1 (grey, repeated to RGB) or >= 3 (the first three are used).
/// Each origin (y, x) is the window's top-left and may hang off the image:
/// pixels off the image are 0 and not "inside", exactly like the padded
/// windows `reader._identify_agent` builds.
#[allow(clippy::too_many_arguments)]
pub fn windows_from_image<T: Copy + Into<f64> + Sync>(
    image: &[T],
    height: usize,
    width: usize,
    channels: usize,
    origins: &[(i64, i64)],
    h: usize,
    w: usize,
) -> Result<Prepared, ShapeError> {
    let mut out = Prepared::default();
    windows_from_image_into(&mut out, image, height, width, channels, origins, h, w)?;
    Ok(out)
}

fn refill(v: &mut Vec<f64>, len: usize) {
    v.clear();
    v.resize(len, 0.0);
}

/// [`windows_from_image`] into `out`, reusing its buffers (no fresh
/// multi-megabyte allocations, and their page faults, on every call).
#[allow(clippy::too_many_arguments)]
pub fn windows_from_image_into<T: Copy + Into<f64> + Sync>(
    out: &mut Prepared,
    image: &[T],
    height: usize,
    width: usize,
    channels: usize,
    origins: &[(i64, i64)],
    h: usize,
    w: usize,
) -> Result<(), ShapeError> {
    check("image", height * width * channels, image.len())?;
    if channels != 1 && channels < 3 {
        return Err(ShapeError::Mismatch("image channels (1 or >= 3)", 3, channels));
    }
    let n = h * w;
    let count = origins.len();
    // The picture once as RGB / per-pixel sum / sum of squares (f64), then
    // each window's rows are slices of those.
    let px = height * width;
    let mut rgb = vec![0.0f64; px * 3];
    for i in 0..px {
        let s = i * channels;
        let (r, g, b) = if channels == 1 {
            let v: f64 = image[s].into();
            (v, v, v)
        } else {
            (image[s].into(), image[s + 1].into(), image[s + 2].into())
        };
        rgb[3 * i] = r;
        rgb[3 * i + 1] = g;
        rgb[3 * i + 2] = b;
    }
    let (sum, sq) = pixel_sums(&rgb);
    out.count = count;
    out.n = n;
    refill(&mut out.weight, count * n);
    refill(&mut out.flat, count * n * 3);
    refill(&mut out.sum, count * n);
    refill(&mut out.sq, count * n);
    for (o, &(oy, ox)) in origins.iter().enumerate() {
        // the columns of the window that are on the picture
        let x0 = (-ox).clamp(0, w as i64) as usize;
        let x1 = (width as i64 - ox).clamp(0, w as i64) as usize;
        if x0 >= x1 {
            continue;
        }
        for yy in 0..h {
            let y = oy + yy as i64;
            if y < 0 || y >= height as i64 {
                continue;
            }
            let src = y as usize * width + (ox + x0 as i64) as usize;
            let dst = o * n + yy * w + x0;
            let len = x1 - x0;
            out.weight[dst..dst + len].fill(1.0);
            out.flat[3 * dst..3 * (dst + len)].copy_from_slice(&rgb[3 * src..3 * (src + len)]);
            out.sum[dst..dst + len].copy_from_slice(&sum[src..src + len]);
            out.sq[dst..dst + len].copy_from_slice(&sq[src..src + len]);
        }
    }
    Ok(())
}

/// The score from the sums, exactly as reader.ncc_many works it out.
#[inline]
fn score(count: f64, sa: f64, saa: f64, sb: f64, sbb: f64, sab: f64) -> f64 {
    let n = 3.0 * count;
    let safe = n.max(1.0);
    let va = saa - sa * sa / safe;
    let vb = sbb - sb * sb / safe;
    let cov = sab - sa * sb / safe;
    let d = (va.max(0.0) * vb.max(0.0)).sqrt();
    let ok = n > 0.0 && va > 1e-9 * saa.max(1.0) && vb > 1e-9 * sbb.max(1.0);
    if ok {
        cov / d
    } else {
        0.0
    }
}

/// c (m x o, row-major) = a (m x k, row-major) . b^T, b (o x k, row-major).
fn gemm_nt(a: &[f64], b: &[f64], c: &mut [f64], m: usize, k: usize, o: usize) {
    debug_assert!(a.len() >= m * k && b.len() >= o * k && c.len() >= m * o);
    if m == 0 || o == 0 {
        return;
    }
    if k == 0 {
        c[..m * o].fill(0.0);
        return;
    }
    // SAFETY: the slices hold m*k, o*k and m*o values (checked by callers'
    // shape validation), and the strides below stay inside them.
    unsafe {
        matrixmultiply::dgemm(
            m,
            k,
            o,
            1.0,
            a.as_ptr(),
            k as isize,
            1,
            b.as_ptr(),
            1,
            k as isize,
            0.0,
            c.as_mut_ptr(),
            o as isize,
            1,
        );
    }
}

/// Rows `rows` of the result (templates rows.start..rows.end), written into
/// scores / counts (rows.len() x O).
fn block(bank: &Bank, win: &Windows, rows: std::ops::Range<usize>, scores: &mut [f64], counts: &mut [f64]) {
    let (n, o) = (bank.n, win.count);
    let m = rows.len();
    let span = |w: usize| rows.start * w..rows.end * w;
    let mask = &bank.mask[span(n)];
    let tsum = &bank.tsum[span(n)];
    let tsq = &bank.tsq[span(n)];
    let tflat = &bank.tflat[span(3 * n)];
    let mut sa = vec![0.0; m * o];
    let mut saa = vec![0.0; m * o];
    let mut sb = vec![0.0; m * o];
    let mut sbb = vec![0.0; m * o];
    let mut sab = vec![0.0; m * o];
    gemm_nt(mask, win.inside, counts, m, n, o); // pixels compared
    gemm_nt(mask, win.wsum, &mut sa, m, n, o); // the windows' side
    gemm_nt(mask, win.wsq, &mut saa, m, n, o);
    gemm_nt(tsum, win.inside, &mut sb, m, n, o); // the templates' side
    gemm_nt(tsq, win.inside, &mut sbb, m, n, o);
    gemm_nt(tflat, win.flat, &mut sab, m, 3 * n, o);
    for i in 0..m * o {
        scores[i] = score(counts[i], sa[i], saa[i], sb[i], sbb[i], sab[i]);
    }
}

fn pool() -> &'static rayon::ThreadPool {
    static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let want = threads();
        rayon::ThreadPoolBuilder::new()
            .num_threads(want)
            .thread_name(|i| format!("scc-native-{i}"))
            .build()
            .expect("thread pool")
    })
}

/// Threads a big call is split over: SCC_NATIVE_THREADS, else 1. (More
/// threads barely help at the reader's sizes, ~1 ms a call, and would take
/// CPU from the engine's other work.)
pub fn threads() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| {
        let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
        std::env::var("SCC_NATIVE_THREADS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(1)
            .clamp(1, cpus.max(1))
    })
}

/// Below this many multiply-adds a call runs on the calling thread (handing
/// work to other threads costs more than it saves).
const PARALLEL_WORK: usize = 1 << 23;

/// `reader.ncc_many`: ((A, O) scores, (A, O) pixels compared), row-major,
/// A = templates, O = windows. The same six matrix products as numpy (so
/// the same sums to rounding), then the same per-pair arithmetic.
pub fn ncc_many(bank: &Bank, win: &Windows) -> Result<(Vec<f64>, Vec<f64>), ShapeError> {
    bank.validate()?;
    win.validate()?;
    check("pixels per window (templates vs windows)", bank.n, win.n)?;
    let (a, o) = (bank.count, win.count);
    let mut scores = vec![0.0; a * o];
    let mut counts = vec![0.0; a * o];
    if a == 0 || o == 0 {
        return Ok((scores, counts));
    }
    let work = a * o * bank.n * 8;
    let parts = threads().min(a);
    if work < PARALLEL_WORK || parts <= 1 {
        block(bank, win, 0..a, &mut scores, &mut counts);
    } else {
        let per = a.div_ceil(parts);
        pool().install(|| {
            scores.par_chunks_mut(per * o).zip(counts.par_chunks_mut(per * o)).enumerate().for_each(|(i, (sr, cr))| {
                let rows = i * per..((i + 1) * per).min(a);
                block(bank, win, rows, sr, cr)
            });
        });
    }
    Ok((scores, counts))
}

/// `reader._ncc(a, b)`: plain NCC of two equal-length vectors (mean-centred).
pub fn ncc(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }
    let ma = a[..n].iter().sum::<f64>() / n as f64;
    let mb = b[..n].iter().sum::<f64>() / n as f64;
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for i in 0..n {
        let (x, y) = (a[i] - ma, b[i] - mb);
        ab += x * y;
        aa += x * x;
        bb += y * y;
    }
    let d = (aa * bb).sqrt();
    if d != 0.0 {
        ab / d
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny deterministic generator (no dev-dependencies).
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    #[test]
    fn many_is_pairwise_ncc() {
        // reader's test_ncc_many_is_ncc, in Rust.
        let mut r = Lcg(4);
        let (o, a, n) = (6, 3, 50);
        let inside: Vec<f64> = (0..o * n).map(|_| if r.next() > 0.2 { 1.0 } else { 0.0 }).collect();
        let mut win: Vec<f64> = (0..o * n * 3).map(|_| (r.next() * 255.0).floor()).collect();
        for i in 0..o * n {
            for c in 0..3 {
                win[3 * i + c] *= inside[i];
            }
        }
        let rgb: Vec<f64> = (0..a * n * 3).map(|_| (r.next() * 255.0).floor()).collect();
        let mask: Vec<f64> = (0..a * n).map(|_| if r.next() > 0.3 { 1.0 } else { 0.0 }).collect();
        let bank = templates(&rgb, &mask, a, n).unwrap();
        let wins = windows(&win, &inside, o, n).unwrap();
        let (got, count) = ncc_many(&bank.as_bank(), &wins.as_windows()).unwrap();
        for t in 0..a {
            for w in 0..o {
                let (mut x, mut y) = (vec![], vec![]);
                for i in 0..n {
                    if mask[t * n + i] * inside[w * n + i] > 0.0 {
                        x.extend_from_slice(&win[(w * n + i) * 3..(w * n + i) * 3 + 3]);
                        y.extend_from_slice(&rgb[(t * n + i) * 3..(t * n + i) * 3 + 3]);
                    }
                }
                let want = ncc(&x, &y);
                assert!((got[t * o + w] - want).abs() < 1e-9, "{t} {w}: {} vs {want}", got[t * o + w]);
                assert_eq!(count[t * o + w], (x.len() / 3) as f64);
            }
        }
    }

    #[test]
    fn flat_window_scores_zero() {
        let n = 20;
        let mut r = Lcg(1);
        let rgb: Vec<f64> = (0..n * 3).map(|_| r.next() * 255.0).collect();
        let bank = templates(&rgb, &vec![1.0; n], 1, n).unwrap();
        let wins = windows(&vec![7.0; n * 3], &vec![1.0; n], 1, n).unwrap();
        let (got, _) = ncc_many(&bank.as_bank(), &wins.as_windows()).unwrap();
        assert_eq!(got[0], 0.0);
    }

    #[test]
    fn identical_is_one_and_parallel_path_agrees() {
        let (a, o, n) = (40, 49, 1600); // big enough for the thread pool
        let mut r = Lcg(9);
        let rgb: Vec<f64> = (0..a * n * 3).map(|_| (r.next() * 255.0).floor()).collect();
        let bank = templates(&rgb, &vec![1.0; a * n], a, n).unwrap();
        let wins = windows(&rgb[..o.min(a) * n * 3], &vec![1.0; o.min(a) * n], o.min(a), n).unwrap();
        let (got, _) = ncc_many(&bank.as_bank(), &wins.as_windows()).unwrap();
        let oc = o.min(a);
        for t in 0..oc {
            assert!((got[t * oc + t] - 1.0).abs() < 1e-12);
        }
        // the same rows one at a time (other path)
        for t in [0usize, 7, 39] {
            let one = Bank {
                count: 1,
                n,
                mask: &bank.weight[t * n..(t + 1) * n],
                tflat: &bank.flat[t * 3 * n..(t + 1) * 3 * n],
                tsum: &bank.sum[t * n..(t + 1) * n],
                tsq: &bank.sq[t * n..(t + 1) * n],
            };
            let (row, _) = ncc_many(&one, &wins.as_windows()).unwrap();
            assert_eq!(&row[..], &got[t * oc..(t + 1) * oc]);
        }
    }

    #[test]
    fn windows_from_image_pads_with_nothing() {
        // 2x2 grey image, a 2x2 window starting at (-1, -1): only its
        // bottom-right pixel is on the image.
        let img: Vec<u8> = vec![10, 20, 30, 40];
        let w = windows_from_image(&img, 2, 2, 1, &[(-1, -1), (0, 0)], 2, 2).unwrap();
        assert_eq!(w.weight, vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0]);
        assert_eq!(&w.flat[9..12], &[10.0, 10.0, 10.0]);
        assert_eq!(&w.flat[12..], &[10.0, 10.0, 10.0, 20.0, 20.0, 20.0, 30.0, 30.0, 30.0, 40.0, 40.0, 40.0]);
        assert_eq!(w.sum[3], 30.0);
        assert_eq!(w.sq[3], 300.0);
    }

    #[test]
    fn shape_errors() {
        let bank = templates(&[0.0; 6], &[1.0; 2], 1, 2).unwrap();
        let wins = windows(&[0.0; 9], &[1.0; 3], 1, 3).unwrap();
        assert!(ncc_many(&bank.as_bank(), &wins.as_windows()).is_err());
        assert!(templates(&[0.0; 5], &[1.0; 2], 1, 2).is_err());
    }
}
