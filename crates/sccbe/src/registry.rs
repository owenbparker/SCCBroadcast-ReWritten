//! Every part the app can run (Python `sccbe/parts.py` PARTS), and the
//! function that starts its Rust port. A part whose port isn't written yet
//! has `None`.

use scc_core::part::StartFn;

pub struct PartDef {
    pub key: &'static str,
    pub title: &'static str,
    /// "engine", "game", "sport" (only shown on Nightly, see parts::sports_shown) or "tool"
    pub kind: &'static str,
    /// data/<folder>, apps/<folder>
    pub folder: &'static str,
    /// The page it opens on.
    pub entry: &'static str,
    pub port: u16,
    /// web/assets/games/<icon>
    pub icon: &'static str,
    /// Has a HUD-over-the-game window.
    pub overlay: bool,
    pub start: Option<StartFn>,
}

macro_rules! part {
    ($key:literal, $title:literal, $kind:literal, $folder:literal, $entry:literal, $port:literal, $icon:literal, $overlay:literal, $start:expr) => {
        PartDef { key: $key, title: $title, kind: $kind, folder: $folder, entry: $entry, port: $port, icon: $icon, overlay: $overlay, start: $start }
    };
}

pub static PARTS: &[PartDef] = &[
    part!("engine", "GFX Engine", "engine", "gfxengine", "/control#home", 8782, "gfx.png", false, Some(scc_gfxengine::start)),
    part!("lol", "League of Legends", "game", "lolhud", "/start", 8777, "lol.svg", true, Some(scc_lolhud::start)),
    part!("val", "VALORANT", "game", "valhud", "/start", 8778, "valorant.svg", true, Some(scc_valhud::start)),
    part!("cod", "Call of Duty", "game", "codhud", "/start", 8780, "cod.png", true, Some(scc_codhud::start)),
    part!("rl", "Rocket League", "game", "rlhud", "/start", 8781, "rocketleague.png", true, Some(scc_rlhud::start)),
    part!("smash", "Smash Ultimate", "game", "smashhud", "/control", 8784, "smash.png", false, Some(scc_smashhud::start)),
    part!("ow", "Overwatch", "game", "owhud", "/start", 8785, "overwatch.png", true, Some(scc_owhud::start)),
    part!("r6", "Rainbow Six Siege", "game", "r6hud", "/start", 8786, "r6.png", true, Some(scc_r6hud::start)),
    part!("eafc", "EA SPORTS FC", "game", "eafchud", "/control", 8789, "eafc.png", false, Some(scc_eafchud::start)),
    // (Rust app only: its pages are in overrides/cs2hud/web)
    part!("cs2", "Counter-Strike 2", "game", "cs2hud", "/start", 8802, "cs2.png", true, Some(scc_cs2hud::start)),
    // The sports (Rust app only: overrides/<folder>/web and overrides/sports/web).
    part!("bball", "Basketball", "sport", "basketball", "/control", 8804, "basketball.svg", false, Some(scc_sports::basketball)),
    part!("football", "Football", "sport", "football", "/control", 8805, "football.svg", false, Some(scc_sports::football)),
    part!("soccer", "Soccer", "sport", "soccer", "/control", 8806, "soccer.svg", false, Some(scc_sports::soccer)),
    part!("baseball", "Baseball", "sport", "baseball", "/control", 8807, "baseball.svg", false, Some(scc_sports::baseball)),
    part!("volley", "Volleyball", "sport", "volleyball", "/control", 8808, "volleyball.svg", false, Some(scc_sports::volleyball)),
    part!("hockey", "Hockey", "sport", "hockey", "/control", 8809, "hockey.svg", false, Some(scc_sports::hockey)),
    part!("builder", "HUD Builder", "tool", "hudbuilder", "/", 8800, "builder.svg", false, Some(scc_hudbuilder::start)),
    part!("stream", "Multistream", "tool", "multistream", "/", 8775, "stream.svg", false, Some(scc_multistream::start)),
];

pub fn find(key: &str) -> Option<&'static PartDef> {
    PARTS.iter().find(|p| p.key == key)
}
