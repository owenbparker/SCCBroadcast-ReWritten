//! The radar's map data: where a map's top-down picture sits in game
//! coordinates (pos_x, pos_y, scale), its levels, and the picture itself,
//! read from the installed CS2 (pak01_dir.vpk) and kept as PNGs in
//! data/cs2hud/radar. A picture dropped in data/cs2hud/radar/custom/<map>.png
//! (or <map>_lower.png) is used before the game's.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::{vdf, vpk, vtex};

/// Built-in numbers for the map pool, from each map's resource/overviews/<map>.txt,
/// used when the game files can't be read: (map, pos_x, pos_y, scale, lower level below z).
const KNOWN: &[(&str, f64, f64, f64, Option<f64>)] = &[
    ("de_ancient", -2953.0, 2164.0, 5.0, None),
    ("de_anubis", -2796.0, 3328.0, 5.22, None),
    ("de_dust2", -2476.0, 3239.0, 4.4, None),
    ("de_inferno", -2087.0, 3870.0, 4.9, None),
    ("de_mirage", -3230.0, 1713.0, 5.0, None),
    ("de_nuke", -3453.0, 2887.0, 7.0, Some(-495.0)),
    ("de_overpass", -4831.0, 1781.0, 5.2, None),
    ("de_train", -2308.0, 2078.0, 4.082077, Some(-50.0)),
    ("de_vertigo", -3168.0, 1762.0, 4.0, Some(11700.0)),
];

pub fn safe_map(name: &str) -> Option<String> {
    let n = name.trim().to_ascii_lowercase();
    let n = n.rsplit('/').next().unwrap_or(&n).to_string();
    (!n.is_empty() && n.len() < 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')).then_some(n)
}

fn num(v: Option<&Value>) -> Option<f64> {
    v.and_then(|v| v.as_str().and_then(|s| s.trim().parse().ok()).or_else(|| v.as_f64()))
}

/// Reads an overview .txt (KeyValues) to the radar numbers.
pub fn parse_overview(text: &str) -> Option<Value> {
    let v = vdf::parse(text);
    let root = v.as_object()?.values().next()?;
    let pos_x = num(vdf::get_ci(root, "pos_x"))?;
    let pos_y = num(vdf::get_ci(root, "pos_y"))?;
    let scale = num(vdf::get_ci(root, "scale"))?;
    let mut levels = Vec::new();
    if let Some(vs) = vdf::get_ci(root, "verticalsections").and_then(Value::as_object) {
        for (name, sec) in vs {
            let max = num(vdf::get_ci(sec, "AltitudeMax")).unwrap_or(100000.0);
            let min = num(vdf::get_ci(sec, "AltitudeMin")).unwrap_or(-100000.0);
            levels.push(json!({"name": name.to_ascii_lowercase(), "min": min, "max": max}));
        }
    }
    if levels.is_empty() {
        levels.push(json!({"name": "default", "min": -100000.0, "max": 100000.0}));
    }
    Some(json!({"pos_x": pos_x, "pos_y": pos_y, "scale": scale, "levels": levels}))
}

fn known(map: &str) -> Option<Value> {
    let (_, x, y, s, lower) = KNOWN.iter().find(|k| k.0 == map)?;
    let levels = match lower {
        Some(z) => json!([{"name": "default", "min": z, "max": 100000.0}, {"name": "lower", "min": -100000.0, "max": z}]),
        None => json!([{"name": "default", "min": -100000.0, "max": 100000.0}]),
    };
    Some(json!({"pos_x": x, "pos_y": y, "scale": s, "levels": levels}))
}

fn write_png(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("png.tmp");
    std::fs::write(&tmp, bytes)?;
    scc_core::safefile::replace(&tmp, path)
}

pub struct Radar {
    dir: PathBuf,
}

impl Radar {
    pub fn new(data_dir: &Path) -> Radar {
        Radar { dir: data_dir.join("radar") }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn png_name(map: &str, level: &str) -> String {
        if level == "default" {
            format!("{map}.png")
        } else {
            format!("{map}_{level}.png")
        }
    }

    /// The radar description of a map; reads the game files once and keeps
    /// the result (delete data/cs2hud/radar/<map>.json to read them again).
    pub fn info(&self, map: &str, cs2: Option<&Path>) -> Value {
        let cache = self.dir.join(format!("{map}.json"));
        let mut info = match std::fs::read_to_string(&cache).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
            Some(v) if v["source"] == "game" || cs2.is_none() => v,
            _ => {
                let v = self.read_game(map, cs2).unwrap_or_else(|e| {
                    let mut v = known(map).unwrap_or_else(|| json!({"levels": [{"name": "default", "min": -100000.0, "max": 100000.0}]}));
                    v["source"] = json!(if v.get("scale").is_some() { "built-in" } else { "none" });
                    v["problem"] = json!(e);
                    v
                });
                let _ = std::fs::create_dir_all(&self.dir);
                let _ = scc_core::safefile::write_text(&cache, &serde_json::to_string_pretty(&v).unwrap_or_default(), true);
                v
            }
        };
        info["map"] = json!(map);
        // Pictures: custom first, then the one taken from the game.
        if let Some(levels) = info["levels"].as_array_mut() {
            for l in levels {
                let name = Self::png_name(map, l["name"].as_str().unwrap_or("default"));
                let img = if self.dir.join("custom").join(&name).is_file() {
                    format!("radar/custom/{name}")
                } else if self.dir.join(&name).is_file() {
                    format!("radar/{name}")
                } else {
                    String::new()
                };
                l["image"] = json!(img);
            }
        }
        info
    }

    fn read_game(&self, map: &str, cs2: Option<&Path>) -> Result<Value, String> {
        let cs2 = cs2.ok_or("CS2 isn't found on this PC")?;
        let pak = cs2.join("game").join("csgo").join("pak01_dir.vpk");
        let v = vpk::Vpk::open(&pak).map_err(|e| format!("Can't read {}: {e}", pak.display()))?;
        let txt = v.read(&format!("resource/overviews/{map}.txt")).map_err(|_| format!("{map} has no overview in the game files"))?;
        let mut info = parse_overview(&String::from_utf8_lossy(&txt)).ok_or("The map's overview file can't be read")?;
        info["source"] = json!("game");
        let mut problems = Vec::new();
        let _ = std::fs::create_dir_all(&self.dir);
        if let Some(levels) = info["levels"].as_array() {
            for l in levels {
                let level = l["name"].as_str().unwrap_or("default");
                let stem = if level == "default" { map.to_string() } else { format!("{map}_{level}") };
                let found = [format!("panorama/images/overviews/{stem}_radar_psd.vtex_c"), format!("panorama/images/overviews/{stem}_radar.vtex_c")]
                    .into_iter()
                    .find(|p| v.has(p));
                let Some(p) = found else {
                    problems.push(format!("no picture for the {level} level"));
                    continue;
                };
                match v.read(&p).map_err(|e| e.to_string()).and_then(|b| vtex::decode(&b).map_err(|e| e.to_string())).and_then(|img| vtex::to_png(&img).map_err(|e| e.to_string())) {
                    Ok(png) => {
                        if let Err(e) = write_png(&self.dir.join(Self::png_name(map, level)), &png) {
                            problems.push(e.to_string());
                        }
                    }
                    Err(e) => problems.push(format!("{level} picture: {e}")),
                }
            }
        }
        if !problems.is_empty() {
            info["problem"] = json!(problems.join("; "));
        }
        Ok(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NUKE: &str = r#"// HLTV overview description file for de_nuke.bsp
"de_nuke"
{
	"material"	"overviews/de_nuke"	// texture file
	"pos_x"		"-3453"	// upper left world coordinate
	"pos_y"		"2887"
	"scale"		"7"
	"verticalsections"
	{
		"default" { "AltitudeMax" "10000" "AltitudeMin" "-495" }
		"lower" { "AltitudeMax" "-495" "AltitudeMin" "-10000" }
	}
}"#;

    #[test]
    fn overview_file() {
        let v = parse_overview(NUKE).unwrap();
        assert_eq!(v["pos_x"], json!(-3453.0));
        assert_eq!(v["scale"], json!(7.0));
        assert_eq!(v["levels"][1]["name"], "lower");
        assert_eq!(v["levels"][1]["max"], json!(-495.0));
    }

    #[test]
    fn from_game_files_and_fallback() {
        let d = tempfile::tempdir().unwrap();
        let cs2 = d.path().join("cs2");
        std::fs::create_dir_all(cs2.join("game/csgo")).unwrap();
        let px: Vec<u8> = [10u8, 20, 30, 255].repeat(16);
        let tex = vtex::build_test_vtex(4, 4, 4, &px, &[0u8; 16], true);
        vpk::write_test_vpk(
            &cs2.join("game/csgo/pak01_dir.vpk"),
            &[("resource/overviews/de_nuke.txt", NUKE.as_bytes()), ("panorama/images/overviews/de_nuke_radar_psd.vtex_c", &tex)],
        );
        let r = Radar::new(&d.path().join("data"));
        let v = r.info("de_nuke", Some(&cs2));
        assert_eq!(v["source"], "game");
        assert_eq!(v["levels"][0]["image"], "radar/de_nuke.png");
        assert_eq!(v["levels"][1]["image"], "");
        assert!(v["problem"].as_str().unwrap().contains("lower"));
        let png = std::fs::read(d.path().join("data/radar/de_nuke.png")).unwrap();
        let img = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(img.get_pixel(1, 1).0, [10, 20, 30, 255]);

        // No game: built-in numbers, no picture.
        let v = r.info("de_mirage", None);
        assert_eq!(v["source"], "built-in");
        assert_eq!(v["pos_y"], json!(1713.0));
        let v = r.info("de_unknown", None);
        assert_eq!(v["source"], "none");
        assert_eq!(safe_map("a b"), None);
        assert_eq!(safe_map("..\\x"), None);
        assert_eq!(safe_map("workshop/123/de_cache"), Some("de_cache".into()));
    }
}
