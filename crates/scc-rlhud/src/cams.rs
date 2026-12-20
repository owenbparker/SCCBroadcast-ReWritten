//! Port of apps/rlhud/rlhud/cams.py: player webcams on the HUD.
//!
//! Each player can run the SCC Player Cam app on their PC, pick Rocket
//! League and enter their in-game name. Their cam connects straight to the
//! overlay over the local network (WebRTC, peer to peer); this app only
//! passes the connection messages between the cam and the overlays
//! (scc_shared's [`CamHub`]).
//!
//! A player's cam can also be a link (a VDO.Ninja view link, say) typed in
//! the control panel beside their in-game name; a link takes over from
//! their Player Cam.
//!
//! A cam is matched to a player in the match by their account first (Player
//! Cam finds the Epic / Steam account playing on its PC and sends it as the
//! Stats API writes it, "Epic|<id>|0"), then by name (the game's own name,
//! or the name the HUD shows them as), and the overlay shows the cam of the
//! player the observer is spectating.
//!
//! (The name travels as "riot_id", the field Player Cam's VALORANT mode uses.)

use regex::Regex;
use scc_core::log::Log;
use scc_core::pyjson::{py_str, truthy};
use scc_shared::cams::CamHub;
pub use scc_shared::cams::{GONE_AFTER, LONG_POLL};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};
use unicode_normalization::UnicodeNormalization;

/// `normalise(text)`.
pub fn normalise(text: &str) -> String {
    let ascii: String = text.nfkd().filter(|c| c.is_ascii()).collect();
    ascii.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

fn text_of(v: Option<&Value>) -> String {
    match v {
        Some(x) if truthy(x) => py_str(x),
        _ => String::new(),
    }
}

/// `clean_cam_name(text)`: a cam's name: the player's in-game name; an error when empty.
pub fn clean_cam_name(text: Option<&Value>) -> Result<String, String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let t = text_of(text);
    let name = RE.get_or_init(|| Regex::new(r"\s+").unwrap()).replace_all(&t, " ").trim().to_string();
    if name.is_empty() || name.chars().count() > 32 {
        return Err("Enter your in-game name".into());
    }
    Ok(name)
}

/// `clean_account(text)`: a player's account as the Stats API writes it
/// ("Epic|<id>|0", "Steam|<steamid64>|0"); "" when it isn't one.
pub fn clean_account(text: Option<&Value>) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let t = text_of(text).trim().to_string();
    if RE.get_or_init(|| Regex::new(r"(?i)^(epic|steam)\|[0-9a-z]{1,64}\|\d{1,2}$").unwrap()).is_match(&t) {
        t
    } else {
        String::new()
    }
}

/// `match_players(cam_names, players, accounts)`: {cam name: {"team",
/// "slot", "name"}} for the cams that are a player in the match. players:
/// [{"team": 0|1, "slot": 1.., "name", "also": [names], "id": their
/// account}]; accounts: [(cam name, account)] (matched first).
pub fn match_players(cam_names: &[String], players: &[Value], accounts: &[(String, String)]) -> Map<String, Value> {
    let mut out = Map::new();
    let mut taken: HashSet<String> = HashSet::new();
    let k = |p: &Value| scc_core::pyjson::dumps(&json!([p.get("team"), p.get("slot")]));
    let who = |p: &Value| json!({"team": p["team"], "slot": p["slot"], "name": p.get("name").cloned().unwrap_or(Value::Null)});
    for (cam, account) in accounts {
        if account.is_empty() || !cam_names.contains(cam) {
            continue;
        }
        for p in players {
            let key = k(p);
            if !taken.contains(&key) && text_of(p.get("id")).to_lowercase() == account.to_lowercase() {
                out.insert(cam.clone(), who(p));
                taken.insert(key);
                break;
            }
        }
    }
    for cam in cam_names {
        if out.contains_key(cam) {
            continue;
        }
        let key = normalise(cam);
        if key.is_empty() {
            continue;
        }
        for p in players {
            let pk = k(p);
            if taken.contains(&pk) {
                continue;
            }
            let mut names: Vec<Value> = vec![p.get("name").cloned().unwrap_or(Value::Null)];
            if let Some(also) = p.get("also").and_then(Value::as_array) {
                names.extend(also.iter().cloned());
            }
            if names.iter().any(|n| truthy(n) && normalise(&py_str(n)) == key) {
                out.insert(cam.clone(), who(p));
                taken.insert(pk);
                break;
            }
        }
    }
    out
}

/// The host of a web address as `urlparse(text).hostname` has it (lower
/// case), or None; Err where urlparse raises.
fn hostname(url: &str) -> Result<(String, Option<String>), ()> {
    let (scheme, rest) = match url.find(':') {
        Some(i)
            if i > 0
                && url[..i].chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
                && url[..i].chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) =>
        {
            (url[..i].to_lowercase(), &url[i + 1..])
        }
        _ => (String::new(), url),
    };
    let Some(after) = rest.strip_prefix("//") else { return Ok((scheme, None)) };
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let netloc = &after[..end];
    if netloc.contains('[') != netloc.contains(']') {
        return Err(()); // ("Invalid IPv6 URL")
    }
    let host = netloc.rsplit('@').next().unwrap_or("");
    let host = if let Some(h) = host.strip_prefix('[') { h.split(']').next().unwrap_or("") } else { host.split(':').next().unwrap_or("") };
    let host = host.to_lowercase();
    Ok((scheme, if host.is_empty() { None } else { Some(host) }))
}

/// `clean_link(text)`: a cam link as typed ("vdo.ninja/?view=abc" or a full
/// address) -> "https://vdo.ninja/?view=abc"; "" when it isn't a web address.
pub fn clean_link(text: Option<&Value>) -> String {
    let mut t = text_of(text).trim().to_string();
    if t.is_empty() {
        return String::new();
    }
    if !t.contains("://") {
        t = format!("https://{}", t);
    }
    match hostname(&t) {
        Ok((scheme, Some(host))) if (scheme == "http" || scheme == "https") && host.contains('.') => t,
        _ => String::new(),
    }
}

/// `cam_links(entries, players)`: the cam links typed in the control panel,
/// each beside a player's in-game name (config cams.links): [{"name", "link", "player"}].
pub fn cam_links(entries: &Value, players: &[Value]) -> Vec<Value> {
    let mut rows: Vec<(String, String)> = Vec::new();
    if let Some(list) = entries.as_array() {
        for e in list {
            if !e.is_object() {
                continue;
            }
            let Ok(name) = clean_cam_name(e.get("name")) else { continue };
            rows.push((name, clean_link(e.get("link"))));
        }
    }
    let names: Vec<String> = rows.iter().map(|r| r.0.clone()).collect();
    let matched = match_players(&names, players, &[]);
    rows.into_iter()
        .map(|(name, link)| {
            let player = matched.get(&name).cloned().unwrap_or(Value::Null);
            json!({"name": name, "link": link, "player": player})
        })
        .collect()
}

/// A cam's identity: the player's in-game name, and their account when
/// Player Cam found it (Python's `_name` and `_account`).
#[derive(Clone, Debug, PartialEq)]
pub struct Who {
    pub name: String,
    pub account: String,
}

/// `CamHub`: the shared hub with Rocket League's rules.
pub struct Hub {
    pub hub: CamHub<Who>,
    log: Arc<Log>,
}

impl Hub {
    pub fn new(log: Arc<Log>) -> Hub {
        let l = log.clone();
        Hub { hub: CamHub::new("overlay", move |w: &Who| l.info(format!("Player cam disconnected: {}", w.name))), log }
    }

    /// `poll(peer, name, label, wait, account)`: a cam or overlay checking
    /// in; waits up to `wait` seconds for messages. A cam passes its
    /// player's name ("" when it leaves). {"riot_id", "messages"}.
    pub fn poll(&self, peer: &str, name: Option<&Value>, label: Option<&Value>, wait: Option<&Value>, account: Option<&Value>) -> Result<Value, String> {
        if peer.is_empty() || peer.chars().count() > 64 {
            return Err("Bad peer id".into());
        }
        let wait = scc_shared::cams::wait_secs(wait, LONG_POLL)?;
        let log = self.log.clone();
        let (who, messages) = self.hub.poll(peer, wait, |st| {
            let Some(name) = name.filter(|n| !n.is_null()) else { return Ok(()) };
            let who = if truthy(name) { clean_cam_name(Some(name))? } else { String::new() };
            if !who.is_empty() {
                let key = normalise(&who);
                // one cam per player: the newest wins
                st.replace_where(peer, |w| normalise(&w.name) == key);
            }
            let was = st.ids.get(peer).map(|w| w.name.clone()).unwrap_or_default();
            if was != who {
                let lab = match label {
                    Some(l) if truthy(l) && !who.is_empty() => format!(" ({})", py_str(l)),
                    _ => String::new(),
                };
                log.info(format!(
                    "Player cam {}: {}{}",
                    if who.is_empty() { "left" } else { "connected" },
                    if who.is_empty() { was.clone() } else { who.clone() },
                    lab
                ));
            }
            if !who.is_empty() {
                st.ids.insert(peer, Who { name: who.clone(), account: clean_account(account) });
            } else {
                st.ids.remove(peer);
            }
            match label {
                Some(l) if !l.is_null() => {
                    let s: String = py_str(l).chars().take(60).collect();
                    st.labels.insert(peer, s);
                }
                _ => {
                    if who.is_empty() {
                        st.labels.remove(peer); // (a cam leaving)
                    }
                }
            }
            Ok(())
        })?;
        Ok(json!({"riot_id": who.map(|w| w.name), "messages": messages}))
    }

    pub fn send(&self, to: &str, sender: &str, data: &Value, ip: Option<&str>) -> Result<(), String> {
        self.hub.send(to, sender, data, ip)
    }

    /// `all_cams(players)`: every cam connected, with or without a name yet
    /// (the GFX Engine's Camera Control Room): [{"id", "riot_id", "label", "player"}].
    pub fn all_cams(&self, players: &[Value]) -> Vec<Value> {
        let live = self.hub.all_cams();
        let accounts: Vec<(String, String)> = self.hub.publishers().into_iter().map(|(_, w, _)| (w.name, w.account)).collect();
        let names: Vec<String> = live.iter().filter_map(|(_, w, _)| w.as_ref().map(|w| w.name.clone())).filter(|n| !n.is_empty()).collect();
        let matched = match_players(&names, players, &accounts);
        live.into_iter()
            .map(|(p, w, label)| {
                let n = w.map(|w| w.name).unwrap_or_default();
                let player = matched.get(&n).cloned().unwrap_or(Value::Null);
                json!({"id": p, "riot_id": n, "label": label, "player": player})
            })
            .collect()
    }

    /// `publishers(players)`: [{"id", "riot_id", "label", "account", "player": {"team", "slot", "name"} or None}].
    pub fn publishers(&self, players: &[Value]) -> Vec<Value> {
        let live = self.hub.publishers();
        let accounts: Vec<(String, String)> = live.iter().map(|(_, w, _)| (w.name.clone(), w.account.clone())).collect();
        let names: Vec<String> = live.iter().map(|(_, w, _)| w.name.clone()).collect();
        let matched = match_players(&names, players, &accounts);
        live.into_iter()
            .map(|(p, w, label)| {
                let player = matched.get(&w.name).cloned().unwrap_or(Value::Null);
                json!({"id": p, "riot_id": w.name, "label": label, "account": w.account, "player": player})
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // (tests/test_rl.py LookAndCamTests)
    #[test]
    fn cams_match_by_name() {
        let players = vec![json!({"team": 0, "slot": 1, "name": "DRALII", "also": ["Dralii!"]}), json!({"team": 1, "slot": 1, "name": "ATOMIC", "also": [""]})];
        let names: Vec<String> = ["dralii!", "atomic", "nobody"].iter().map(|s| s.to_string()).collect();
        assert_eq!(
            Value::Object(match_players(&names, &players, &[])),
            json!({"dralii!": {"team": 0, "slot": 1, "name": "DRALII"}, "atomic": {"team": 1, "slot": 1, "name": "ATOMIC"}})
        );
        let links = cam_links(&json!([{"name": "ATOMIC", "link": "vdo.ninja/?view=abc"}, {"name": "", "link": "x"}]), &players);
        assert_eq!(links, vec![json!({"name": "ATOMIC", "link": "https://vdo.ninja/?view=abc", "player": {"team": 1, "slot": 1, "name": "ATOMIC"}})]);
        let hub = Hub::new(Arc::new(Log::new("t")));
        hub.poll("cam1", Some(&json!("Atomic")), Some(&json!("C615")), Some(&json!(0)), None).unwrap();
        assert_eq!(hub.publishers(&players)[0]["player"]["name"], "ATOMIC");
        assert_eq!(clean_link(Some(&json!("localhost/x"))), "");
        assert_eq!(clean_link(Some(&json!("ftp://a.b"))), "");
    }

    #[test]
    fn cams_match_by_account_first() {
        let players = vec![
            json!({"team": 0, "slot": 1, "name": "DRALII", "also": [""], "id": "Epic|abc123|0"}),
            json!({"team": 1, "slot": 1, "name": "ATOMIC", "also": [""], "id": "Steam|76561198000000002|0"}),
        ];
        let hub = Hub::new(Arc::new(Log::new("t")));
        let z = json!(0);
        hub.poll("cam1", Some(&json!("Dralii (old name)")), Some(&json!("C615")), Some(&z), Some(&json!("Epic|ABC123|0"))).unwrap();
        hub.poll("cam2", Some(&json!("Atomic")), Some(&json!("C615")), Some(&z), Some(&json!("not an account"))).unwrap();
        let pubs = hub.publishers(&players);
        let by = |id: &str| pubs.iter().find(|p| p["id"] == id).unwrap().clone();
        assert_eq!(by("cam1")["player"]["name"], "DRALII");
        assert_eq!((by("cam2")["player"]["name"].as_str(), by("cam2")["account"].as_str()), (Some("ATOMIC"), Some("")));
        assert_eq!(hub.all_cams(&players)[0]["player"]["name"], "DRALII");
        assert_eq!(clean_account(Some(&json!("Steam|76561198000000002|0"))), "Steam|76561198000000002|0");
        assert_eq!(clean_account(Some(&json!("x|y"))), "");
        hub.poll("cam1", Some(&json!("")), None, Some(&z), None).unwrap(); // (leaving)
        assert_eq!(hub.publishers(&players).len(), 1);
        assert_eq!(hub.poll("", None, None, None, None).unwrap_err(), "Bad peer id");
        assert_eq!(hub.poll("v", Some(&json!("   ")), None, Some(&z), None).unwrap_err(), "Enter your in-game name");
    }
}
