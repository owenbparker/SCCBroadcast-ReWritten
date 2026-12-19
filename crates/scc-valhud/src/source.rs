//! Port of apps/valhud/valhud/source.py: the live feed: match data POSTed to
//! /api/ingest by whatever reads the game (the screen reader, the Riot
//! Client, another tool), merged into one state.

use crate::game;
use parking_lot::Mutex;
use scc_core::util::{get, now};
use serde_json::{json, Map, Value};

pub struct FeedInner {
    pub state: Value,
    pub received_at: f64,
    pub count: u64,
    /// name -> last time it sent something (in the order first seen)
    pub sources: Vec<(String, f64)>,
}

pub struct LiveFeed {
    pub inner: Mutex<FeedInner>,
}

impl Default for LiveFeed {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveFeed {
    pub fn new() -> LiveFeed {
        LiveFeed { inner: Mutex::new(FeedInner { state: game::empty_state(), received_at: 0.0, count: 0, sources: vec![] }) }
    }

    /// `apply(update)`.
    pub fn apply(&self, update: &Value) -> Result<(), String> {
        if !update.is_object() {
            return Err("Expected a JSON object".into());
        }
        let mut f = self.inner.lock();
        if scc_core::pyjson::truthy(get(update, "reset")) {
            f.state = game::empty_state();
        }
        game::merge_in(&mut f.state, update);
        let t = now();
        if get(update, "source").as_str() != Some("riot") {
            // (the Riot Client only sends the map, every few seconds, whether
            // the match is being read or not: it doesn't make the HUD's data live)
            f.received_at = t;
        }
        f.count += 1;
        let src = match get(update, "source") {
            v if scc_core::pyjson::truthy(v) => scc_core::pyjson::py_str(v),
            _ => "unnamed".to_string(),
        };
        match f.sources.iter_mut().find(|(k, _)| *k == src) {
            Some(e) => e.1 = t,
            None => f.sources.push((src, t)),
        }
        Ok(())
    }

    /// `fetch()`: the state, "connected" set by how long ago data came.
    pub fn fetch(&self, live_timeout: f64) -> Value {
        let mut f = self.inner.lock();
        let c = now() - f.received_at < live_timeout;
        f.state["connected"] = json!(c);
        f.state.clone()
    }

    /// `self.state` (as it is, no "connected" update).
    pub fn state(&self) -> Value {
        self.inner.lock().state.clone()
    }

    pub fn with_state<R>(&self, f: impl FnOnce(&Value) -> R) -> R {
        f(&self.inner.lock().state)
    }

    pub fn info(&self) -> Value {
        let f = self.inner.lock();
        let t = now();
        let sources: Map<String, Value> =
            f.sources.iter().map(|(k, v)| (k.clone(), json!(scc_valreader::np::round_nd(t - v, 1)))).collect();
        json!({"updates": f.count,
               "age": if f.received_at != 0.0 { json!(scc_valreader::np::round_nd(t - f.received_at, 1)) } else { Value::Null },
               "sources": sources})
    }
}

/// `float(cfg.get("live_timeout") or 10)`.
pub fn live_timeout(cfg: &Value) -> f64 {
    let v = get(cfg, "live_timeout");
    if scc_core::pyjson::truthy(v) {
        scc_core::util::float(v, 10.0)
    } else {
        10.0
    }
}
