//! Port of the reading half of apps/gfxengine/gfxengine/adobefonts.py: Adobe
//! Fonts on this PC (Creative Cloud's entitlements.xml: names only) and the
//! saved web project ("kit", `<library>/adobe-fonts.json`), listed like added
//! fonts. Saving a web project (`Kit.set`, fetching its CSS) is the GFX
//! Engine's; HUD Builder only reads them ([`all_fonts`], [`known_names`]).

use parking_lot::Mutex;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const KIT_FILE: &str = "adobe-fonts.json";

/// (weight, style words a design may call it).
pub const WEIGHT_WORDS: [(i64, &[&str]); 9] = [
    (100, &["Thin", "Hairline"]),
    (200, &["ExtraLight", "UltraLight"]),
    (300, &["Light"]),
    (400, &["Regular", "Book", "Normal", "Roman", ""]),
    (500, &["Medium"]),
    (600, &["SemiBold", "DemiBold", "Demi"]),
    (700, &["Bold"]),
    (800, &["ExtraBold", "UltraBold", "Heavy"]),
    (900, &["Black", "Heavy", "Ultra"]),
];

/// `norm(name)`: "DIN 2014 Bold" == "DIN2014-Bold".
pub fn norm(name: &str) -> String {
    name.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

/// `weight_of(style)`: (weight, italic).
pub fn weight_of(style: &str) -> (i64, bool) {
    let s = norm(style);
    let italic = s.contains("italic") || s.contains("oblique") || s.ends_with("it");
    let s = s.replace("italic", "").replace("oblique", "");
    for (words, w) in [
        ("thin hairline", 100),
        ("extralight ultralight", 200),
        ("semibold demibold demi", 600),
        ("extrabold ultrabold", 800),
        ("black heavy ultra", 900),
        ("light", 300),
        ("medium", 500),
        ("bold", 700),
    ] {
        if words.split(' ').any(|word| s.contains(word)) {
            return (w, italic);
        }
    }
    (400, italic)
}

/// `_uniq(names)`.
pub fn uniq(names: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = vec![];
    for n in names {
        if !n.is_empty() && !n.trim_matches('-').is_empty() && seen.insert(n.to_lowercase()) {
            out.push(n.clone());
        }
    }
    out
}

/// `entitlements_paths()`.
pub fn entitlements_paths() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let base = std::env::var("APPDATA").map(PathBuf::from).unwrap_or_else(|_| {
            PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()).join("AppData").join("Roaming")
        });
        vec![base.join("Adobe").join("CoreSync").join("plugins").join("livetype").join("c").join("entitlements.xml")]
    }
    #[cfg(target_os = "macos")]
    {
        let base = PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Library/Application Support/Adobe/CoreSync/plugins/livetype");
        vec![base.join(".c").join("entitlements.xml"), base.join("c").join("entitlements.xml")]
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        vec![]
    }
}

fn local(tag: &str) -> String {
    tag.rsplit('}').next().unwrap_or(tag).to_lowercase()
}

fn child<'a>(el: roxmltree::Node<'a, 'a>, tag: &str) -> Option<roxmltree::Node<'a, 'a>> {
    el.children().filter(|c| c.is_element()).find(|c| c.tag_name().name().to_lowercase() == tag.to_lowercase())
}

fn text(el: roxmltree::Node, tag: &str) -> String {
    child(el, tag).map(|c| c.text().unwrap_or("").trim().to_string()).unwrap_or_default()
}

const OFF_STATES: [&str; 5] = ["uninstall", "deactiv", "remov", "false", "pending"];

/// `parse_entitlements(xml_text)`.
pub fn parse_entitlements(xml: &str) -> Vec<Value> {
    let Ok(doc) = roxmltree::Document::parse(xml) else { return vec![] };
    let mut out = vec![];
    for font in doc.descendants().filter(|n| n.is_element()) {
        if local(font.tag_name().name()) != "font" {
            continue;
        }
        let Some(props) = child(font, "properties") else { continue };
        let family = text(props, "familyName");
        if family.is_empty() {
            continue;
        }
        let state = text(props, "installState").to_lowercase();
        if state == "0" || OFF_STATES.iter().any(|w| state.contains(w)) {
            continue;
        }
        let style = Some(text(props, "variationName")).filter(|s| !s.is_empty()).unwrap_or_else(|| "Regular".into());
        let full = Some(text(props, "fullName")).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("{} {}", family, style));
        let ps = [text(props, "postscriptName"), text(props, "postScriptName")]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{}-{}", family.replace(' ', ""), style.replace(' ', "")));
        let (weight, italic) = weight_of(&style);
        let aliases = uniq(&[ps.clone(), full.replace(' ', "-"), full.replace(' ', ""), full.clone(), format!("{}-{}", family, style).replace(' ', ""), format!("{} {}", family, style)]);
        let local_names = uniq(&[full.clone(), ps.clone(), format!("{} {}", family, style), if style.to_lowercase() == "regular" { family.clone() } else { String::new() }]);
        out.push(json!({"postscript": ps, "family": family, "style": style, "path": "", "adobe": "pc",
                        "aliases": aliases, "local": local_names, "weight": weight, "italic": italic}));
    }
    out
}

/// `pc_fonts()`: the fonts Creative Cloud has added on this PC.
pub fn pc_fonts() -> Vec<Value> {
    static CACHE: Mutex<Option<((PathBuf, u64, Option<std::time::SystemTime>), Vec<Value>)>> = Mutex::new(None);
    for p in entitlements_paths() {
        let Ok(st) = std::fs::metadata(&p) else { continue };
        let key = (p.clone(), st.len(), st.modified().ok());
        let mut c = CACHE.lock();
        if c.as_ref().map(|x| x.0 != key).unwrap_or(true) {
            let fonts = std::fs::read(&p).map(|b| parse_entitlements(&String::from_utf8_lossy(&b))).unwrap_or_default();
            *c = Some((key, fonts));
        }
        return c.as_ref().unwrap().1.clone();
    }
    vec![]
}

fn display(css_family: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"[-_ ]+").unwrap())
        .split(css_family)
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `kit_fonts(kit)`: the web project's faces as fonts.
pub fn kit_fonts(kit: &Value) -> Vec<Value> {
    let mut out = vec![];
    for face in kit.get("faces").and_then(Value::as_array).map(|a| a.as_slice()).unwrap_or(&[]) {
        let fam = face.get("family").and_then(Value::as_str).unwrap_or("").to_string();
        let w = face.get("weight").and_then(Value::as_i64).unwrap_or(400);
        let fstyle = face.get("style").and_then(Value::as_str).unwrap_or("normal").to_string();
        let italic = fstyle != "normal";
        let wstr = w.to_string();
        let words: Vec<&str> = WEIGHT_WORDS.iter().rev().find(|(ww, _)| *ww == w).map(|(_, ws)| ws.to_vec()).unwrap_or_else(|| vec![wstr.as_str()]);
        let mut names_: Vec<String> = kit
            .get("names")
            .and_then(|n| n.get(&fam))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|x| x.as_str()).filter(|s| !s.is_empty()).map(str::to_string).collect())
            .unwrap_or_default();
        if names_.is_empty() {
            names_ = vec![display(&fam)];
        }
        let mut styles: Vec<String> = words.iter().map(|word| format!("{}{}", word, if italic { "Italic" } else { "" })).collect();
        if italic {
            styles.extend(words.iter().filter(|w| !w.is_empty()).map(|w| format!("{}It", w)));
        }
        let main_style = if styles[0].is_empty() { "Regular".to_string() } else { styles[0].clone() };
        let mut aliases = vec![];
        let mut all_names = names_.clone();
        all_names.push(fam.clone());
        for name in &all_names {
            for st in &styles {
                aliases.push(if !st.is_empty() { format!("{}-{}", name.replace(' ', ""), st) } else { name.replace(' ', "") });
                aliases.push(format!("{} {}", name, st).trim().to_string());
                aliases.push(if st.is_empty() { name.clone() } else { String::new() });
            }
        }
        out.push(json!({"postscript": format!("{}-{}", names_[0].replace(' ', ""), main_style), "family": names_[0], "style": main_style,
                        "path": "", "adobe": "web", "aliases": uniq(&aliases),
                        "kit": {"id": kit.get("id").cloned().unwrap_or(json!("")), "family": fam, "weight": w, "style": fstyle},
                        "weight": w, "italic": italic}));
    }
    out
}

/// `Kit(library_dir).get()`: the saved web project ({} when there's none).
pub fn kit_get(library_dir: &Path) -> Value {
    std::fs::read(library_dir.join(KIT_FILE))
        .ok()
        .and_then(|b| scc_core::pyjson::loads(&String::from_utf8_lossy(&b)).ok())
        .filter(Value::is_object)
        .unwrap_or(json!({}))
}

/// `all_fonts(Kit(library_dir))`: Adobe fonts on this PC, then the web project's.
pub fn all_fonts(library_dir: Option<&Path>) -> Vec<Value> {
    let pc = pc_fonts();
    let web = library_dir.map(|d| kit_fonts(&kit_get(d))).unwrap_or_default();
    let mut by: HashMap<String, &Value> = HashMap::new();
    for f in &web {
        for a in f["aliases"].as_array().unwrap() {
            by.entry(norm(a.as_str().unwrap_or(""))).or_insert(f);
        }
    }
    let mut out = vec![];
    for f in pc {
        let m = f["aliases"].as_array().unwrap().iter().find_map(|a| by.get(&norm(a.as_str().unwrap_or(""))).copied());
        let mut f = f.clone();
        if let Some(m) = m {
            if m["weight"] == f["weight"] && m["italic"] == f["italic"] {
                f["kit"] = m["kit"].clone();
            }
        }
        out.push(f);
    }
    let have: HashSet<String> = out.iter().flat_map(|f| f["aliases"].as_array().unwrap().iter().map(|a| norm(a.as_str().unwrap_or("")))).collect();
    for f in web {
        if !f["aliases"].as_array().unwrap().iter().take(2).any(|a| have.contains(&norm(a.as_str().unwrap_or("")))) {
            out.push(f);
        }
    }
    out
}

/// `known_names(fonts)`: every name (normalised) the given Adobe fonts answer to.
pub fn known_names(fonts: &[Value]) -> HashSet<String> {
    let mut out = HashSet::new();
    for f in fonts {
        for k in ["postscript", "family"] {
            if let Some(s) = f.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                out.insert(norm(s));
            }
        }
        for a in f.get("aliases").and_then(Value::as_array).map(|a| a.as_slice()).unwrap_or(&[]) {
            if let Some(s) = a.as_str().filter(|s| !s.is_empty()) {
                out.insert(norm(s));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_weights() {
        assert_eq!(norm("DIN 2014 Bold"), norm("DIN2014-Bold"));
        assert_eq!(weight_of("Bold Italic"), (700, true));
        assert_eq!(weight_of("Condensed Black"), (900, false));
        let fonts = parse_entitlements(r#"<fonts><font><properties><familyName>DIN 2014</familyName><variationName>Bold</variationName><installState>installed</installState></properties></font>
            <font><properties><familyName>Gone</familyName><installState>uninstalled</installState></properties></font></fonts>"#);
        assert_eq!(fonts.len(), 1);
        assert_eq!(fonts[0]["postscript"], "DIN2014-Bold");
        assert!(known_names(&fonts).contains(&norm("DIN 2014 Bold")));
        let kit = json!({"id": "abc1234", "faces": [{"family": "din-2014", "weight": 700, "style": "normal"}]});
        let k = kit_fonts(&kit);
        assert_eq!(k[0]["postscript"], "Din2014-Bold");
        assert_eq!(k[0]["family"], "Din 2014");
    }
}
