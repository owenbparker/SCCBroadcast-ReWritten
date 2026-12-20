//! Port of apps/r6hud/r6hud/cams.py: player webcams: the cam links typed on
//! the Webcams page matched to players (`cam_links`), and the Player Cam hub
//! (`CamHub`, on `scc_shared::cams`). The module is the CoD HUD's cams.py
//! word for word (bar the game's name in its docs), so these are
//! `scc_codhud::cams`'s. (The R6 HUD's app uses only `cam_links`: it has no
//! Player Cam routes.)

pub use scc_codhud::cams::{cam_links, clean_cam_name, clean_link, match_players, Hub as CamHub};
