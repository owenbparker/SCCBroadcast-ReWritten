//! Port of apps/hudbuilder/hudbuilder/fontnames.py: the names inside a font
//! file (TrueType / OpenType 'name' table): its PostScript name, family and
//! full name. HUD Builder saves a font under its PostScript name and matches
//! layers to it.

use std::collections::BTreeMap;

fn u16be(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

fn u32be(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes([*b.get(at)?, *b.get(at + 1)?, *b.get(at + 2)?, *b.get(at + 3)?]))
}

/// Python `str.strip("\x00 ").strip()`.
fn tidy(s: &str) -> String {
    s.trim_matches(|c| c == '\0' || c == ' ').trim().to_string()
}

/// `names(blob)`: {"postscript", "family", "full"} (any may be missing); empty
/// if it can't be read (a .woff / .woff2, or not a font).
pub fn names(blob: &[u8]) -> BTreeMap<&'static str, String> {
    read(blob).unwrap_or_default()
}

fn read(blob: &[u8]) -> Option<BTreeMap<&'static str, String>> {
    let off = if blob.starts_with(b"ttcf") { u32be(blob, 12)? as usize } else { 0 };
    let num = u16be(blob, off + 4)? as usize;
    let mut table = None;
    for i in 0..num {
        let rec = off + 12 + 16 * i;
        let tag = blob.get(rec..rec + 4)?;
        if tag == b"name" {
            table = Some(u32be(blob, rec + 8)? as usize);
            break;
        }
    }
    let Some(table) = table else { return Some(BTreeMap::new()) };
    let count = u16be(blob, table + 2)? as usize;
    let strings = u16be(blob, table + 4)? as usize;
    let mut found = BTreeMap::new();
    for i in 0..count {
        let rec = table + 6 + 12 * i;
        let platform = u16be(blob, rec)?;
        let lang = u16be(blob, rec + 4)?;
        let name_id = u16be(blob, rec + 6)?;
        let length = u16be(blob, rec + 8)? as usize;
        let offset = u16be(blob, rec + 10)? as usize;
        let key = match name_id {
            6 => "postscript",
            1 | 16 => "family",
            4 => "full",
            _ => continue,
        };
        // (a slice past the end is cut short, like Python's)
        let start = (table + strings + offset).min(blob.len());
        let end = (table + strings + offset + length).min(blob.len());
        let raw = &blob[start..end];
        let text = if platform == 3 || platform == 0 {
            // utf-16-be, "ignore": an odd last byte and lone surrogates dropped
            let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
            char::decode_utf16(units).filter_map(|r| r.ok()).collect::<String>()
        } else if platform == 1 {
            raw.iter().map(|&b| b as char).collect::<String>()
        } else {
            continue;
        };
        let text = tidy(&text);
        if !text.is_empty() && (!found.contains_key(key) || (platform == 3 && lang == 0x409) || name_id == 16) {
            found.insert(key, text);
        }
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    #[test]
    fn not_a_font() {
        assert!(super::names(b"not a font").is_empty());
        assert!(super::names(b"").is_empty());
    }
}
