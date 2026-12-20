//! Port of apps/lolhud/lolhud/startpick.py: the start screen's memory: which
//! client this PC last opened (GFX Controller or Observer Client) and
//! whether to skip the screen and open it again next time. Saved in
//! start.json next to the app's other settings.
//!
//! ```text
//! GET  /api/start            -> {"last": "gfx" | "observer" | null, "auto": false}
//! POST /api/start            {"last": "observer"} and/or {"auto": true}
//! GET  /start                -> 302 to /control or /observer when auto is on and a
//!                               client was picked before; /start?pick=1 always shows it
//! ```

use parking_lot::Mutex;
use scc_core::http::{Req, Resp};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

static LOCK: Mutex<()> = Mutex::new(());

fn page(last: &str) -> Option<&'static str> {
    match last {
        "gfx" => Some("/control"),
        "observer" => Some("/observer"),
        _ => None,
    }
}

fn path(data_dir: &Path) -> PathBuf {
    data_dir.join("start.json")
}

pub fn clean(s: &Value) -> Value {
    let last = s.get("last").and_then(Value::as_str).filter(|l| page(l).is_some());
    json!({"last": last, "auto": s.get("auto") == Some(&Value::Bool(true))})
}

pub fn load(data_dir: &Path) -> Value {
    let saved = std::fs::read_to_string(path(data_dir)).ok().and_then(|t| scc_core::pyjson::loads(&t).ok());
    let mut d = json!({"last": null, "auto": false});
    if let Some(Value::Object(o)) = saved {
        for (k, v) in o {
            d[k.as_str()] = v;
        }
    }
    clean(&d)
}

pub fn save(data_dir: &Path, change: &Value) -> std::io::Result<Value> {
    let _g = LOCK.lock();
    let mut s = load(data_dir);
    if let Some(o) = change.as_object() {
        for (k, v) in o {
            if k == "last" || k == "auto" {
                s[k.as_str()] = v.clone();
            }
        }
    }
    let s = clean(&s);
    std::fs::create_dir_all(data_dir)?;
    scc_core::safefile::write_json_plain(&path(data_dir), &s, Some(2))?;
    Ok(s)
}

/// `skip_to(data_dir, query)`: the client page /start should open straight
/// away, or None to show the screen.
pub fn skip_to(data_dir: &Path, query: &str) -> Option<&'static str> {
    if scc_core::http::parse_qs(query).contains_key("pick") {
        return None;
    }
    let s = load(data_dir);
    if s["auto"] == true {
        page(s["last"].as_str().unwrap_or(""))
    } else {
        None
    }
}

fn send(status: u16, out: &Value) -> Resp {
    Resp::new(status)
        .header("Content-Type", "application/json")
        .header("Cache-Control", "no-store")
        .body(scc_core::pyjson::dumps(out))
}

/// `handle(req, method, path, data_dir)`: answers /api/start, and /start
/// when it should skip ahead.
pub fn handle(req: &Req, data_dir: &Path) -> Option<Resp> {
    if req.method == "GET" && req.path == "/start" {
        let target = skip_to(data_dir, &req.query)?;
        return Some(Resp::new(302).header("Location", target).header("Cache-Control", "no-store").header("Content-Length", "0"));
    }
    if req.path != "/api/start" || !(req.method == "GET" || req.method == "POST") {
        return None;
    }
    if req.method == "POST" && !scc_shared::remoteaccess::is_local(&req.client) {
        return Some(send(403, &json!({"error": "Only this PC can change this"})));
    }
    let r = if req.method == "POST" {
        let body = if req.body.is_empty() { Ok(Value::Object(Map::new())) } else { req.json() };
        match body {
            Ok(b) => save(data_dir, if b.is_object() { &b } else { &Value::Null }).map_err(|e| e.to_string()),
            Err(e) => Err(e),
        }
    } else {
        Ok(load(data_dir))
    };
    Some(match r {
        Ok(v) => send(200, &v),
        Err(e) => send(400, &json!({"error": e})),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // (test_startpick.py StartPickTest: the screen's memory; the routes
    // themselves are in difftest/lol-pages.json)
    #[test]
    fn defaults_show_the_screen() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(load(d.path()), json!({"last": null, "auto": false}));
        assert_eq!(skip_to(d.path(), ""), None);
    }

    #[test]
    fn auto_opens_the_last_client() {
        let d = tempfile::tempdir().unwrap();
        save(d.path(), &json!({"last": "observer", "auto": true})).unwrap();
        assert_eq!(skip_to(d.path(), ""), Some("/observer"));
        save(d.path(), &json!({"last": "gfx"})).unwrap();
        assert_eq!(skip_to(d.path(), ""), Some("/control"));
        assert!(d.path().join("start.json").exists());
    }

    #[test]
    fn change_client_link_always_shows_it() {
        let d = tempfile::tempdir().unwrap();
        save(d.path(), &json!({"last": "gfx", "auto": true})).unwrap();
        assert_eq!(skip_to(d.path(), "pick=1"), None);
    }

    #[test]
    fn auto_without_a_last_client_shows_it() {
        let d = tempfile::tempdir().unwrap();
        save(d.path(), &json!({"auto": true})).unwrap();
        assert_eq!(skip_to(d.path(), ""), None);
    }

    #[test]
    fn bad_values_are_ignored() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(save(d.path(), &json!({"last": "hacker", "auto": "yes", "x": 1})).unwrap(), json!({"last": null, "auto": false}));
    }
}
