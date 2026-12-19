//! Port of apps/gfxengine/gfxengine/adobefonts.py: Adobe Fonts, two ways,
//! both within Adobe's licence: the fonts Creative Cloud added on this PC
//! (names from its entitlements.xml, used by CSS local()), and an Adobe
//! Fonts web project ("kit", https://use.typekit.net/<id>.css).

use crate::error::{val, R};
use crate::py::{self, g, list};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

pub const KIT_FILE: &str = "adobe-fonts.json";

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

/// A font name to compare by: "DIN 2014 Bold" == "DIN2014-Bold".
pub fn norm(name: &str) -> String {
    name.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

fn norm_v(v: &Value) -> String {
    norm(&py::or_str(v))
}

/// (weight, italic) from a style name.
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

fn uniq(names: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for n in names {
        if !n.is_empty() && !n.trim_matches('-').is_empty() && seen.insert(n.to_lowercase()) {
            out.push(n.clone());
        }
    }
    out
}

// --- 1. fonts Creative Cloud added on this PC ---------------------------------

pub fn entitlements_paths() -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default());
    if cfg!(windows) {
        let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| home.join("AppData").join("Roaming"));
        return vec![base.join("Adobe").join("CoreSync").join("plugins").join("livetype").join("c").join("entitlements.xml")];
    }
    if cfg!(target_os = "macos") {
        let base = home.join("Library/Application Support/Adobe/CoreSync/plugins/livetype");
        return vec![base.join(".c").join("entitlements.xml"), base.join("c").join("entitlements.xml")];
    }
    vec![]
}

fn local_name<'a>(n: roxmltree::Node<'a, '_>) -> String {
    n.tag_name().name().to_lowercase()
}

fn child<'a, 'i>(el: roxmltree::Node<'a, 'i>, tag: &str) -> Option<roxmltree::Node<'a, 'i>> {
    el.children().filter(|c| c.is_element()).find(|c| local_name(*c) == tag.to_lowercase())
}

fn text(el: roxmltree::Node, tag: &str) -> String {
    child(el, tag).map(|c| c.text().unwrap_or("").trim().to_string()).unwrap_or_default()
}

pub const OFF_STATES: [&str; 5] = ["uninstall", "deactiv", "remov", "false", "pending"];

/// [font] from Creative Cloud's entitlements.xml (fonts > font > properties).
pub fn parse_entitlements(xml: &str) -> Vec<Value> {
    let opts = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    let Ok(doc) = roxmltree::Document::parse_with_options(xml, opts) else { return vec![] };
    let mut out = vec![];
    for font in doc.root_element().descendants().filter(|n| n.is_element()) {
        if local_name(font) != "font" {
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
        out.push(json!({
            "postscript": ps, "family": family, "style": style, "path": "", "adobe": "pc",
            "aliases": uniq(&[ps.clone(), full.replace(' ', "-"), full.replace(' ', ""), full.clone(),
                              format!("{}-{}", family, style).replace(' ', ""), format!("{} {}", family, style)]),
            "local": uniq(&[full.clone(), ps.clone(), format!("{} {}", family, style),
                            if style.to_lowercase() == "regular" { family.clone() } else { String::new() }]),
            "weight": weight, "italic": italic,
        }));
    }
    out
}

/// The fonts Creative Cloud has added on this PC ([] if it isn't installed).
pub fn pc_fonts() -> Vec<Value> {
    type Cached = Option<((PathBuf, u64, f64), Vec<Value>)>;
    static CACHE: Mutex<Cached> = Mutex::new(None);
    for path in entitlements_paths() {
        let Ok(st) = std::fs::metadata(&path) else { continue };
        let key = (path.clone(), st.len(), crate::util::mtime(&path));
        let mut c = CACHE.lock();
        if c.as_ref().map(|x| &x.0) != Some(&key) {
            let fonts = std::fs::read(&path).map(|b| parse_entitlements(&String::from_utf8_lossy(&b))).unwrap_or_default();
            *c = Some((key, fonts));
        }
        return c.as_ref().unwrap().1.clone();
    }
    vec![]
}

// --- 2. a web project (kit) ---------------------------------------------------

/// The kit's ID from what was pasted: the ID, its CSS link, or the embed code.
pub fn kit_id(text: &str) -> String {
    let t = text.trim();
    let a = regex::Regex::new(r"(?i)use\.typekit\.net/([a-z0-9]+)\.(?:css|js)").unwrap();
    let b = regex::Regex::new(r#"(?i)Typekit\.load\(\s*\{[^}]*kitId\s*:\s*['"]([a-z0-9]+)"#).unwrap();
    if let Some(m) = a.captures(t).or_else(|| b.captures(t)) {
        return m[1].to_lowercase();
    }
    if regex::Regex::new(r"(?i)^[a-z0-9]{5,12}$").unwrap().is_match(t) {
        return t.to_lowercase();
    }
    String::new()
}

/// [{"family", "weight", "style"}] for each @font-face in a kit's CSS.
pub fn parse_kit_css(css: &str) -> Vec<Value> {
    let blocks = regex::Regex::new(r"(?i)@font-face\s*\{([^}]*)\}").unwrap();
    let fam_re = regex::Regex::new(r#"(?i)font-family\s*:\s*['"]?([^;'"]+)"#).unwrap();
    let w_re = regex::Regex::new(r"(?i)font-weight\s*:\s*(\d+)").unwrap();
    let s_re = regex::Regex::new(r"(?i)font-style\s*:\s*(\w+)").unwrap();
    let mut faces: Vec<Value> = vec![];
    for b in blocks.captures_iter(css) {
        let block = &b[1];
        let Some(fam) = fam_re.captures(block) else { continue };
        let face = json!({"family": fam[1].trim(),
                          "weight": w_re.captures(block).and_then(|m| m[1].parse::<i64>().ok()).unwrap_or(400),
                          "style": s_re.captures(block).map(|m| m[1].to_lowercase()).unwrap_or_else(|| "normal".into())});
        if !faces.contains(&face) {
            faces.push(face);
        }
    }
    faces
}

/// "din-2014" -> "Din 2014".
fn display(css_family: &str) -> String {
    regex::Regex::new(r"[-_ ]+")
        .unwrap()
        .split(css_family)
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            let first: String = c.next().map(|f| f.to_uppercase().collect()).unwrap_or_default();
            first + c.as_str()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The kit's faces as fonts, with every name a design may know them by.
pub fn kit_fonts(kit: &Value) -> Vec<Value> {
    let mut out = vec![];
    for face in list(g(kit, "faces")) {
        let fam = py::pystr(g(face, "family"));
        let w = g(face, "weight").as_i64().unwrap_or(400);
        let style = py::pystr(g(face, "style"));
        let italic = style != "normal";
        let words: Vec<String> = WEIGHT_WORDS
            .iter()
            .find(|(k, _)| *k == w)
            .map(|(_, ws)| ws.iter().map(|s| s.to_string()).collect())
            .unwrap_or_else(|| vec![w.to_string()]);
        let mut names: Vec<String> =
            list(g(g(kit, "names"), &fam)).iter().filter(|n| py::truthy(n)).map(py::pystr).collect();
        if names.is_empty() {
            names = vec![display(&fam)];
        }
        let mut styles: Vec<String> = words.iter().map(|wd| format!("{}{}", wd, if italic { "Italic" } else { "" })).collect();
        if italic {
            styles.extend(words.iter().filter(|wd| !wd.is_empty()).map(|wd| format!("{}It", wd)));
        }
        let main_style = if styles[0].is_empty() { "Regular".to_string() } else { styles[0].clone() };
        let mut aliases = vec![];
        for name in names.iter().chain(std::iter::once(&fam)) {
            for st in &styles {
                aliases.push(if st.is_empty() { name.replace(' ', "") } else { format!("{}-{}", name.replace(' ', ""), st) });
                aliases.push(format!("{} {}", name, st).trim().to_string());
                aliases.push(if st.is_empty() { name.clone() } else { String::new() });
            }
        }
        out.push(json!({
            "postscript": format!("{}-{}", names[0].replace(' ', ""), main_style), "family": names[0], "style": main_style,
            "path": "", "adobe": "web", "aliases": uniq(&aliases),
            "kit": {"id": kit.get("id").cloned().unwrap_or(json!("")), "family": fam, "weight": w, "style": style},
            "weight": w, "italic": italic,
        }));
    }
    out
}

/// {css family: [display names]} from the kit CSS's notice (best effort).
fn comment_names(css: &str) -> Map<String, Value> {
    let re = regex::Regex::new(r"(?m)^\s*\*\s+([^:*\n]+):\s*$").unwrap();
    let slug_re = regex::Regex::new(r"[^a-z0-9]+").unwrap();
    let mut out = Map::new();
    for m in re.captures_iter(css) {
        let name = m[1].trim().to_string();
        let slug = slug_re.replace_all(&name.to_lowercase(), "-").trim_matches('-').to_string();
        if !slug.is_empty() && !name.is_empty() && name != slug {
            let e = out.entry(slug).or_insert_with(|| json!([]));
            e.as_array_mut().unwrap().push(json!(name));
        }
    }
    out
}

pub type Fetch<'a> = &'a dyn Fn(&str) -> R<String>;

fn fetch(url: &str) -> R<String> {
    match crate::net::get(crate::net::agent(), url, &[("User-Agent", "SCC-Broadcast-Engine")], 15.0) {
        Ok((b, _)) => Ok(String::from_utf8_lossy(&b).into_owned()),
        Err(scc_shared::enginelink::NetErr::Http { code: 404, .. }) => {
            Err(val("Adobe doesn't know that web project ID (check it at fonts.adobe.com > Web Projects)"))
        }
        Err(e) => Err(val(format!("Couldn't reach Adobe Fonts ({})", e.reason()))),
    }
}

/// The saved web project, in the shared library folder (every workspace).
pub struct Kit {
    pub path: Option<PathBuf>,
    lock: Mutex<()>,
    fonts: Mutex<Option<Vec<Value>>>,
}

impl Kit {
    pub fn new(library_dir: Option<&Path>) -> Kit {
        Kit { path: library_dir.map(|d| d.join(KIT_FILE)), lock: Mutex::new(()), fonts: Mutex::new(None) }
    }

    pub fn get(&self) -> Value {
        let Some(p) = &self.path else { return json!({}) };
        std::fs::read_to_string(p)
            .ok()
            .and_then(|t| scc_core::pyjson::loads(&t).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}))
    }

    fn save(&self, data: &Value) -> R<()> {
        scc_core::safefile::write_json(self.path.as_ref().unwrap(), data, false, Some(1))?;
        *self.fonts.lock() = None;
        Ok(())
    }

    /// Saves the web project pasted (or clears it with ""), reading its fonts.
    pub fn set(&self, text: &str, fetcher: Option<Fetch>) -> R<Value> {
        if self.path.is_none() {
            return Err(val("No library folder"));
        }
        let _l = self.lock.lock();
        if text.trim().is_empty() {
            self.save(&json!({}))?;
            return Ok(json!({}));
        }
        let kid = kit_id(text);
        if kid.is_empty() {
            return Err(val("That isn't an Adobe Fonts web project: paste its project ID (like abc1234) or its embed code from fonts.adobe.com > My Adobe Fonts > Web Projects"));
        }
        let url = format!("https://use.typekit.net/{}.css", kid);
        let css = match fetcher {
            Some(f) => f(&url)?,
            None => fetch(&url)?,
        };
        let faces = parse_kit_css(&css);
        if faces.is_empty() {
            return Err(val(format!("The web project {} has no fonts in it (add some at fonts.adobe.com, then save it again)", kid)));
        }
        let data = json!({"id": kid, "faces": faces, "names": comment_names(&css), "read": scc_core::util::now() as i64});
        self.save(&data)?;
        Ok(data)
    }

    /// Reads the project's fonts again.
    pub fn refresh(&self, fetcher: Option<Fetch>) -> R<Value> {
        let kid = py::or_str(g(&self.get(), "id"));
        if kid.is_empty() {
            Ok(json!({}))
        } else {
            self.set(&kid, fetcher)
        }
    }

    pub fn fonts(&self) -> Vec<Value> {
        let mut f = self.fonts.lock();
        if f.is_none() {
            *f = Some(kit_fonts(&self.get()));
        }
        f.clone().unwrap()
    }
}

/// Adobe fonts on this PC, then the web project's.
pub fn all_fonts(kit: Option<&Kit>) -> Vec<Value> {
    all_fonts_from(pc_fonts(), kit)
}

/// `all_fonts` with the PC's Adobe fonts given (`pc_fonts()`).
pub fn all_fonts_from(pc: Vec<Value>, kit: Option<&Kit>) -> Vec<Value> {
    let web = kit.map(|k| k.fonts()).unwrap_or_default();
    let mut by: std::collections::HashMap<String, &Value> = Default::default();
    for f in &web {
        for a in list(g(f, "aliases")) {
            by.entry(norm_v(a)).or_insert(f);
        }
    }
    let mut out: Vec<Value> = vec![];
    for f in pc {
        let m = list(g(&f, "aliases")).iter().find_map(|a| by.get(&norm_v(a)).copied());
        let mut f = f;
        if let Some(m) = m {
            if m["weight"] == f["weight"] && m["italic"] == f["italic"] {
                f["kit"] = m["kit"].clone();
            }
        }
        out.push(f);
    }
    let have: std::collections::HashSet<String> = out.iter().flat_map(|f| list(g(f, "aliases")).iter().map(norm_v)).collect();
    for f in web {
        if !list(g(&f, "aliases")).iter().take(2).any(|a| have.contains(&norm_v(a))) {
            out.push(f);
        }
    }
    out
}

/// Every name (normalised) the given Adobe fonts answer to.
pub fn known_names(fonts: &[Value]) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    for f in fonts {
        for a in [g(f, "postscript"), g(f, "family")].into_iter().chain(list(g(f, "aliases")).iter()) {
            if py::truthy(a) {
                out.insert(norm_v(a));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kits_and_entitlements() {
        assert_eq!(kit_id("<link href=\"https://use.typekit.net/abc1234.css\">"), "abc1234");
        assert_eq!(kit_id("ABC123"), "abc123");
        assert_eq!(kit_id("no"), "");
        assert_eq!(weight_of("Condensed Black Italic"), (900, true));
        assert_eq!(weight_of("Regular"), (400, false));
        let css = "/*\n * DIN 2014:\n *   - http://typekit.com/eulas/1\n */\n@font-face{font-family:\"din-2014\";font-weight:700;font-style:normal;}";
        let faces = parse_kit_css(css);
        assert_eq!(faces, vec![json!({"family": "din-2014", "weight": 700, "style": "normal"})]);
        let kit = json!({"id": "abc1234", "faces": faces, "names": comment_names(css)});
        let f = kit_fonts(&kit);
        assert_eq!(f[0]["postscript"], "DIN2014-Bold");
        assert_eq!(f[0]["family"], "DIN 2014");
        let xml = "<fonts><font><properties><familyName>Acumin Pro</familyName><variationName>Bold</variationName><installState>installed</installState></properties></font></fonts>";
        let pc = parse_entitlements(xml);
        assert_eq!(pc[0]["postscript"], "AcuminPro-Bold");
        assert_eq!(pc[0]["weight"], 700);
    }
}
