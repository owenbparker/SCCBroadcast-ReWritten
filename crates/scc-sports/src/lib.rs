//! The sports (only in the Rust app). Each is a part of its own, on a port of
//! its own, and they all work the same way:
//!
//! * [`sport`]: what they share: one door for actions, Undo, the clocks.
//! * [`sports`]: each game's own rules.
//! * [`defs`]: the list of them, and their settings.
//! * [`app`]: the web server, the GFX Engine link, the saved game.
//!
//! Their pages are in overrides/<folder>/web, and what the pages share in
//! overrides/sports/web.
//!
//! A game is run through one door, `POST /api/action`: the operator page and
//! Bitfocus Companion use it now; a scoreboard console and OCR can later.

pub mod app;
pub mod defs;
pub mod sport;
pub mod sports;

pub use defs::{by_key, Def, ALL};

use std::sync::Arc;

fn start(def: &'static Def) -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
    let data = scc_core::paths::part_data(def.folder);
    let path = data.join("config.json");
    let existed = path.exists();
    let store = def.open(&path);
    if !existed {
        store.save()?;
    }
    let web = [scc_core::paths::part_web(def.folder), scc_core::paths::part_web("sports")];
    let app = app::App::new(def, store, data, web);
    if let Err(e) = app.start_server() {
        app.stop();
        return Err(e.into());
    }
    Ok(Arc::new(app::Part { app }))
}

macro_rules! starts {
    ($($name:ident $key:literal),*) => {
        $(pub fn $name() -> anyhow::Result<Arc<dyn scc_core::part::PartApp>> {
            start(by_key($key).expect("a sport"))
        })*
    };
}
starts!(basketball "bball", football "football", soccer "soccer", baseball "baseball", volleyball "volley", hockey "hockey");
