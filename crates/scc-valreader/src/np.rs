//! The bits of numpy / Python arithmetic whose exact rounding the reader's
//! decisions depend on: float32 sums the way numpy adds them (pairwise, in
//! blocks of eight), float32 means and standard deviations, and Python's
//! `round` (half to even).

/// numpy's pairwise sum of float32 values (`a.sum()` of a float32 array:
/// 0 + the pairwise sum of every value, in float32).
pub fn sum_f32(a: &[f32]) -> f32 {
    0.0f32 + pairwise(a)
}

fn pairwise(a: &[f32]) -> f32 {
    let n = a.len();
    if n < 8 {
        let mut r = 0.0f32;
        for &v in a {
            r += v;
        }
        r
    } else if n <= 128 {
        let mut r = [0f32; 8];
        r.copy_from_slice(&a[..8]);
        let mut i = 8;
        while i < n - (n % 8) {
            for j in 0..8 {
                r[j] += a[i + j];
            }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        while i < n {
            res += a[i];
            i += 1;
        }
        res
    } else {
        let mut n2 = n / 2;
        n2 -= n2 % 8;
        pairwise(&a[..n2]) + pairwise(&a[n2..])
    }
}

/// numpy's pairwise sum of float64 values (`a.sum()` of a 1-D float64 slice).
pub fn sum_f64(a: &[f64]) -> f64 {
    fn pw(a: &[f64]) -> f64 {
        let n = a.len();
        if n < 8 {
            let mut r = 0.0;
            for &v in a {
                r += v;
            }
            r
        } else if n <= 128 {
            let mut r = [0f64; 8];
            r.copy_from_slice(&a[..8]);
            let mut i = 8;
            while i < n - (n % 8) {
                for j in 0..8 {
                    r[j] += a[i + j];
                }
                i += 8;
            }
            let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
            while i < n {
                res += a[i];
                i += 1;
            }
            res
        } else {
            let mut n2 = n / 2;
            n2 -= n2 % 8;
            pw(&a[..n2]) + pw(&a[n2..])
        }
    }
    0.0 + pw(a)
}

/// numpy's float32 `a.mean()`.
pub fn mean_f32(a: &[f32]) -> f32 {
    sum_f32(a) / a.len() as f32
}

/// numpy's float32 `a.std()`.
pub fn std_f32(a: &[f32]) -> f32 {
    let n = a.len() as f32;
    let mean = sum_f32(a) / n;
    let sq: Vec<f32> = a
        .iter()
        .map(|&v| {
            let d = v - mean;
            d * d
        })
        .collect();
    (sum_f32(&sq) / n).sqrt()
}

/// Per-channel float32 means of packed RGB pixels
/// (`np.asarray(img, dtype=np.float32).reshape(-1, 3).mean(axis=0)`: numpy
/// adds a row at a time down axis 0, in float32).
pub fn channel_means_f32(rgb: &[u8]) -> [f32; 3] {
    let mut s = [0f32; 3];
    for p in rgb.chunks_exact(3) {
        s[0] += p[0] as f32;
        s[1] += p[1] as f32;
        s[2] += p[2] as f32;
    }
    let n = (rgb.len() / 3) as f32;
    [s[0] / n, s[1] / n, s[2] / n]
}

/// Python's `round(x)` (half to even) as an integer.
pub fn round_i(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// Python's `round(x, nd)`: the double nearest the correctly rounded decimal.
pub fn round_nd(x: f64, nd: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{x:.nd$}").parse().unwrap_or(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_like_python() {
        assert_eq!(round_i(2.5), 2);
        assert_eq!(round_i(3.5), 4);
        assert_eq!(round_i(-0.5), 0);
        assert_eq!(round_nd(0.12345, 3), 0.123);
        assert_eq!(round_nd(0.6666, 3), 0.667);
    }

    #[test]
    fn pairwise_small_is_sequential() {
        assert_eq!(sum_f32(&[1.0, 2.0, 3.0]), 6.0);
        let v: Vec<f32> = (0..1000).map(|i| i as f32).collect();
        assert_eq!(sum_f32(&v), 499500.0);
    }
}
