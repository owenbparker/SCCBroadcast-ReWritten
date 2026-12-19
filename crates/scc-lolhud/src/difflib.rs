//! Python's `difflib.SequenceMatcher(None, a, b).ratio()` (the reader uses it
//! to tell two readings of a name apart), on chars. The same matching blocks
//! as Python's: the longest match first (earliest in a, then in b), then the
//! same on each side of it. Autojunk only starts at 200 chars, longer than
//! any name, and is applied the same way here.

use std::collections::HashMap;

fn longest(a: &[char], b2j: &HashMap<char, Vec<usize>>, alo: usize, ahi: usize, blo: usize, bhi: usize) -> (usize, usize, usize) {
    let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0usize);
    let mut j2len: HashMap<usize, usize> = HashMap::new();
    for (i, ch) in a.iter().enumerate().take(ahi).skip(alo) {
        let mut newj2len: HashMap<usize, usize> = HashMap::new();
        if let Some(js) = b2j.get(ch) {
            for &j in js {
                if j < blo {
                    continue;
                }
                if j >= bhi {
                    break;
                }
                let k = j.checked_sub(1).and_then(|p| j2len.get(&p)).copied().unwrap_or(0) + 1;
                newj2len.insert(j, k);
                if k > bestsize {
                    besti = i + 1 - k;
                    bestj = j + 1 - k;
                    bestsize = k;
                }
            }
        }
        j2len = newj2len;
    }
    // (no junk: the extension loops of Python's find_longest_match do nothing)
    (besti, bestj, bestsize)
}

/// The matching blocks (i, j, size), as `get_matching_blocks` (without the
/// final dummy).
pub fn matching_blocks(a: &[char], b: &[char]) -> Vec<(usize, usize, usize)> {
    let n = b.len();
    let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
    for (j, &ch) in b.iter().enumerate() {
        b2j.entry(ch).or_default().push(j);
    }
    if n >= 200 {
        let ntest = n / 100 + 1;
        b2j.retain(|_, v| v.len() <= ntest);
    }
    let mut queue = vec![(0, a.len(), 0, n)];
    let mut blocks = vec![];
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest(a, &b2j, alo, ahi, blo, bhi);
        if k > 0 {
            blocks.push((i, j, k));
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    blocks.sort();
    blocks
}

/// `SequenceMatcher(None, a, b).ratio()`.
pub fn ratio(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let total = a.len() + b.len();
    if total == 0 {
        return 1.0;
    }
    let matches: usize = matching_blocks(&a, &b).iter().map(|m| m.2).sum();
    2.0 * matches as f64 / total as f64
}

#[cfg(test)]
mod tests {
    use super::ratio;

    #[test]
    fn like_python() {
        // (values from Python's difflib)
        assert_eq!(ratio("abcd", "bcde"), 0.75);
        assert_eq!(ratio("", ""), 1.0);
        assert!((ratio("chronicle", "chronic1e") - 0.8888888888888888).abs() < 1e-12);
        assert!((ratio("tide", "diet") - 0.25).abs() < 1e-12);
        assert!((ratio("qabxcd", "abycdf") - 0.6666666666666666).abs() < 1e-12);
    }
}
