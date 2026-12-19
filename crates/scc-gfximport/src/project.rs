//! Port of the parts of apps/gfxengine/gfxengine/project.py the importers
//! use: `ANIM_NONE`, `new_id`, `blank_comp`, `tidy_groups` and
//! `Workspace.unique_asset` (as [`AssetFolder`]).

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// `ANIM_NONE`: `{"type": "fade", "dur": 300, "delay": 0}`.
pub fn anim_none() -> Value {
    json!({"type": "fade", "dur": 300, "delay": 0})
}

/// `{"in": dict(ANIM_NONE), "out": dict(ANIM_NONE)}`.
pub fn anim_pair() -> Value {
    json!({"in": anim_none(), "out": anim_none()})
}

/// `new_id(prefix)`: prefix + 8 random hex digits (`secrets.token_hex(4)`).
pub fn new_id(prefix: &str) -> String {
    let n: u32 = rand::random();
    format!("{prefix}{n:08x}")
}

/// `blank_comp(name)`.
pub fn blank_comp(name: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".into(), Value::from(new_id("c")));
    m.insert("name".into(), Value::from(name));
    m.insert("layer".into(), Value::from(0));
    m.insert("layers".into(), Value::Array(vec![]));
    m
}

fn group_of(l: &Value) -> Option<String> {
    match l.get("group") {
        Some(v) if scc_core::pyjson::truthy(v) => Some(match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        }),
        _ => None,
    }
}

/// `tidy_groups(layers, keep_order)`: a group of one, or one holding every
/// layer, is no group; a group's layers sit together (where its top one is);
/// keep_order: a group with other layers between its own is no group instead.
pub fn tidy_groups(layers: &mut Vec<Value>, keep_order: bool) {
    let mut count: HashMap<String, usize> = HashMap::new();
    let mut first: HashMap<String, usize> = HashMap::new();
    let mut last: HashMap<String, usize> = HashMap::new();
    for (i, l) in layers.iter().enumerate() {
        if let Some(g) = group_of(l) {
            *count.entry(g.clone()).or_insert(0) += 1;
            first.entry(g.clone()).or_insert(i);
            last.insert(g, i);
        }
    }
    let n = layers.len();
    for l in layers.iter_mut() {
        if let Some(g) = group_of(l) {
            let c = count[&g];
            if c < 2 || c == n || (keep_order && last[&g] - first[&g] + 1 != c) {
                if let Some(o) = l.as_object_mut() {
                    o.shift_remove("group");
                    o.shift_remove("groupName");
                }
            }
        }
    }
    let mut top: HashMap<String, usize> = HashMap::new();
    for (i, l) in layers.iter().enumerate() {
        if let Some(g) = group_of(l) {
            top.insert(g, i);
        }
    }
    let groups: Vec<Option<String>> = layers.iter().map(group_of).collect();
    let mut out = Vec::with_capacity(n);
    for (i, l) in layers.iter().enumerate() {
        match &groups[i] {
            None => out.push(l.clone()),
            Some(g) if top[g] == i => {
                for (j, m) in layers.iter().enumerate() {
                    if groups[j].as_deref() == Some(g.as_str()) {
                        out.push(m.clone());
                    }
                }
            }
            _ => {}
        }
    }
    *layers = out;
}

/// What the importers need of the GFX Engine's workspace
/// (`project.Workspace`): a free file name in its assets folder.
pub trait Workspace {
    /// `Workspace.unique_asset(name, sub="")`: a free "assets/<sub>/<name>"
    /// (adds -2, -3 ... if taken) and its path on disk. Makes the folder.
    fn unique_asset(&self, name: &str, sub: &str) -> (String, PathBuf);
}

/// A workspace folder: `<folder>/assets/...`, exactly as
/// `project.Workspace.unique_asset` names files.
#[derive(Clone, Debug)]
pub struct AssetFolder {
    pub assets_dir: PathBuf,
}

impl AssetFolder {
    /// The workspace folder (its assets are in `<folder>/assets`).
    pub fn new(workspace_folder: &Path) -> AssetFolder {
        AssetFolder { assets_dir: workspace_folder.join("assets") }
    }
}

/// `os.path.splitext` of a file name (the extension keeps its dot; a name
/// starting with a dot has none).
pub fn splitext(name: &str) -> (&str, &str) {
    let start = name.rfind(['/', '\\']).map(|i| i + 1).unwrap_or(0);
    let base = &name[start..];
    let lead = base.len() - base.trim_start_matches('.').len();
    match base[lead..].rfind('.') {
        Some(i) => name.split_at(start + lead + i),
        None => (name, ""),
    }
}

/// `os.path.basename` (both separators, as on Windows).
pub fn basename(name: &str) -> &str {
    match name.rfind(['/', '\\']) {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

/// Python `str.isalnum()` for one character.
pub fn py_isalnum(ch: char) -> bool {
    ch.is_alphanumeric()
}

impl Workspace for AssetFolder {
    fn unique_asset(&self, name: &str, sub: &str) -> (String, PathBuf) {
        let norm = name.replace('\\', "/");
        let (base, ext) = splitext(basename(&norm));
        let base: String = base
            .chars()
            .map(|ch| if py_isalnum(ch) || " -_.()".contains(ch) { ch } else { '_' })
            .collect();
        let base = base.trim();
        let base = if base.is_empty() { "file" } else { base };
        let folder = if sub.is_empty() { self.assets_dir.clone() } else { self.assets_dir.join(sub) };
        let _ = std::fs::create_dir_all(&folder);
        let ext = ext.to_lowercase();
        let mut n = 1;
        let mut candidate = format!("{base}{ext}");
        while folder.join(&candidate).exists() {
            n += 1;
            candidate = format!("{base}-{n}{ext}");
        }
        let sub = sub.replace(std::path::MAIN_SEPARATOR, "/");
        let rel = ["assets", sub.as_str(), candidate.as_str()]
            .iter()
            .filter(|p| !p.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join("/");
        (rel, folder.join(candidate))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitext_like_python() {
        assert_eq!(splitext("a/b.c.png"), ("a/b.c", ".png"));
        assert_eq!(splitext(".hidden"), (".hidden", ""));
        assert_eq!(splitext("x"), ("x", ""));
        assert_eq!(splitext("..a.b"), ("..a", ".b"));
    }

    #[test]
    fn tidy() {
        let mut l = vec![
            json!({"id": 1, "group": "a"}),
            json!({"id": 2}),
            json!({"id": 3, "group": "a"}),
            json!({"id": 4, "group": "b"}),
            json!({"id": 5, "group": "b"}),
            json!({"id": 6, "group": "c"}),
        ];
        let mut k = l.clone();
        tidy_groups(&mut l, false);
        let ids: Vec<i64> = l.iter().map(|v| v["id"].as_i64().unwrap()).collect();
        assert_eq!(ids, vec![2, 1, 3, 4, 5, 6]);
        assert!(l[5].get("group").is_none());
        tidy_groups(&mut k, true);
        assert!(k[0].get("group").is_none());
        assert_eq!(k[3]["group"], "b");
    }
}
