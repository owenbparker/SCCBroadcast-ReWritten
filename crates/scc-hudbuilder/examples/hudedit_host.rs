//! A game HUD's web server reduced to what `hudedit::handle` answers (what
//! every SCC game HUD serves first in its handler): the Rust side of the
//! difference test difftest/builder-hudedit*.json (difftest/hosts/hudedit_host.py
//! is the Python side).
//!
//! `SCCBE_DATA=<dir> hudedit_host [port]` (data folder `<SCCBE_DATA>/game`).

use scc_core::http::{self, Resp};
use std::io::Read;
use std::sync::Arc;

fn main() {
    let port: u16 = std::env::args().nth(1).and_then(|p| p.parse().ok()).unwrap_or(8786);
    let data = scc_core::paths::data_root().join("game");
    let server = http::serve(
        "0.0.0.0",
        port,
        Arc::new(move |req| scc_hudbuilder::hudedit::handle(&req, &data).unwrap_or_else(|| Resp::error("not found", 404))),
    )
    .expect("port");
    println!("SCCBE-PART {{\"ready\": true, \"port\": {}}}", server.port);
    let mut sink = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut sink);
    server.stop();
}
