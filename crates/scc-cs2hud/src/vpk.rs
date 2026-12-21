//! Reads files out of CS2's VPK packs (game/csgo/pak01_dir.vpk + pak01_NNN.vpk),
//! so the radar can use the map art and overview numbers of the installed game.
//! Format: Valve VPK version 2 (version 1 is read too).

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const SIGNATURE: u32 = 0x55aa_1234;
const IN_DIR: u16 = 0x7fff;

#[derive(Clone, Debug)]
struct Entry {
    preload: Vec<u8>,
    archive: u16,
    offset: u32,
    length: u32,
}

/// One pack: the directory (`*_dir.vpk`) and its file list.
pub struct Vpk {
    dir: PathBuf,
    data_start: u64,
    files: HashMap<String, Entry>,
}

fn cstr(buf: &[u8], i: &mut usize) -> Option<String> {
    let start = *i;
    let end = start + buf.get(start..)?.iter().position(|b| *b == 0)?;
    *i = end + 1;
    Some(String::from_utf8_lossy(&buf[start..end]).into_owned())
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

impl Vpk {
    pub fn open(dir_file: &Path) -> anyhow::Result<Vpk> {
        let mut f = File::open(dir_file)?;
        let mut head = [0u8; 28];
        f.read_exact(&mut head[..12])?;
        if u32_at(&head, 0) != Some(SIGNATURE) {
            anyhow::bail!("not a VPK file");
        }
        let version = u32_at(&head, 4).unwrap_or(0);
        let tree_size = u32_at(&head, 8).unwrap_or(0) as usize;
        let header_len = match version {
            1 => 12,
            2 => {
                f.read_exact(&mut head[12..28])?;
                28
            }
            v => anyhow::bail!("VPK version {v} isn't known"),
        };
        if tree_size > 256 << 20 {
            anyhow::bail!("VPK file list is too big");
        }
        let mut tree = vec![0u8; tree_size];
        f.read_exact(&mut tree)?;
        let files = Self::parse_tree(&tree).ok_or_else(|| anyhow::anyhow!("VPK file list is broken"))?;
        Ok(Vpk { dir: dir_file.to_path_buf(), data_start: (header_len + tree_size) as u64, files })
    }

    fn parse_tree(t: &[u8]) -> Option<HashMap<String, Entry>> {
        let mut files = HashMap::new();
        let mut i = 0;
        loop {
            let ext = cstr(t, &mut i)?;
            if ext.is_empty() {
                break;
            }
            loop {
                let path = cstr(t, &mut i)?;
                if path.is_empty() {
                    break;
                }
                loop {
                    let name = cstr(t, &mut i)?;
                    if name.is_empty() {
                        break;
                    }
                    let preload_len = u16_at(t, i + 4)? as usize;
                    let archive = u16_at(t, i + 6)?;
                    let offset = u32_at(t, i + 8)?;
                    let length = u32_at(t, i + 12)?;
                    i += 18; // crc, preload len, archive, offset, length, 0xffff
                    let preload = t.get(i..i + preload_len)?.to_vec();
                    i += preload_len;
                    let full = match (path.trim(), ext.trim()) {
                        ("", e) => format!("{name}.{e}"),
                        (p, e) => format!("{p}/{name}.{e}"),
                    };
                    files.insert(full.to_ascii_lowercase(), Entry { preload, archive, offset, length });
                }
            }
        }
        Some(files)
    }

    pub fn has(&self, path: &str) -> bool {
        self.files.contains_key(&path.to_ascii_lowercase())
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// File names starting with `prefix` (lower case).
    pub fn list(&self, prefix: &str) -> Vec<String> {
        let p = prefix.to_ascii_lowercase();
        let mut v: Vec<String> = self.files.keys().filter(|k| k.starts_with(&p)).cloned().collect();
        v.sort();
        v
    }

    pub fn read(&self, path: &str) -> anyhow::Result<Vec<u8>> {
        let e = self.files.get(&path.to_ascii_lowercase()).ok_or_else(|| anyhow::anyhow!("{path} isn't in the pack"))?;
        let mut out = e.preload.clone();
        if e.length == 0 {
            return Ok(out);
        }
        if e.length > 512 << 20 {
            anyhow::bail!("{path} is too big");
        }
        let (file, start) = if e.archive == IN_DIR {
            (self.dir.clone(), self.data_start + e.offset as u64)
        } else {
            let name = self.dir.file_name().and_then(|n| n.to_str()).unwrap_or("pak01_dir.vpk");
            let base = name.strip_suffix("_dir.vpk").unwrap_or("pak01");
            (self.dir.with_file_name(format!("{base}_{:03}.vpk", e.archive)), e.offset as u64)
        };
        let mut f = File::open(&file)?;
        f.seek(SeekFrom::Start(start))?;
        let mut buf = vec![0u8; e.length as usize];
        f.read_exact(&mut buf)?;
        out.extend_from_slice(&buf);
        Ok(out)
    }
}

/// Writes a VPK v2 (tests only, and handy to make sample packs).
#[cfg(test)]
pub fn write_test_vpk(dir_file: &Path, files: &[(&str, &[u8])]) {
    // Everything goes in the dir file, after the tree.
    let mut by_ext: std::collections::BTreeMap<String, std::collections::BTreeMap<String, Vec<(String, usize)>>> = Default::default();
    let mut data = Vec::new();
    let mut offsets = Vec::new();
    for (i, (p, bytes)) in files.iter().enumerate() {
        offsets.push(data.len());
        data.extend_from_slice(bytes);
        let (path, file) = p.rsplit_once('/').unwrap_or(("", p));
        let (name, ext) = file.rsplit_once('.').unwrap();
        by_ext.entry(ext.into()).or_default().entry(if path.is_empty() { " ".into() } else { path.into() }).or_default().push((name.into(), i));
    }
    let mut tree = Vec::new();
    for (ext, paths) in &by_ext {
        tree.extend_from_slice(ext.as_bytes());
        tree.push(0);
        for (path, names) in paths {
            tree.extend_from_slice(path.as_bytes());
            tree.push(0);
            for (name, i) in names {
                tree.extend_from_slice(name.as_bytes());
                tree.push(0);
                tree.extend_from_slice(&0u32.to_le_bytes());
                tree.extend_from_slice(&0u16.to_le_bytes());
                tree.extend_from_slice(&IN_DIR.to_le_bytes());
                tree.extend_from_slice(&(offsets[*i] as u32).to_le_bytes());
                tree.extend_from_slice(&(files[*i].1.len() as u32).to_le_bytes());
                tree.extend_from_slice(&0xffffu16.to_le_bytes());
            }
            tree.push(0);
        }
        tree.push(0);
    }
    tree.push(0);
    let mut out = Vec::new();
    out.extend_from_slice(&SIGNATURE.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(tree.len() as u32).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&[0u8; 12]);
    out.extend_from_slice(&tree);
    out.extend_from_slice(&data);
    std::fs::write(dir_file, out).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_files_back() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("pak01_dir.vpk");
        write_test_vpk(&p, &[("resource/overviews/de_x.txt", b"hello"), ("panorama/images/overviews/de_x_radar_psd.vtex_c", b"\x01\x02\x03"), ("top.cfg", b"z")]);
        let v = Vpk::open(&p).unwrap();
        assert_eq!(v.len(), 3);
        assert_eq!(v.read("resource/overviews/de_x.txt").unwrap(), b"hello");
        assert_eq!(v.read("Panorama/Images/Overviews/DE_X_radar_psd.vtex_c").unwrap(), b"\x01\x02\x03");
        assert_eq!(v.read("top.cfg").unwrap(), b"z");
        assert_eq!(v.list("resource/overviews/"), ["resource/overviews/de_x.txt"]);
        assert!(v.read("nope.txt").is_err());
    }
}
