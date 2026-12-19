//! Port of apps/gfxengine/gfxengine/aerender.py: After Effects projects
//! (.aep) to video, with After Effects' own renderer (aerender), when it's
//! installed on this PC. The composition names are read from the project
//! file itself (a big-endian RIFF file).

use crate::error::{val, R};
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Output module templates that keep transparency, newest After Effects first.
pub const TEMPLATES: [&str; 2] = ["High Quality with Alpha", "Lossless with Alpha"];
pub const NOT_INSTALLED: &str = "After Effects projects (.aep) are rendered with After Effects, which isn't installed on this PC. \
Either add the .aep on a PC with After Effects, export the animation as Lottie (.json, with the \
Bodymovin / LottieFiles plugin), or render it in After Effects as QuickTime (Composition > Add to \
Render Queue, Output Module: \"High Quality with Alpha\", Channels RGB + Alpha) and add the .mov: \
it's converted to see-through video.";

fn version_key(path: &str) -> (i64, bool, String) {
    let re = regex::Regex::new(r"After Effects[^\\/]*?(\d{2,4})").unwrap();
    let n = re.captures(path).and_then(|m| m[1].parse().ok()).unwrap_or(0);
    (n, !path.to_lowercase().contains("beta"), path.to_string())
}

/// aerender(.exe) from the newest After Effects installed, or None. GFX_AERENDER can point at one.
pub fn aerender_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("GFX_AERENDER").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    if let Some(p) = crate::media::which("aerender") {
        return Some(p);
    }
    let mut hits: Vec<String> = vec![];
    if cfg!(windows) {
        for v in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
            let Some(root) = std::env::var_os(v) else { continue };
            let adobe = PathBuf::from(root).join("Adobe");
            for d in crate::util::listdir(&adobe) {
                if d.starts_with("Adobe After Effects") {
                    let exe = adobe.join(&d).join("Support Files").join("aerender.exe");
                    if exe.is_file() {
                        hits.push(exe.to_string_lossy().into_owned());
                    }
                }
            }
        }
    } else if cfg!(target_os = "macos") {
        for d in crate::util::listdir(Path::new("/Applications")) {
            if d.starts_with("Adobe After Effects") {
                let exe = Path::new("/Applications").join(&d).join("aerender");
                if exe.exists() {
                    hits.push(exe.to_string_lossy().into_owned());
                }
            }
        }
    }
    hits.into_iter().max_by_key(|p| version_key(p)).map(PathBuf::from)
}

fn be32(d: &[u8], i: usize) -> Option<usize> {
    d.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

/// The names of the compositions in an .aep, in the project's order.
pub fn comps(path: &Path) -> Vec<String> {
    let Ok(data) = std::fs::read(path) else { return vec![] };
    comps_of(&data)
}

pub fn comps_of(data: &[u8]) -> Vec<String> {
    if !data.starts_with(b"RIFX") {
        return vec![];
    }
    let mut names = vec![];
    walk(data, 12, data.len(), &mut names, 0);
    let mut out: Vec<String> = vec![];
    for n in names {
        if !n.is_empty() && !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

fn walk(data: &[u8], start: usize, end: usize, names: &mut Vec<String>, depth: usize) {
    let mut pos = start;
    while pos + 8 <= end {
        let cid = &data[pos..pos + 4];
        let Some(size) = be32(data, pos + 4) else { return };
        let body = pos + 8;
        if body + size > end {
            break;
        }
        if cid == b"LIST" && depth < 64 {
            let kind = data.get(body..body + 4).unwrap_or(b"");
            if kind == b"Item" {
                item(data, body + 4, body + size, names);
            }
            if kind != b"btdk" {
                walk(data, body + 4, body + size, names, depth + 1);
            }
        }
        pos = body + size + (size & 1);
    }
}

fn item(data: &[u8], start: usize, end: usize, names: &mut Vec<String>) {
    let (mut pos, mut kind, mut name): (usize, Option<u16>, Option<String>) = (start, None, None);
    while pos + 8 <= end {
        let cid = &data[pos..pos + 4];
        let Some(size) = be32(data, pos + 4) else { return };
        let a = (pos + 8).min(data.len());
        let b = (pos + 8 + size).min(data.len());
        let body = &data[a..b];
        if cid == b"idta" && body.len() >= 2 && kind.is_none() {
            kind = Some(u16::from_be_bytes([body[0], body[1]]));
        } else if cid == b"Utf8" && name.is_none() {
            name = Some(String::from_utf8_lossy(body).trim_matches('\0').trim().to_string());
        } else if cid == b"LIST" {
            break;
        }
        pos += 8 + size + (size & 1);
    }
    if kind == Some(4) {
        if let Some(n) = name.filter(|n| !n.is_empty()) {
            names.push(n);
        }
    }
}

/// aerender's "0:00:05:12" (h:m:s:frames) in frames.
pub fn frames(timecode: &str, fps: f64) -> i64 {
    let parts: Vec<i64> = regex::Regex::new(r"\d+").unwrap().find_iter(timecode).filter_map(|m| m.as_str().parse().ok()).collect();
    if parts.len() != 4 {
        return 0;
    }
    ((((parts[0] * 60 + parts[1]) * 60 + parts[2]) as f64) * fps + parts[3] as f64) as i64
}

/// Renders comp (or the project's Render Queue) as QuickTime with alpha into out_dir.
pub fn render(aep: &Path, out_dir: &Path, comp: Option<&str>, progress: &dyn Fn(f64)) -> R<PathBuf> {
    let Some(exe) = aerender_path() else { return Err(val(NOT_INSTALLED)) };
    std::fs::create_dir_all(out_dir)?;
    let mut errors: Vec<String> = vec![];
    let name_re = regex::Regex::new(r"[^\w\- ]+").unwrap();
    let fps_re = regex::Regex::new(r"Frame Rate:\s*([\d.]+)").unwrap();
    let dur_re = regex::Regex::new(r"PROGRESS:\s+Duration:\s*([\d:;]+)").unwrap();
    let prog_re = regex::Regex::new(r"PROGRESS:\s+[\d:;]+\s+\((\d+)\)").unwrap();
    let err_re = regex::Regex::new(r"(?i)error|unable|not found|no comp|can't|cannot").unwrap();
    let tmpl_re = regex::Regex::new(r"(?i)output module|template").unwrap();
    for template in TEMPLATES {
        for f in crate::util::listdir(out_dir) {
            let _ = std::fs::remove_file(out_dir.join(f));
        }
        let out = out_dir.join(format!("{}.mov", name_re.replace_all(comp.unwrap_or("render"), "_").trim()));
        let abs = std::path::absolute(aep).unwrap_or_else(|_| aep.to_path_buf());
        let mut cmd = crate::media::command(&exe);
        if let Some(c) = comp {
            cmd.args(["-comp", c]);
        }
        cmd.arg("-project").arg(&abs).arg("-output").arg(&out).args(["-OMtemplate", template, "-continueOnMissingFootage"]);
        crate::log().info(format!("After Effects: rendering {} ({})", comp.unwrap_or("the Render Queue"), template));
        let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        // (stderr into the same lines, as STDOUT)
        let err = child.stderr.take().unwrap();
        let err_lines = std::thread::spawn(move || {
            std::io::BufRead::lines(std::io::BufReader::new(err)).map_while(Result::ok).collect::<Vec<_>>()
        });
        let (mut fps, mut total, mut lines) = (30.0f64, 0i64, vec![]);
        for line in std::io::BufRead::lines(std::io::BufReader::new(child.stdout.take().unwrap())).map_while(Result::ok) {
            if let Some(m) = fps_re.captures(&line) {
                let f: f64 = m[1].parse().unwrap_or(0.0);
                if f != 0.0 {
                    fps = f;
                }
            }
            if let Some(m) = dur_re.captures(&line) {
                total = frames(&m[1], fps);
            }
            if let Some(m) = prog_re.captures(&line) {
                if total > 0 {
                    progress((m[1].parse::<f64>().unwrap_or(0.0) / total as f64 * 100.0).min(99.0));
                }
            }
            lines.push(line.trim_end().to_string());
        }
        let code = child.wait()?;
        lines.extend(err_lines.join().unwrap_or_default());
        let written: Vec<PathBuf> = crate::util::listdir(out_dir)
            .into_iter()
            .filter(|f| !f.starts_with('.'))
            .map(|f| out_dir.join(f))
            .filter(|p| std::fs::metadata(p).map(|m| m.len() > 0).unwrap_or(false))
            .collect();
        if code.success() && !written.is_empty() {
            return Ok(written.into_iter().max_by_key(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)).unwrap());
        }
        let said: Vec<String> = lines.iter().filter(|l| err_re.is_match(l)).cloned().collect();
        errors = if said.is_empty() { lines[lines.len().saturating_sub(3)..].to_vec() } else { said[said.len().saturating_sub(3)..].to_vec() };
        if !errors.iter().any(|l| tmpl_re.is_match(l)) {
            break;
        }
    }
    let e = errors.join(" ");
    let e = e.trim();
    Err(val(format!("After Effects couldn't render it: {}", if e.is_empty() { "no video was written" } else { e })))
}
