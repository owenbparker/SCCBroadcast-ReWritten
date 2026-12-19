//! Port of apps/lolhud: the League of Legends HUD (port 8777, https 8787).
#![recursion_limit = "512"]

pub mod config;
pub mod cooldowns;
pub mod gold;
pub mod net;
pub mod outputs;
pub mod pil;
pub mod py;
pub mod sidebar;
pub mod state;
