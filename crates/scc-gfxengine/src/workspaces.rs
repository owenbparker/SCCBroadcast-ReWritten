//! Port of apps/gfxengine/gfxengine/workspaces.py: the workspaces, one per
//! event or show, each with its own graphics, files, data, transitions and
//! global settings (and a name and picture for the home screen).
//!
//! ```text
//! workspaces/<id>/project.json   (with "name", "picture": "cover.png")
//! workspaces/<id>/assets/...
//! workspaces/<id>/cover.png
//! ```

use crate::error::{key, val, R};
use crate::project::blank_project;
use crate::py::{self, g, list};
use crate::util;
use regex::Regex;
use scc_core::safefile;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const PICTURE_EXTS: [&str; 5] = [".png", ".jpg", ".jpeg", ".webp", ".gif"];

fn id_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9-]*$").unwrap())
}

fn deleted_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^([a-z0-9][a-z0-9-]*)-(\d+)$").unwrap())
}

/// `re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-")[:40] or fallback`.
pub fn slug(name: &str, fallback: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"[^a-z0-9]+").unwrap());
    let low = name.to_lowercase();
    let s = re.replace_all(&low, "-");
    let s = py::cut(s.trim_matches('-'), 40);
    if s.is_empty() {
        fallback.to_string()
    } else {
        s
    }
}

pub struct Workspaces {
    pub root: PathBuf,
    pub starter: Option<PathBuf>,
}

impl Workspaces {
    pub fn new(root: PathBuf, starter: Option<PathBuf>, legacy: Option<PathBuf>) -> Workspaces {
        let _ = std::fs::create_dir_all(&root);
        let w = Workspaces { root, starter };
        if let Some(legacy) = legacy {
            if legacy.join("project.json").is_file() {
                // The single workspace of v1.0.1: moved in as the first of many.
                let name = py::or_str(g(&Self::read(&legacy), "name"));
                let dest = w.root.join(w.new_id(if name.is_empty() { "workspace" } else { &name }));
                if util::move_path(&legacy, &dest).is_ok() {
                    crate::log().info(format!("Moved the workspace into {}", dest.display()));
                }
            }
        }
        w
    }

    /// A workspace folder's project.json (`{}` when missing or broken).
    pub fn read(folder: &Path) -> Value {
        let log = crate::log();
        safefile::read_json_with(
            &folder.join("project.json"),
            Some(json!({})),
            &safefile::ReadOpts { what: Some("A workspace's project.json"), log: Some(&log), ..Default::default() },
        )
        .unwrap_or_else(|| json!({}))
    }

    pub fn new_id(&self, name: &str) -> String {
        let s = slug(if name.is_empty() { "workspace" } else { name }, "workspace");
        let (mut wid, mut n) = (s.clone(), 2);
        while self.root.join(&wid).exists() {
            wid = format!("{}-{}", s, n);
            n += 1;
        }
        wid
    }

    pub fn path(&self, wid: &str) -> Option<PathBuf> {
        if !id_re().is_match(wid) {
            return None;
        }
        let folder = self.root.join(wid);
        if folder.join("project.json").is_file() {
            Some(folder)
        } else {
            None
        }
    }

    pub fn list(&self) -> Vec<Value> {
        let mut out = vec![];
        for wid in util::listdir(&self.root) {
            let Some(folder) = self.path(&wid) else { continue };
            let data = Self::read(&folder);
            let pic = py::or_str(g(&data, "picture"));
            let name = py::or_str(g(&data, "name"));
            out.push(json!({"id": wid, "name": if name.is_empty() { wid.clone() } else { name },
                "picture": !pic.is_empty() && folder.join(&pic).is_file(),
                "graphics": list(g(&data, "compositions")).len(),
                "updated": util::mtime(&folder.join("project.json"))}));
        }
        out.sort_by(|a, b| b["updated"].as_f64().partial_cmp(&a["updated"].as_f64()).unwrap_or(std::cmp::Ordering::Equal));
        out
    }

    /// A new workspace, from the SCC graphics ("scc") or empty. Returns its id.
    pub fn create(&self, name: &str, template: &str) -> R<String> {
        let name = py::cut(name.trim(), 80);
        let name = if name.is_empty() { "New workspace".to_string() } else { name };
        let wid = self.new_id(&name);
        let folder = self.root.join(&wid);
        let mut data = match &self.starter {
            Some(st) if template == "scc" && st.join("project.json").is_file() => {
                util::copy_tree(st, &folder)?;
                Self::read(&folder)
            }
            _ => {
                std::fs::create_dir_all(folder.join("assets"))?;
                blank_project()
            }
        };
        data["name"] = json!(name);
        Self::write(&folder, &data)?;
        crate::log().info(format!("Created the workspace {}", name));
        Ok(wid)
    }

    pub fn write(folder: &Path, data: &Value) -> std::io::Result<()> {
        safefile::write_json(&folder.join("project.json"), data, true, Some(1))
    }

    pub fn starter_project(&self) -> Value {
        match &self.starter {
            Some(s) => Self::read(s),
            None => json!({}),
        }
    }

    /// Changes project.json of a workspace that isn't open.
    pub fn set_field(&self, wid: &str, k: &str, v: Value) -> R<()> {
        let folder = self.path(wid).ok_or_else(|| key("No such workspace"))?;
        let mut data = Self::read(&folder);
        if safefile::is_broken(&folder.join("project.json"), safefile::Want::Object) {
            // (never written over: its graphics may still be in there)
            return Err(val("That workspace's file is broken, so it wasn't changed (open it to put back a good copy)"));
        }
        data[k] = v;
        Self::write(&folder, &data)?;
        Ok(())
    }

    pub fn rename(&self, wid: &str, name: &str) -> R<()> {
        let n = py::cut(name.trim(), 80);
        self.set_field(wid, "name", json!(if n.is_empty() { "Workspace".to_string() } else { n }))
    }

    /// The workspace's picture for the home screen (stored beside project.json).
    pub fn set_picture(&self, wid: &str, filename: &str, blob: &[u8]) -> R<String> {
        let folder = self.path(wid).ok_or_else(|| key("No such workspace"))?;
        let ext = py::ext_lower(filename);
        if !PICTURE_EXTS.contains(&ext.as_str()) {
            return Err(val("The picture must be a PNG, JPG, WEBP or GIF"));
        }
        for old in util::listdir(&folder) {
            if old.starts_with("cover.") {
                std::fs::remove_file(folder.join(&old))?;
            }
        }
        let name = format!("cover{}", ext);
        std::fs::write(folder.join(&name), blob)?;
        Ok(name)
    }

    pub fn picture(&self, wid: &str) -> Option<PathBuf> {
        let folder = self.path(wid)?;
        let pic = py::or_str(g(&Self::read(&folder), "picture"));
        if pic.is_empty() {
            return None;
        }
        let p = folder.join(pic);
        if p.is_file() {
            Some(p)
        } else {
            None
        }
    }

    pub fn delete(&self, wid: &str) -> R<()> {
        let folder = self.path(wid).ok_or_else(|| key("No such workspace"))?;
        // Kept for a while in workspaces/.deleted, in case it was a mistake.
        let trash = self.root.join(".deleted");
        std::fs::create_dir_all(&trash)?;
        util::move_path(&folder, &trash.join(format!("{}-{}", wid, scc_core::util::now() as i64)))?;
        crate::log().info(format!("Deleted the workspace {} (kept in workspaces/.deleted)", wid));
        Ok(())
    }

    /// The deleted workspaces still kept in workspaces/.deleted, newest first.
    pub fn deleted(&self) -> Vec<Value> {
        let trash = self.root.join(".deleted");
        let mut out = vec![];
        let Ok(rd) = std::fs::read_dir(&trash) else { return out };
        let mut names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        names.sort(); // (os.listdir has no order; the sort below decides)
        for k in names {
            let Some(m) = deleted_re().captures(&k) else { continue };
            let folder = trash.join(&k);
            if !folder.join("project.json").is_file() {
                continue;
            }
            let data = Self::read(&folder);
            let name = py::or_str(g(&data, "name"));
            let id = m[1].to_string();
            out.push(json!({"key": k, "id": id.clone(), "name": if name.is_empty() { id } else { name },
                "graphics": list(g(&data, "compositions")).len(),
                "deleted": m[2].parse::<i64>().unwrap_or(0)}));
        }
        out.sort_by(|a, b| b["deleted"].as_i64().cmp(&a["deleted"].as_i64()));
        out
    }

    /// Puts a deleted workspace back (under a new id if its old one is taken). Returns its id.
    pub fn restore(&self, k: &str) -> R<String> {
        if !deleted_re().is_match(k) {
            return Err(key("No such deleted workspace"));
        }
        let folder = self.root.join(".deleted").join(k);
        if !folder.join("project.json").is_file() {
            return Err(key("No such deleted workspace"));
        }
        let mut wid = k.rsplit_once('-').map(|x| x.0).unwrap_or(k).to_string();
        if self.root.join(&wid).exists() {
            let name = py::or_str(g(&Self::read(&folder), "name"));
            wid = self.new_id(if name.is_empty() { &wid } else { &name });
        }
        util::move_path(&folder, &self.root.join(&wid))?;
        crate::log().info(format!("Put back the deleted workspace {}", wid));
        Ok(wid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_list_delete_restore() {
        let d = tempfile::tempdir().unwrap();
        let w = Workspaces::new(d.path().join("ws"), None, None);
        let a = w.create("Fall Finals!", "blank").unwrap();
        assert_eq!(a, "fall-finals");
        let b = w.create("Fall Finals", "blank").unwrap();
        assert_eq!(b, "fall-finals-2");
        assert_eq!(w.list().len(), 2);
        w.rename(&a, "  ").unwrap();
        assert_eq!(Workspaces::read(&w.path(&a).unwrap())["name"], "Workspace");
        w.delete(&a).unwrap();
        assert!(w.path(&a).is_none());
        let del = w.deleted();
        assert_eq!(del.len(), 1);
        let back = w.restore(del[0]["key"].as_str().unwrap()).unwrap();
        assert_eq!(back, a);
        assert!(w.path("../x").is_none());
        assert!(w.restore("nope").is_err());
    }

    #[test]
    fn legacy_moved_in() {
        let d = tempfile::tempdir().unwrap();
        let legacy = d.path().join("workspace");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("project.json"), r#"{"name": "Old One"}"#).unwrap();
        let w = Workspaces::new(d.path().join("workspaces"), None, Some(legacy.clone()));
        assert!(!legacy.exists());
        assert!(w.path("old-one").is_some());
    }
}
