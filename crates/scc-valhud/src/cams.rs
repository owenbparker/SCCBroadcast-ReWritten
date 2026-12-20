//! Port of apps/valhud/valhud/cams.py: player webcams on the HUD.
//!
//! Each player can run the SCC Player Cam app on their PC, pick VALORANT and
//! enter their Riot ID. Their cam connects straight to the HUD (WebRTC, peer
//! to peer); this app only passes the connection messages between the cam
//! and the overlays (scc_shared's [`CamHub`]). A player's cam can also be a
//! link (a VDO.Ninja view link, say) typed in the control panel beside their
//! Riot ID; a link takes over from their Player Cam.
//!
//! A cam is matched to a player in the match by the name part of the Riot
//! ID ("leaf" of "leaf#NA1"), and the overlay shows the cam of the player the
//! observer is spectating.

use parking_lot::Mutex;
use scc_core::log::Log;
use scc_core::util::{get, now, s};
use scc_shared::cams::CamHub;
pub use scc_shared::cams::{GONE_AFTER, LONG_POLL};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

/// Seconds a cam keeps its player's seat while their name reads as someone else.
pub const SEAT_KEPT: f64 = 20.0;

/// `normalise(text)`: ASCII letters and digits, lower case, look-alikes
/// folded ("0" -> "o", "1" -> "l", ...).
pub fn normalise(text: &str) -> String {
    let ascii: String = text.nfkd().filter(|c| c.is_ascii()).collect();
    ascii
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .map(|c| match c {
            '0' => 'o',
            '1' => 'l',
            '5' => 's',
            '8' => 'b',
            other => other,
        })
        .collect()
}

/// `clean_riot_id(text)`: "  leaf #NA1 " -> "leaf#NA1"; an error when it isn't one.
pub fn clean_riot_id(text: &str) -> Result<String, String> {
    let t = text.trim();
    // re.sub(r"\s*#\s*", "#", ...)
    let mut out = String::new();
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '#' {
            while out.ends_with(char::is_whitespace) {
                out.pop();
            }
            out.push('#');
            while chars.peek().map(|c| c.is_whitespace()).unwrap_or(false) {
                chars.next();
            }
        } else {
            out.push(c);
        }
    }
    let (name, tag) = match out.split_once('#') {
        Some((n, t)) => (n.trim().to_string(), t.to_string()),
        None => (out.trim().to_string(), String::new()),
    };
    if name.is_empty() || name.chars().count() > 16 || tag.chars().count() > 5 || tag.is_empty() {
        return Err("Enter your Riot ID as Name#TAG".into());
    }
    Ok(format!("{}#{}", name, tag.trim()))
}

/// `name_matches(riot_name, player_name)`: is the player shown as
/// player_name the one with this Riot ID name? (a misread letter in longer
/// names, a team tag in front)
pub fn name_matches(riot_name: &str, player_name: &str) -> bool {
    let (a, b) = (normalise(riot_name), normalise(player_name));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let (la, lb) = (a.chars().count(), b.chars().count());
    if a == b || (la >= 3 && b.ends_with(&a) && lb - la <= 4) {
        return true;
    }
    la >= 5 && scc_valreader::difflib::ratio(&a, &b) >= 0.85
}

/// match_players' memory: Riot ID (lower case) -> (team, slot, when).
pub type SeatMemory = HashMap<String, (String, i64, f64)>;

/// `match_players(riot_ids, players, memory, now)`: {riot id: {"team",
/// "slot", "name"}} for the ids that are in the match. With a memory, a Riot
/// ID matched before keeps its seat for SEAT_KEPT seconds when its name
/// reads as something else for a moment.
pub fn match_players(riot_ids: &[String], players: &[Value], memory: Option<&mut SeatMemory>, at: Option<f64>) -> HashMap<String, Value> {
    let mut out: HashMap<String, Value> = HashMap::new();
    let mut taken: Vec<(String, i64)> = Vec::new();
    for exact in [true, false] {
        for rid in riot_ids {
            if out.contains_key(rid) {
                continue;
            }
            let name = rid.split('#').next().unwrap_or("");
            for p in players {
                let key = (s(get(p, "team")), get(p, "slot").as_i64().unwrap_or(0));
                let pname = s(get(p, "name"));
                let same = if exact { normalise(name) == normalise(&pname) } else { name_matches(name, &pname) };
                if !taken.contains(&key) && same && !normalise(name).is_empty() {
                    out.insert(rid.clone(), json!({"team": get(p, "team"), "slot": get(p, "slot"), "name": get(p, "name")}));
                    taken.push(key);
                    break;
                }
            }
        }
    }
    if let Some(memory) = memory {
        let t = at.unwrap_or_else(now);
        for rid in riot_ids {
            if let Some(o) = out.get(rid) {
                memory.insert(rid.to_lowercase(), (s(&o["team"]), o["slot"].as_i64().unwrap_or(0), t));
                continue;
            }
            let kept = memory.get(&rid.to_lowercase()).cloned();
            match kept {
                Some(k) if t - k.2 <= SEAT_KEPT => {
                    let key = (k.0.clone(), k.1);
                    let seat = players.iter().find(|p| get(p, "team") == k.0.as_str() && get(p, "slot").as_i64() == Some(k.1));
                    let Some(seat) = seat else { continue };
                    if taken.contains(&key) {
                        continue;
                    }
                    out.insert(rid.clone(), json!({"team": k.0, "slot": k.1, "name": get(seat, "name")}));
                    taken.push(key);
                }
                _ => {
                    memory.remove(&rid.to_lowercase());
                }
            }
        }
    }
    out
}

/// `clean_link(text)`: a cam link as typed -> "https://..."; "" when it
/// isn't a web address.
pub fn clean_link(text: &str) -> String {
    let t = text.trim();
    if t.is_empty() {
        return String::new();
    }
    let full = if t.contains("://") { t.to_string() } else { format!("https://{}", t) };
    let (scheme, rest) = match full.split_once("://") {
        Some(x) => x,
        None => return String::new(),
    };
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

/// `cam_links(entries, players, memory)`: the cam links typed in the control
/// panel: [{"riot_id", "link", "player"}] for the rows with a Riot ID.
pub fn cam_links(entries: &Value, players: &[Value], memory: Option<&mut SeatMemory>) -> Vec<Value> {
    let mut rows: Vec<Value> = Vec::new();
    for e in entries.as_array().into_iter().flatten() {
        if !e.is_object() {
            continue;
        }
        let Ok(rid) = clean_riot_id(&s(get(e, "riot_id"))) else { continue };
        rows.push(json!({"riot_id": rid, "link": clean_link(&s(get(e, "link")))}));
    }
    let ids: Vec<String> = rows.iter().map(|r| s(&r["riot_id"])).collect();
    let matched = match_players(&ids, players, memory, None);
    for r in rows.iter_mut() {
        let rid = s(&r["riot_id"]);
        r["player"] = matched.get(&rid).cloned().unwrap_or(Value::Null);
    }
    rows
}

/// `CamHub` for VALORANT: a cam's identity is its Riot ID.
pub struct Hub {
    pub hub: CamHub<String>,
    /// Riot ID -> the seat it last matched (match_players' memory)
    pub seats: Mutex<SeatMemory>,
    log: Arc<Log>,
}

impl Hub {
    pub fn new(log: Arc<Log>) -> Hub {
        let l = log.clone();
        Hub {
            hub: CamHub::new("overlay", move |rid: &String| l.info(format!("Player cam disconnected: {}", rid))),
            seats: Mutex::new(HashMap::new()),
            log,
        }
    }

    /// `poll(peer, riot_id, label, wait)`: a cam or overlay checking in.
    pub fn poll(&self, peer: &str, riot_id: Option<&Value>, label: Option<&Value>, wait: f64) -> Result<Value, String> {
        let log = self.log.clone();
        let (rid, messages) = self.hub.poll(peer, wait, |st| {
            let Some(r) = riot_id.filter(|r| !r.is_null()) else { return Ok(()) };
            let rid = if scc_core::pyjson::truthy(r) { clean_riot_id(&s(r))? } else { String::new() };
            if !rid.is_empty() {
                let low = rid.to_lowercase();
                st.replace_where(peer, |other| other.to_lowercase() == low);
            }
            let had = st.ids.get(peer).cloned().unwrap_or_default();
            if had != rid {
                let label_s = label.filter(|l| !l.is_null()).map(scc_core::pyjson::py_str).unwrap_or_default();
                log.info(format!(
                    "Player cam {}: {}{}",
                    if rid.is_empty() { "left" } else { "connected" },
                    if rid.is_empty() { had.clone() } else { rid.clone() },
                    if !label_s.is_empty() && !rid.is_empty() { format!(" ({})", label_s) } else { String::new() }
                ));
            }
            if !rid.is_empty() {
                st.ids.insert(peer, rid.clone());
            } else {
                st.ids.remove(peer);
            }
            match label.filter(|l| !l.is_null()) {
                Some(l) => st.labels.insert(peer, scc_core::pyjson::py_str(l).chars().take(60).collect()),
                None if rid.is_empty() => {
                    st.labels.remove(peer);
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

    /// `all_cams(players)`: every cam connected: [{"id", "riot_id", "label", "player"}].
    pub fn all_cams(&self, players: &[Value]) -> Vec<Value> {
        let live = self.hub.all_cams();
        let ids: Vec<String> = live.iter().filter_map(|(_, r, _)| r.clone()).filter(|r| !r.is_empty()).collect();
        let matched = match_players(&ids, players, None, None);
        live.into_iter()
            .map(|(p, rid, label)| {
                let rid = rid.unwrap_or_default();
                json!({"id": p, "riot_id": rid, "label": label, "player": matched.get(&rid).cloned().unwrap_or(Value::Null)})
            })
            .collect()
    }

    /// `publishers(players)`: [{"id", "riot_id", "label", "player"}].
    pub fn publishers(&self, players: &[Value]) -> Vec<Value> {
        let live = self.hub.publishers();
        let ids: Vec<String> = live.iter().map(|(_, r, _)| r.clone()).collect();
        let matched = {
            let mut seats = self.seats.lock();
            match_players(&ids, players, Some(&mut seats), None)
        };
        live.into_iter()
            .map(|(p, rid, label)| json!({"id": p, "riot_id": rid, "label": label, "player": matched.get(&rid).cloned().unwrap_or(Value::Null)}))
            .collect()
    }
}
