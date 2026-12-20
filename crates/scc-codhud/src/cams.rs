//! Port of apps/codhud/codhud/cams.py: player webcams on the HUD.
//!
//! Each player can run the SCC Player Cam app on their PC, pick Call of Duty
//! and enter their in-game name. Their cam connects straight to the HUD over
//! the local network (WebRTC, peer to peer); this app only passes the
//! connection messages between the cam and the overlays (scc_shared's
//! [`CamHub`]).
//!
//! A cam is matched to a player on the scoreboards by name: the name read
//! off the scoreboard, or the player that name is linked to in the GFX
//! Engine's team rosters, or a cam picked by hand. A player's cam can also be
//! a link (a VDO.Ninja view link, say) typed on the Webcams page beside their
//! in-game name; a link takes over from their Player Cam.
//!
//! (The name travels as "riot_id", the field Player Cam's VALORANT mode uses.)

use crate::names::same_player;
use crate::py::repr_str;
use scc_core::log::Log;
use scc_core::pyjson::{py_str, truthy};
use scc_core::util::{get, s};
use scc_shared::cams::CamHub;
pub use scc_shared::cams::{GONE_AFTER, LONG_POLL};
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// `clean_cam_name(text)`: a cam's name: the player's in-game name ("Name",
/// or "Name#1234" with the Activision ID's number, which is dropped).
pub fn clean_cam_name(text: &str) -> Result<String, String> {
    // re.sub(r"\s*#.*$", "", text): from the first "#" (and the spaces before it) to the line's end
    let line_end = text.find('\n').unwrap_or(text.len());
    let cut = match text[..line_end].find('#') {
        Some(i) => {
            let before = text[..i].trim_end_matches(|c: char| c.is_whitespace() && c != '\n');
            // ("$" also matches before a final newline: the rest of a one-line text goes)
            let rest = &text[line_end..];
            if rest.is_empty() || rest == "\n" {
                format!("{}{}", before, rest)
            } else {
                format!("{}{}", before, rest)
            }
        }
        None => text.to_string(),
    };
    let name = cut.trim().to_string();
    if name.is_empty() || name.chars().count() > 32 {
        return Err("Enter your in-game name".into());
    }
    Ok(name)
}

/// `clean_cam_name(x)` of any JSON value (`str(x or "")`).
pub fn clean_cam_name_v(v: &Value) -> Result<String, String> {
    clean_cam_name(&s(v))
}

/// `clean_link(text)`: a cam link as typed ("vdo.ninja/?view=abc" or a full
/// address) -> "https://vdo.ninja/?view=abc"; "" when it isn't a web address.
pub fn clean_link(text: &str) -> String {
    let t = text.trim();
    if t.is_empty() {
        return String::new();
    }
    let full = if t.contains("://") { t.to_string() } else { format!("https://{}", t) };
    let Some((scheme, rest)) = full.split_once("://") else { return String::new() };
    let scheme_l = scheme.to_lowercase();
    if scheme_l != "http" && scheme_l != "https" {
        return String::new();
    }
    let netloc = rest.split(['/', '?', '#']).next().unwrap_or("");
    let hostport = netloc.rsplit('@').next().unwrap_or("");
    let host = if let Some(h) = hostport.strip_prefix('[') {
        h.split(']').next().unwrap_or("").to_string()
    } else {
        hostport.split(':').next().unwrap_or("").to_string()
    };
    let host = host.to_lowercase();
    if !host.is_empty() && host.contains('.') {
        full
    } else {
        String::new()
    }
}

/// A player on the scoreboards as the cams see them: {"team", "slot",
/// "name", "also": [the roster player's name and in-game ID it's linked to]}.
pub type Player = Value;

/// `match_players(cam_names, players, assign)`: {cam name: {"team", "slot",
/// "name"}} for the cams that are a player on the scoreboards. assign:
/// {player name: cam name} picked by hand, which wins.
pub fn match_players(cam_names: &[String], players: &[Player], assign: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    let mut taken: Vec<(Value, Value)> = Vec::new();
    for p in players {
        let pname = p.get("name").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        let cam = assign.get(pname.as_str()).filter(|v| truthy(v));
        if let Some(Value::String(cam)) = cam {
            if cam_names.contains(cam) && !out.contains_key(cam) {
                out.insert(cam.clone(), json!({"team": get(p, "team"), "slot": get(p, "slot"), "name": get(p, "name")}));
                taken.push((get(p, "team").clone(), get(p, "slot").clone()));
            }
        }
    }
    for cam in cam_names {
        if out.contains_key(cam) {
            continue;
        }
        for p in players {
            let k = (get(p, "team").clone(), get(p, "slot").clone());
            if taken.contains(&k) || !truthy(get(p, "name")) {
                continue;
            }
            let mut names: Vec<String> = vec![py_str(&p["name"])];
            if let Some(a) = p.get("also").and_then(Value::as_array) {
                names.extend(a.iter().filter(|n| truthy(n)).map(py_str));
            }
            if names.iter().filter(|n| !n.is_empty()).any(|n| same_player(cam, n)) {
                out.insert(cam.clone(), json!({"team": k.0, "slot": k.1, "name": p["name"]}));
                taken.push(k);
                break;
            }
        }
    }
    out
}

/// `cam_links(entries, players, assign, hidden)`: the cam links typed on the
/// Webcams page, each beside a player's in-game name: [{"riot_id" (the
/// name), "link", "player", "hidden"}] for the rows with a name.
pub fn cam_links(entries: &Value, players: &[Player], assign: &Value, hidden: &Value) -> Vec<Value> {
    let mut rows: Vec<Map<String, Value>> = Vec::new();
    for e in entries.as_array().into_iter().flatten() {
        if !e.is_object() {
            continue;
        }
        let raw = match e.get("name").filter(|v| truthy(v)) {
            Some(v) => v.clone(),
            None => e.get("riot_id").cloned().unwrap_or(Value::Null),
        };
        let Ok(name) = clean_cam_name_v(&raw) else { continue };
        let mut r = Map::new();
        r.insert("riot_id".into(), json!(name));
        r.insert("link".into(), json!(clean_link(&s(get(e, "link")))));
        rows.push(r);
    }
    let names: Vec<String> = rows.iter().map(|r| s(&r["riot_id"])).collect();
    let matched = match_players(&names, players, assign);
    let hidden: Vec<String> = hidden.as_array().into_iter().flatten().map(|h| py_str(h).to_lowercase()).collect();
    rows.into_iter()
        .map(|mut r| {
            let rid = s(&r["riot_id"]);
            r.insert("player".into(), matched.get(&rid).cloned().unwrap_or(Value::Null));
            r.insert("hidden".into(), json!(hidden.contains(&rid.to_lowercase())));
            Value::Object(r)
        })
        .collect()
}

/// `CamHub` for Call of Duty: a cam's identity is its player's in-game name.
pub struct Hub {
    pub hub: CamHub<String>,
    log: Arc<Log>,
}

impl Hub {
    pub fn new(log: Arc<Log>) -> Hub {
        let l = log.clone();
        Hub { hub: CamHub::new("overlay", move |rid: &String| l.info(format!("Player cam disconnected: {}", rid))), log }
    }

    /// `poll(peer, riot_id, label, wait)`: a cam or overlay checking in; a
    /// cam passes its player's name ("" when it leaves).
    pub fn poll(&self, peer: &str, riot_id: Option<&Value>, label: Option<&Value>, wait: f64) -> Result<Value, String> {
        let log = self.log.clone();
        let (rid, messages) = self.hub.poll(peer, wait, |st| {
            let Some(r) = riot_id.filter(|v| !v.is_null()) else { return Ok(()) };
            let rid = if truthy(r) { clean_cam_name_v(r)? } else { String::new() };
            if !rid.is_empty() {
                let low = rid.to_lowercase();
                st.replace_where(peer, |other| other.to_lowercase() == low);
            }
            let had = st.ids.get(peer).cloned().unwrap_or_default();
            let label_s = label.filter(|l| !l.is_null()).map(py_str);
            if had != rid {
                let who = if rid.is_empty() { had.clone() } else { rid.clone() };
                let extra = match (&label_s, rid.is_empty()) {
                    (Some(l), false) if !l.is_empty() => format!(" ({})", l),
                    _ => String::new(),
                };
                log.info(format!("Player cam {}: {}{}", if rid.is_empty() { "left" } else { "connected" }, who, extra));
            }
            if !rid.is_empty() {
                st.ids.insert(peer, rid.clone());
            } else {
                st.ids.remove(peer);
            }
            match label_s {
                Some(l) => st.labels.insert(peer, l.chars().take(60).collect()),
                None if rid.is_empty() => {
                    st.labels.remove(peer); // (a cam leaving)
                }
                None => {}
            }
            Ok(())
        })?;
        Ok(json!({"riot_id": rid, "messages": messages}))
    }

    pub fn send(&self, to: &str, sender: &str, data: &Value, ip: Option<&str>) -> Result<(), String> {
        self.hub.send(to, sender, data, ip)
    }

    /// `all_cams(players, assign)`: every cam connected, with or without a
    /// name yet: [{"id", "riot_id", "label", "player"}].
    pub fn all_cams(&self, players: &[Player], assign: &Value) -> Vec<Value> {
        let live = self.hub.all_cams();
        let names: Vec<String> = live.iter().filter_map(|(_, r, _)| r.clone().filter(|r| !r.is_empty())).collect();
        let matched = match_players(&names, players, assign);
        live.into_iter()
            .map(|(p, r, label)| {
                let rid = r.unwrap_or_default();
                json!({"id": p, "riot_id": rid, "label": label, "player": matched.get(&rid).cloned().unwrap_or(Value::Null)})
            })
            .collect()
    }

    /// `publishers(players, assign)`: [{"id", "riot_id", "label", "player"}].
    pub fn publishers(&self, players: &[Player], assign: &Value) -> Vec<Value> {
        let live = self.hub.publishers();
        let names: Vec<String> = live.iter().map(|(_, r, _)| r.clone()).collect();
        let matched = match_players(&names, players, assign);
        live.into_iter()
            .map(|(p, rid, label)| json!({"id": p, "riot_id": rid, "label": label, "player": matched.get(&rid).cloned().unwrap_or(Value::Null)}))
            .collect()
    }
}

/// `repr()` of a cam name for messages.
pub fn repr(name: &str) -> String {
    repr_str(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_links() {
        assert_eq!(clean_cam_name(" Shotzzy#1234567 ").unwrap(), "Shotzzy");
        assert!(clean_cam_name("  ").is_err());
        assert_eq!(clean_link("vdo.ninja/?view=abc"), "https://vdo.ninja/?view=abc");
        assert_eq!(clean_link("localhost"), "");
    }

    #[test]
    fn match_players_like_python() {
        let players = vec![
            json!({"team": "right", "slot": 2, "name": "SHOTZZY", "also": []}),
            json!({"team": "left", "slot": 4, "name": "BigR3aL", "also": ["Scrap", "BigR3aL"]}),
            json!({"team": "left", "slot": 1, "name": "Zett7abyte", "also": []}),
        ];
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let got = match_players(&names(&["Shotzzy", "Scrap", "someone"]), &players, &json!({}));
        assert_eq!(got["Shotzzy"]["slot"], 2);
        assert_eq!((got["Scrap"]["team"].clone(), got["Scrap"]["slot"].clone()), (json!("left"), json!(4)));
        assert!(!got.contains_key("someone"));
        let got = match_players(&names(&["Shotzzy", "someone"]), &players, &json!({"Zett7abyte": "someone"}));
        assert_eq!(got["someone"]["slot"], 1);
        let hub = Hub::new(Arc::new(Log::new("t")));
        hub.poll("cam1", Some(&json!("Scrap")), Some(&json!("C615")), 0.0).unwrap();
        let pubs = hub.publishers(&players, &json!({}));
        assert_eq!((pubs[0]["riot_id"].clone(), pubs[0]["player"]["name"].clone()), (json!("Scrap"), json!("BigR3aL")));
    }
}
