//! psd-tools' layer tree (`PSDImage._init`): groups from the section
//! dividers, each layer's kind, bbox, visibility and clipping.

use super::{Psd, Record};

#[derive(Debug, Clone)]
pub struct Layer {
    /// Index in `psd.records` (a group: its closing record).
    pub rec: usize,
    pub kind: &'static str,
    pub parent: Option<usize>,
    /// Indexes into the layer arena, bottom first.
    pub children: Vec<usize>,
    pub is_group: bool,
}

/// The whole tree: an arena of layers and the top level, bottom first.
pub struct Tree {
    pub layers: Vec<Layer>,
    pub top: Vec<usize>,
}

const ADJUSTMENTS: [(&[u8; 4], &str); 19] = [
    (b"SoCo", "solidcolorfill"),
    (b"GdFl", "gradientfill"),
    (b"PtFl", "patternfill"),
    (b"brit", "brightnesscontrast"),
    (b"levl", "levels"),
    (b"curv", "curves"),
    (b"expA", "exposure"),
    (b"vibA", "vibrance"),
    (b"hue2", "huesaturation"),
    (b"hue ", "huesaturation"),
    (b"blnc", "colorbalance"),
    (b"blwh", "blackandwhite"),
    (b"phfl", "photofilter"),
    (b"mixr", "channelmixer"),
    (b"clrL", "colorlookup"),
    (b"nvrt", "invert"),
    (b"post", "posterize"),
    (b"thrs", "threshold"),
    (b"selc", "selectivecolor"),
];

fn divider(psd: &Psd, r: &Record) -> Option<u32> {
    let b = psd.block(r, b"lsdk").or_else(|| psd.block(r, b"lsct"))?;
    if b.len() < 4 {
        return None;
    }
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

impl Tree {
    pub fn build(psd: &Psd) -> Tree {
        let mut layers: Vec<Layer> = vec![];
        let mut top: Vec<usize> = vec![];
        // unmatched dividers
        let mut opened: Vec<usize> = vec![];
        let mut unmatched = std::collections::HashSet::new();
        for (i, r) in psd.records.iter().enumerate() {
            match divider(psd, r) {
                Some(3) => opened.push(i),
                Some(1) | Some(2) => {
                    if opened.pop().is_none() {
                        unmatched.insert(i);
                    }
                }
                _ => {}
            }
        }
        unmatched.extend(opened);
        // stack of open groups (arena index); None = the document
        let mut stack: Vec<Option<usize>> = vec![None];
        for (i, r) in psd.records.iter().enumerate() {
            let current = *stack.last().unwrap();
            let div = if unmatched.contains(&i) { None } else { divider(psd, r).filter(|&d| d != 0) };
            let mut kind: Option<&'static str> = None;
            let mut end_of_group = false;
            let mut idx: Option<usize> = None;
            match div {
                Some(3) => {
                    layers.push(Layer { rec: i, kind: "group", parent: current, children: vec![], is_group: true });
                    let gi = layers.len() - 1;
                    stack.push(Some(gi));
                    idx = Some(gi);
                    kind = Some("group");
                }
                Some(1) | Some(2) => {
                    let g = stack.pop().unwrap().unwrap();
                    layers[g].rec = i;
                    if r.has_block(b"artb") || r.has_block(b"artd") || r.has_block(b"abdd") {
                        layers[g].kind = "artboard";
                    }
                    end_of_group = true;
                    idx = Some(g);
                    kind = Some(layers[g].kind);
                }
                _ => {
                    if r.has_block(b"TySh") || r.has_block(b"tySh") {
                        kind = Some("type");
                    } else if r.has_block(b"SoLd") || r.has_block(b"SoLE") || r.has_block(b"PlLd") || r.has_block(b"plLd") {
                        kind = Some("smartobject");
                    } else if let Some((_, k)) = ADJUSTMENTS.iter().find(|(key, _)| r.has_block(key)) {
                        kind = Some(k);
                    }
                }
            }
            let shape_condition = r.pixel_data_irrelevant()
                && (r.has_block(b"vogk") || r.has_block(b"vmsk") || r.has_block(b"vsms") || r.has_block(b"vstk") || r.has_block(b"vscg"));
            let is_fill = matches!(kind, Some("solidcolorfill") | Some("gradientfill") | Some("patternfill"));
            if (kind.is_none() || is_fill) && shape_condition && idx.is_none() {
                kind = Some("shape");
            }
            let kind = kind.unwrap_or("pixel");
            if idx.is_none() {
                layers.push(Layer { rec: i, kind, parent: current, children: vec![], is_group: false });
                idx = Some(layers.len() - 1);
            }
            let li = idx.unwrap();
            // A group goes into its parent when its bounding divider (its
            // bottom record) is read; its closing record adds nothing.
            if end_of_group {
                continue;
            }
            match current {
                Some(p) => layers[p].children.push(li),
                None => top.push(li),
            }
        }
        Tree { layers, top }
    }

    pub fn record<'a>(&self, psd: &'a Psd, i: usize) -> &'a Record {
        &psd.records[self.layers[i].rec]
    }

    /// `layer.is_visible()`: its own flag and every parent's.
    pub fn is_visible(&self, psd: &Psd, i: usize) -> bool {
        let mut cur = Some(i);
        while let Some(c) = cur {
            if !self.record(psd, c).visible() {
                return false;
            }
            cur = self.layers[c].parent;
        }
        true
    }

    pub fn clipping(&self, psd: &Psd, i: usize) -> bool {
        self.record(psd, i).clipping == 1
    }

    fn siblings(&self, i: usize) -> &[usize] {
        match self.layers[i].parent {
            Some(p) => &self.layers[p].children,
            None => &self.top,
        }
    }

    /// `layer.clip_layers`.
    pub fn clip_layers(&self, psd: &Psd, i: usize) -> Vec<usize> {
        if self.clipping(psd, i) {
            return vec![];
        }
        let sib = self.siblings(i);
        let Some(pos) = sib.iter().position(|&s| s == i) else { return vec![] };
        let mut out = vec![];
        for &s in &sib[pos + 1..] {
            if self.clipping(psd, s) {
                if self.layers[s].is_group {
                    break;
                }
                out.push(s);
            } else {
                break;
            }
        }
        out
    }

    /// `layer.bbox` (a group's from its visible, non-clipping children).
    pub fn bbox(&self, psd: &Psd, i: usize) -> (i32, i32, i32, i32) {
        let l = &self.layers[i];
        let r = self.record(psd, i);
        if l.kind == "artboard" {
            if let Some(b) = psd.block(r, b"artb").or_else(|| psd.block(r, b"artd")).or_else(|| psd.block(r, b"abdd")) {
                if let Ok(d) = super::descriptor::read_block(b) {
                    if let Some(rect) = d.desc("artboardRect") {
                        let g = |k: &str| rect.num(k).map(|v| v.trunc() as i32);
                        if let (Some(a), Some(b), Some(c), Some(e)) = (g("Left"), g("Top "), g("Rght"), g("Btom")) {
                            return (a, b, c, e);
                        }
                    }
                }
            }
        }
        if l.is_group {
            let boxes: Vec<_> = l
                .children
                .iter()
                .filter(|&&c| self.is_visible(psd, c) && !self.clipping(psd, c))
                .map(|&c| self.bbox(psd, c))
                .filter(|b| *b != (0, 0, 0, 0))
                .collect();
            if boxes.is_empty() {
                return (0, 0, 0, 0);
            }
            return (
                boxes.iter().map(|b| b.0).min().unwrap(),
                boxes.iter().map(|b| b.1).min().unwrap(),
                boxes.iter().map(|b| b.2).max().unwrap(),
                boxes.iter().map(|b| b.3).max().unwrap(),
            );
        }
        if l.kind == "shape" && !self.has_pixels(psd, i) {
            if let Some(vm) = self.vector_mask(psd, i) {
                let pts: Vec<(f64, f64)> = vm.paths.iter().flat_map(|p| p.knots.iter().map(|k| k[1])).collect();
                if !pts.is_empty() {
                    let x0 = pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
                    let y0 = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
                    let x1 = pts.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
                    let y1 = pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
                    let (w, h) = (psd.width as f64, psd.height as f64);
                    return (
                        (x0 * w).round_ties_even() as i32,
                        (y0 * h).round_ties_even() as i32,
                        (x1 * w).round_ties_even() as i32,
                        (y1 * h).round_ties_even() as i32,
                    );
                }
            }
            return (0, 0, 0, 0);
        }
        r.rect.bbox()
    }

    /// `layer.has_pixels()`.
    pub fn has_pixels(&self, psd: &Psd, i: usize) -> bool {
        self.record(psd, i).channels.iter().any(|c| c.id >= 0 && c.len > 2)
    }

    pub fn vector_mask(&self, psd: &Psd, i: usize) -> Option<super::VectorMask> {
        let r = self.record(psd, i);
        let b = psd.block(r, b"vmsk").or_else(|| psd.block(r, b"vsms"))?;
        super::vector_mask(b).ok()
    }

    /// `_leaves(psd)`: (layer, opacity, visible, parent group) for every
    /// non-group layer, bottom to top.
    pub fn leaves(&self, psd: &Psd) -> Vec<(usize, f64, bool, Option<usize>)> {
        let mut out = vec![];
        self.walk(psd, &self.top, 1.0, true, None, &mut out);
        out
    }

    fn walk(&self, psd: &Psd, items: &[usize], opacity: f64, visible: bool, parent: Option<usize>, out: &mut Vec<(usize, f64, bool, Option<usize>)>) {
        for &i in items {
            let r = self.record(psd, i);
            let op = opacity * (r.opacity as f64 / 255.0);
            let vis = visible && r.visible();
            if self.layers[i].is_group {
                self.walk(psd, &self.layers[i].children, op, vis, Some(i), out);
            } else {
                out.push((i, op, vis, parent));
            }
        }
    }
}
