//! Port of apps/lolhud: the League of Legends HUD (port 8777, https 8787).
#![recursion_limit = "512"]

pub mod cams;
pub mod config;
pub mod cooldowns;
pub mod difflib;
pub mod draft;
pub mod dragons;
pub mod fearless;
pub mod gold;
pub mod matchtime;
pub mod net;
pub mod ocr;
pub mod outputs;
pub mod overlay_window;
pub mod pil;
pub mod postgame;
pub mod profiles;
pub mod psd_import;
pub mod py;
pub mod sidebar;
pub mod source;
pub mod startpick;
pub mod state;
pub mod tls;
