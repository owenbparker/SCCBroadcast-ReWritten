//! Port of apps/gfxengine/gfxengine/fonts.py: font files' names, read from
//! their 'name' table (TrueType / OpenType / WOFF; WOFF2 is compressed, so
//! it's named after its file instead).

use serde_json::{json, Value};
use std::path::Path;

pub const FONT_EXTS: [&str; 4] = [".ttf", ".otf", ".woff", ".woff2"];

fn u16_at(d: &[u8], i: usize) -> Option<u16> {
    d.get(i..i + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn u32_at(d: &[u8], i: usize) -> Option<u32> {
    d.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn name_table(data: &[u8]) -> Option<Vec<u8>> {
    if data.starts_with(b"wOFF") {
        return woff_name_table(data);
    }
    let offset = if data.starts_with(b"ttcf") { u32_at(data, 12)? as usize } else { 0 };
    let num = u16_at(data, offset + 4)? as usize;
    for i in 0..num {
        let rec = offset + 12 + 16 * i;
        let tag = data.get(rec..rec + 4)?;
        if tag == b"name" {
            let off = u32_at(data, rec + 8)? as usize;
            let len = u32_at(data, rec + 12)? as usize;
            let end = (off + len).min(data.len());
            return Some(data.get(off.min(end)..end)?.to_vec());
        }
    }
    None
}

fn woff_name_table(data: &[u8]) -> Option<Vec<u8>> {
    let num = u16_at(data, 12)? as usize;
    for i in 0..num {
        let rec = 44 + 20 * i;
        let tag = data.get(rec..rec + 4)?;
        if tag == b"name" {
            let off = u32_at(data, rec + 4)? as usize;
            let comp = u32_at(data, rec + 8)? as usize;
            let orig = u32_at(data, rec + 12)? as usize;
            let end = (off + comp).min(data.len());
            let raw = data.get(off.min(end)..end)?;
            if comp < orig {
                let mut out = vec![];
                let mut z = flate2::read::ZlibDecoder::new(raw);
                std::io::Read::read_to_end(&mut z, &mut out).ok()?;
                return Some(out);
            }
            return Some(raw.to_vec());
        }
    }
    None
}

const MAC_ROMAN_HIGH: &str = "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø¿¡¬√ƒ≈∆«»… ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄€‹›ﬁﬂ‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔ\u{f8ff}ÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ";

pub fn mac_roman(raw: &[u8]) -> String {
    let high: Vec<char> = MAC_ROMAN_HIGH.chars().collect();
    raw.iter().map(|&b| if b < 128 { b as char } else { high.get(b as usize - 128).copied().unwrap_or('\u{fffd}') }).collect()
}

pub fn utf16be(raw: &[u8]) -> String {
    let units: Vec<u16> = raw.chunks(2).map(|c| if c.len() == 2 { u16::from_be_bytes([c[0], c[1]]) } else { 0xfffd }).collect();
    String::from_utf16_lossy(&units)
}

fn unique(names: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for n in names {
        if !n.is_empty() && n != "-" && seen.insert(n.to_lowercase()) {
            out.push(n.clone());
        }
    }
    out
}

/// {"postscript", "family", "style", "aliases"} for a font file (its file name if unreadable).
pub fn names(path: &Path) -> Value {
    let fallback = crate::py::stem(&path.to_string_lossy());
    let out = json!({"postscript": fallback, "family": fallback, "style": "", "aliases": [fallback]});
    let Ok(data) = std::fs::read(path) else { return out };
    names_of(&data, &fallback).unwrap_or(out)
}

pub fn names_of(data: &[u8], fallback: &str) -> Option<Value> {
    let table = match name_table(data) {
        Some(t) if !t.is_empty() => t,
        _ => return Some(json!({"postscript": fallback, "family": fallback, "style": "", "aliases": [fallback]})),
    };
    let count = u16_at(&table, 2)? as usize;
    let string_off = u16_at(&table, 4)? as usize;
    let mut found: std::collections::HashMap<u16, (u8, String)> = Default::default();
    for i in 0..count {
        let r = 6 + 12 * i;
        let platform = u16_at(&table, r)?;
        let _encoding = u16_at(&table, r + 2)?;
        let lang = u16_at(&table, r + 4)?;
        let name_id = u16_at(&table, r + 6)?;
        let length = u16_at(&table, r + 8)? as usize;
        let off = u16_at(&table, r + 10)? as usize;
        if ![1, 2, 4, 6, 16, 17].contains(&name_id) {
            continue;
        }
        let a = (string_off + off).min(table.len());
        let b = (string_off + off + length).min(table.len());
        let raw = &table[a..b];
        let (text, rank) = match platform {
            3 | 0 => (utf16be(raw), if platform == 3 && lang == 0x409 { 2 } else { 1 }),
            1 => (mac_roman(raw), 0),
            _ => continue,
        };
        if found.get(&name_id).map_or(true, |f| rank > f.0) {
            found.insert(name_id, (rank, text.trim().to_string()));
        }
    }
    let get = |n: u16| found.get(&n).map(|f| f.1.clone()).unwrap_or_default();
    let ps = [get(6), get(4).replace(' ', "-"), fallback.to_string()].into_iter().find(|s| !s.is_empty()).unwrap();
    let family = [get(16), get(1), fallback.to_string()].into_iter().find(|s| !s.is_empty()).unwrap();
    let style = [get(17), get(2)].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
    let full = get(4);
    let aliases = unique(&[
        ps.clone(),
        full.replace(' ', "-"),
        full.replace(' ', ""),
        format!("{}-{}", family, style).replace(' ', ""),
        fallback.to_string(),
        if get(1).is_empty() { String::new() } else { format!("{}-{}", get(1), get(2)).replace(' ', "") },
    ]);
    Some(json!({"postscript": ps, "family": family, "style": style, "aliases": aliases}))
}

pub fn is_font(name: &str) -> bool {
    let l = name.to_lowercase();
    FONT_EXTS.iter().any(|e| l.ends_with(e))
}
