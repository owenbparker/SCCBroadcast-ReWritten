//! Port of psd-tools' composite/scanline.py (exact-coverage rasterization
//! of filled paths, even-odd) and the vector-mask drawing of
//! composite/vector.py (`draw_vector_mask`), in the same float64 steps so the
//! coverage comes out the same.

use super::VectorMask;

const BAND_CELLS: usize = 1 << 22;
const BAND_PIECES: usize = 1 << 19;
const FLATNESS: f64 = 0.002;
const MAX_STEPS: f64 = 1000.0;
const RESIDUE: f64 = 1e-9;

type P = (f64, f64);

/// `_cuts(c0, c1, lo, hi)` for one segment: (first, last, count).
fn cuts(c0: f64, c1: f64, lo: f64, hi: f64) -> (f64, f64, i64) {
    let first = c0.min(c1).ceil().max(lo);
    let last = c0.max(c1).floor().min(hi);
    let mut count = (last - first + 1.0).max(0.0) as i64;
    if c0 == c1 {
        count = 0;
    }
    (first, last, count)
}

/// `_split`: every segment cut where coordinate `axis` crosses an integer.
fn split(p0: &[P], p1: &[P], axis: usize, lo: f64, hi: f64) -> (Vec<P>, Vec<P>) {
    let co = |p: &P| if axis == 0 { p.0 } else { p.1 };
    let mut q0 = Vec::with_capacity(p0.len());
    let mut q1 = Vec::with_capacity(p0.len());
    for i in 0..p0.len() {
        let (a, b) = (p0[i], p1[i]);
        let (c0, c1) = (co(&a), co(&b));
        let (first, last, n) = cuts(c0, c1, lo, hi);
        let descending = c1 < c0;
        let step = (b.0 - a.0, b.1 - a.1);
        let tcut = |rank: i64| -> f64 {
            let crossed = if descending { last - rank as f64 } else { first + rank as f64 };
            (crossed - c0) / (c1 - c0)
        };
        let pieces = n + 1;
        for rank in 0..pieces {
            let t0 = if rank == 0 { 0.0 } else { tcut(rank - 1) };
            let t1 = if rank == pieces - 1 { 1.0 } else { tcut(rank) };
            q0.push((a.0 + t0 * step.0, a.1 + t0 * step.1));
            q1.push((a.0 + t1 * step.0, a.1 + t1 * step.1));
        }
    }
    (q0, q1)
}

/// `_chunks(sizes, budget)`.
fn chunks(sizes: &[i64], budget: i64) -> Vec<(usize, usize)> {
    let mut running = Vec::with_capacity(sizes.len());
    let mut s = 0i64;
    for &v in sizes {
        s += v;
        running.push(s);
    }
    if running.is_empty() || *running.last().unwrap() <= budget {
        return vec![(0, sizes.len())];
    }
    let mut spans = vec![];
    let mut start = 0usize;
    while start < sizes.len() {
        let base = if start > 0 { running[start - 1] } else { 0 };
        // searchsorted(running, base + budget, side="right")
        let target = base + budget;
        let pos = running.partition_point(|&r| r <= target);
        let stop = pos.max(start + 1);
        spans.push((start, stop));
        start = stop;
    }
    spans
}

/// `fill_coverage(polylines, width, height)`: area inside each pixel
/// (row-major `height * width` float32).
pub fn fill_coverage(polylines: &[Vec<P>], width: i64, height: i64) -> Vec<f32> {
    let (w, h) = (width.max(0) as usize, height.max(0) as usize);
    let mut coverage = vec![0f32; w * h];
    if width <= 0 || height <= 0 {
        return coverage;
    }
    let contours: Vec<&Vec<P>> = polylines.iter().filter(|c| c.len() >= 2 && c.iter().all(|p| p.0.is_finite() && p.1.is_finite())).collect();
    if contours.is_empty() {
        return coverage;
    }
    let mut p0 = vec![];
    let mut p1 = vec![];
    for c in &contours {
        for i in 0..c.len() {
            p0.push(c[i]);
            p1.push(c[(i + 1) % c.len()]);
        }
    }
    let stride = w + 3;
    let band = 1usize.max((BAND_CELLS / stride).min(BAND_PIECES / p0.len()));
    let mut top = 0usize;
    while top < h {
        let bottom = (top + band).min(h);
        let (tf, bf) = (top as f64, bottom as f64);
        let mut r0 = vec![];
        let mut r1 = vec![];
        for i in 0..p0.len() {
            let highest = p0[i].1.min(p1[i].1);
            let lowest = p0[i].1.max(p1[i].1);
            if lowest > tf && highest < bf {
                r0.push(p0[i]);
                r1.push(p1[i]);
            }
        }
        if r0.is_empty() {
            top = bottom;
            continue;
        }
        let (rows0, rows1) = split(&r0, &r1, 1, tf, bf);
        let cells = (bottom - top) * stride;
        let mut acc = vec![0f64; cells];
        let columns: Vec<i64> = (0..rows0.len()).map(|i| cuts(rows0[i].0, rows1[i].0, 0.0, width as f64).2 + 1).collect();
        for (start, stop) in chunks(&columns, BAND_PIECES as i64) {
            let (q0, q1) = split(&rows0[start..stop], &rows1[start..stop], 0, 0.0, width as f64);
            // two bincounts, added one after the other
            let mut b1 = vec![0f64; cells + 1];
            let mut b2 = vec![0f64; cells + 1];
            let mut any = false;
            for i in 0..q0.len() {
                let mx = 0.5 * (q0[i].0 + q1[i].0);
                let my = 0.5 * (q0[i].1 + q1[i].1);
                let row = my.floor() as i64;
                if row < top as i64 || row >= bottom as i64 {
                    continue;
                }
                any = true;
                let row = (row - top as i64) as usize;
                let rise = q1[i].1 - q0[i].1;
                let col = mx.floor().clamp(-1.0, width as f64) as i64;
                let share = (mx - col as f64).clamp(0.0, 1.0);
                let cell = row * stride + (col + 1) as usize;
                b1[cell] += rise * (1.0 - share);
                b2[cell + 1] += rise * share;
            }
            if !any {
                continue;
            }
            for c in 0..cells {
                acc[c] += b1[c];
            }
            for c in 0..cells {
                acc[c] += b2[c];
            }
        }
        for r in 0..bottom - top {
            let row = &mut acc[r * stride..(r + 1) * stride];
            let mut s = 0f64;
            for v in row.iter_mut() {
                s += *v;
                *v = s;
            }
            for x in 0..w {
                let mut v = row[x + 1].abs() % 2.0;
                v = 1.0 - (v - 1.0).abs();
                if v <= RESIDUE {
                    v = 0.0;
                }
                coverage[(top + r) * w + x] = v as f32;
            }
        }
        top = bottom;
    }
    coverage
}

fn norm(x: f64, y: f64) -> f64 {
    (x * x + y * y).sqrt()
}

/// `flatten_cubics(p0, c0, c1, p1)`.
pub fn flatten_cubics(p0: &[P], c0: &[P], c1: &[P], p1: &[P]) -> Vec<P> {
    let mut out = vec![];
    for i in 0..p0.len() {
        let (a, ca, cb, b) = (p0[i], c0[i], c1[i], p1[i]);
        let chord = (b.0 - a.0, b.1 - a.1);
        let span = norm(chord.0, chord.1);
        let length = if span > 0.0 { span } else { 1.0 };
        let across = |hd: P| {
            let off = (hd.0 - a.0, hd.1 - a.1);
            (chord.0 * off.1 - chord.1 * off.0).abs() / length
        };
        let along = |hd: P| {
            let off = (hd.0 - a.0, hd.1 - a.1);
            (chord.0 * off.0 + chord.1 * off.1) / length.powi(2)
        };
        let away = across(ca).max(across(cb));
        let between = along(ca) >= 0.0 && along(ca) <= 1.0 && along(cb) >= 0.0 && along(cb) <= 1.0;
        let straight = 0.75 * away <= FLATNESS && span > 0.0 && between;
        let second = norm(a.0 - 2.0 * ca.0 + cb.0, a.1 - 2.0 * ca.1 + cb.1).max(norm(ca.0 - 2.0 * cb.0 + b.0, ca.1 - 2.0 * cb.1 + b.1));
        let mut steps = (0.75 * second / FLATNESS).sqrt().ceil();
        if straight {
            steps = 1.0;
        }
        let steps = if steps.is_nan() { 1 } else { steps.clamp(1.0, MAX_STEPS) as i64 };
        for rank in 0..steps {
            let t = rank as f64 / steps as f64;
            let s = 1.0 - t;
            let f = |pa: f64, pc: f64, pd: f64, pb: f64| s * s * s * pa + 3.0 * s * s * t * pc + 3.0 * s * t * t * pd + t * t * t * pb;
            out.push((f(a.0, ca.0, cb.0, b.0), f(a.1, ca.1, cb.1, b.1)));
        }
    }
    out
}

/// `_flatten_subpath`, in document pixels, shifted by `origin`.
fn flatten_subpath(sp: &super::Subpath, dw: f64, dh: f64, origin: P) -> Vec<P> {
    let k = &sp.knots;
    let n = k.len();
    let pairs: Vec<(usize, usize)> = if sp.closed { (0..n).map(|i| (i, (i + 1) % n)).collect() } else { (0..n.saturating_sub(1)).map(|i| (i, i + 1)).collect() };
    let sc = |p: P| (p.0 * dw, p.1 * dh);
    let p0: Vec<P> = pairs.iter().map(|&(a, _)| sc(k[a][1])).collect();
    let c0: Vec<P> = pairs.iter().map(|&(a, _)| sc(k[a][2])).collect();
    let c1: Vec<P> = pairs.iter().map(|&(_, b)| sc(k[b][0])).collect();
    let p1: Vec<P> = pairs.iter().map(|&(_, b)| sc(k[b][1])).collect();
    let mut poly = flatten_cubics(&p0, &c0, &c1, &p1);
    if !sp.closed && n > 0 {
        poly.push(sc(k[n - 1][1]));
    }
    poly.into_iter().map(|p| (p.0 - origin.0, p.1 - origin.1)).collect()
}

/// `draw_vector_mask(layer, viewport)`: the mask's coverage on `viewport`
/// (left, top, right, bottom), `h * w` float32.
pub fn draw_vector_mask(vm: &VectorMask, doc: (u32, u32), viewport: (i32, i32, i32, i32)) -> Vec<f32> {
    let (w, h) = ((viewport.2 - viewport.0).max(0) as usize, (viewport.3 - viewport.1).max(0) as usize);
    let seed = if vm.initial_fill_rule != 0 && vm.paths.is_empty() { 1.0 } else { 0.0 };
    let mut mask = vec![seed as f32; w * h];
    let mut groups: Vec<Vec<&super::Subpath>> = vec![];
    for sp in &vm.paths {
        if sp.operation == -1 && !groups.is_empty() {
            groups.last_mut().unwrap().push(sp);
        } else {
            groups.push(vec![sp]);
        }
    }
    let origin = (viewport.0 as f64, viewport.1 as f64);
    let mut first = true;
    for list in groups {
        let drawable: Vec<&&super::Subpath> = list.iter().filter(|s| s.knots.len() > 1).collect();
        let plane = if drawable.is_empty() {
            vec![0f32; w * h]
        } else {
            let polys: Vec<Vec<P>> = drawable.iter().map(|s| flatten_subpath(s, doc.0 as f64, doc.1 as f64, origin)).collect();
            fill_coverage(&polys, w as i64, h as i64)
        };
        let mut op = list[0].operation;
        if op == -1 {
            op = 1;
        }
        match op {
            0 => {
                for (m, p) in mask.iter_mut().zip(&plane) {
                    *m = *m + *p - 2.0 * *m * *p;
                }
            }
            1 => {
                for (m, p) in mask.iter_mut().zip(&plane) {
                    *m = *m + *p - *m * *p;
                }
            }
            2 => {
                for (m, p) in mask.iter_mut().zip(&plane) {
                    if first {
                        *m = 1.0 - *m;
                    }
                    *m = (*m - *p).max(0.0);
                }
            }
            3 => {
                for (m, p) in mask.iter_mut().zip(&plane) {
                    if first {
                        *m = 1.0 - *m;
                    }
                    *m *= *p;
                }
            }
            _ => {}
        }
        first = false;
    }
    for m in mask.iter_mut() {
        *m = m.clamp(0.0, 1.0);
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn square_coverage() {
        let sq = vec![(0.5, 0.5), (2.5, 0.5), (2.5, 2.5), (0.5, 2.5)];
        let c = fill_coverage(&[sq], 3, 3);
        assert!((c[0] - 0.25).abs() < 1e-6);
        assert!((c[4] - 1.0).abs() < 1e-6);
        assert!((c[1] - 0.5).abs() < 1e-6);
    }
}
