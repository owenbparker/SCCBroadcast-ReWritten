//! The files the CS2 HUD puts in CS2's cfg folder (game/csgo/cfg):
//!
//! * `gamestate_integration_scc.cfg`: tells CS2 to send its Game State
//!   Integration data to this HUD (`/gsi`), with this PC's token. CS2 reads
//!   it only when it starts.
//! * `scc_observer.cfg`: hides CS2's own HUD (kill feed and radar included:
//!   ours replace them) and sets the spectator up. Run by the launch
//!   (`+exec scc_observer`) and again on every map load through the console.
//! * `scc_observer_off.cfg`: puts CS2's HUD back.
//!
//! Only these three files are ever written; nothing else in the folder is
//! touched.

use serde_json::{json, Value};
use std::path::Path;

pub const GSI_FILE: &str = "gamestate_integration_scc.cfg";
pub const OBSERVER_FILE: &str = "scc_observer.cfg";
pub const OBSERVER_OFF_FILE: &str = "scc_observer_off.cfg";
pub const OBSERVER_CFG: &str = "scc_observer";

/// The GSI file for a HUD on `port` (on this PC) with `token`.
pub fn gsi_cfg(port: u16, token: &str) -> String {
    let data = [
        "provider",
        "map",
        "map_round_wins",
        "round",
        "phase_countdowns",
        "bomb",
        "player_id",
        "player_state",
        "player_weapons",
        "player_match_stats",
        "player_position",
        "allplayers_id",
        "allplayers_state",
        "allplayers_match_stats",
        "allplayers_weapons",
        "allplayers_position",
        "allgrenades",
    ];
    let mut s = String::new();
    s.push_str("// SCC Broadcast Engine: CS2 HUD game data. Written by the app, which keeps it up to date.\n");
    s.push_str("\"SCC Broadcast Engine CS2 HUD\"\n{\n");
    s.push_str(&format!("\t\"uri\"\t\t\"http://127.0.0.1:{}/gsi\"\n", port));
    s.push_str("\t\"timeout\"\t\"1.0\"\n\t\"buffer\"\t\"0.0\"\n\t\"throttle\"\t\"0.05\"\n\t\"heartbeat\"\t\"5.0\"\n");
    s.push_str(&format!("\t\"auth\"\n\t{{\n\t\t\"token\"\t\"{}\"\n\t}}\n", token));
    s.push_str("\t\"output\"\n\t{\n\t\t\"precision_time\"\t\"3\"\n\t\t\"precision_position\"\t\"1\"\n\t\t\"precision_vector\"\t\"3\"\n\t}\n");
    s.push_str("\t\"data\"\n\t{\n");
    for d in data {
        s.push_str(&format!("\t\t\"{}\"\t\"1\"\n", d));
    }
    s.push_str("\t}\n}\n");
    s
}

/// The observer cfg: CS2's HUD hidden, ours shows over the game.
pub fn observer_cfg() -> String {
    [
        "// SCC Broadcast Engine: CS2 HUD observer settings. Written by the app (changes here are overwritten).",
        "// Hides CS2's own HUD, kill feed and radar so the SCC HUD shows over the game.",
        "// (on a match server or CSTV: all but the kill feed and the radar goes, then those two)",
        "cl_draw_only_deathnotices 1",
        "cl_drawhud_force_deathnotices -1",
        "cl_drawhud_force_radar -1",
        "// (the whole HUD at once: only where sv_cheats is on, e.g. a demo; ignored elsewhere)",
        "cl_drawhud 0",
        "cl_showfps 0",
        "r_show_build_info 0",
        "cl_spec_show_bindings 0",
        "spec_replay_autostart 0",
        "echo \"SCC observer settings loaded: CS2's HUD is hidden\"",
        "",
    ]
    .join("\n")
}

/// Puts CS2's HUD back (`exec scc_observer_off`).
pub fn observer_off_cfg() -> String {
    [
        "// SCC Broadcast Engine: puts CS2's own HUD back (exec scc_observer_off).",
        "cl_drawhud 1",
        "cl_draw_only_deathnotices 0",
        "cl_drawhud_force_deathnotices 0",
        "cl_drawhud_force_radar 0",
        "cl_spec_show_bindings 1",
        "echo \"SCC observer settings off: CS2's HUD is back\"",
        "",
    ]
    .join("\n")
}

fn wanted(port: u16, token: &str) -> [(&'static str, String); 3] {
    [(GSI_FILE, gsi_cfg(port, token)), (OBSERVER_FILE, observer_cfg()), (OBSERVER_OFF_FILE, observer_off_cfg())]
}

/// Each file: `{"name", "installed": there at all, "current": as this app writes it}`.
pub fn status(cfg_dir: &Path, port: u16, token: &str) -> Vec<Value> {
    wanted(port, token)
        .iter()
        .map(|(name, text)| {
            let have = std::fs::read_to_string(cfg_dir.join(name)).ok();
            json!({"name": name, "installed": have.is_some(), "current": have.as_deref() == Some(text.as_str())})
        })
        .collect()
}

/// Writes the files that are missing or out of date. The names written
/// (empty when all were current).
pub fn install(cfg_dir: &Path, port: u16, token: &str) -> std::io::Result<Vec<String>> {
    if !cfg_dir.is_dir() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("CS2's cfg folder isn't there: {}", cfg_dir.display())));
    }
    let mut written = Vec::new();
    for (name, text) in wanted(port, token) {
        let path = cfg_dir.join(name);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
            scc_core::safefile::write_text(&path, &text, true)?;
            written.push(name.to_string());
        }
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gsi_file_is_valid_keyvalues() {
        let v = crate::vdf::parse(&gsi_cfg(8802, "abc"));
        let root = crate::vdf::get_ci(&v, "SCC Broadcast Engine CS2 HUD").unwrap();
        assert_eq!(crate::vdf::str_at(root, &["uri"]).unwrap(), "http://127.0.0.1:8802/gsi");
        assert_eq!(crate::vdf::str_at(root, &["auth", "token"]).unwrap(), "abc");
        assert_eq!(crate::vdf::str_at(root, &["data", "allplayers_position"]).unwrap(), "1");
    }

    #[test]
    fn installs_only_what_changed() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("autoexec.cfg"), "mine").unwrap();
        assert_eq!(install(d.path(), 8802, "t").unwrap().len(), 3);
        assert!(install(d.path(), 8802, "t").unwrap().is_empty());
        assert!(status(d.path(), 8802, "t").iter().all(|s| s["current"] == true));
        // (a new port: only the GSI file is rewritten)
        assert_eq!(install(d.path(), 8803, "t").unwrap(), vec![GSI_FILE.to_string()]);
        assert_eq!(std::fs::read_to_string(d.path().join("autoexec.cfg")).unwrap(), "mine");
    }
}
