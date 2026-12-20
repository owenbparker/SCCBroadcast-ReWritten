//! Port of apps/eafchud/eafchud/cams.py: player webcams on the EA FC overlay.
//!
//! One player a team plays at a time, so a cam belongs to a TEAM: each player
//! runs SCC Player Cam, picks EA FC, taps their team's logo and can type
//! their name. Their cam goes straight to the overlay (WebRTC); this app
//! passes the connection messages between the cam and the pages showing it
//! (/cam?box=left, /cam?box=right) with scc_shared's [`CamHub`], and keeps
//! track of which team each cam is. A team is known by its name, as Global
//! has it, so a cam stays with its team when Global's sides are swapped.

use regex::Regex;
use scc_core::log::Log;
use scc_core::pyjson::py_str;
use scc_shared::cams::CamHub;
pub use scc_shared::cams::{GONE_AFTER, LONG_POLL};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};

fn spaces() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"\s+").unwrap())
}

/// `str(x or "")`.
pub fn text(v: Option<&Value>) -> String {
    scc_shared::enginelink::or_str(v)
}

/// Python's `str.casefold()` (close enough: lower case, ß -> ss).
pub fn casefold(s: &str) -> String {
    s.to_lowercase().replace('ß', "ss")
}

/// A team's name as it's matched: lower case, spaces tidied.
pub fn team_key(name: &str) -> String {
    casefold(spaces().replace_all(name, " ").trim())
}

/// `team_key` of a JSON value (`str(name or "")`).
pub fn team_key_v(name: Option<&Value>) -> String {
    team_key(&text(name))
}

/// A player's name as typed ("" for none).
pub fn clean_name(t: &str) -> String {
    spaces().replace_all(t, " ").trim().chars().take(32).collect()
}

/// A cam's team: the team's name and the name its player typed.
#[derive(Clone, Debug, PartialEq)]
pub struct Team {
    pub team: String,
    pub name: String,
}

/// `CamHub`: the shared hub with EA FC's rule (one cam per team, the newest wins).
pub struct Hub {
    pub hub: CamHub<Team>,
    log: Arc<Log>,
}

impl Hub {
    pub fn new(log: Arc<Log>) -> Hub {
        let l = log.clone();
        Hub { hub: CamHub::new("page", move |t: &Team| l.info(format!("Player cam disconnected: {}", t.team))), log }
    }

    /// A cam or a viewer checking in; waits up to `wait` seconds for
    /// messages. A cam passes its team's name ("" when it leaves) and the
    /// name its player typed. `{"team", "messages"}`.
    pub fn poll(&self, peer: &str, team: Option<&Value>, name: Option<&Value>, label: Option<&Value>, wait: f64) -> Result<Value, String> {
        let log = self.log.clone();
        let (t, messages) = self.hub.poll(peer, wait, |st| {
            let Some(team) = team else { return Ok(()) };
            let key = team_key_v(Some(team));
            if !key.is_empty() {
                st.replace_where(peer, |t| team_key(&t.team) == key);
            }
            let was = st.ids.get(peer).cloned();
            if !key.is_empty() {
                let shown: String = spaces().replace_all(&py_str(team), " ").trim().chars().take(80).collect();
                let now = Team { team: shown, name: clean_name(&text(name)) };
                if was.as_ref().map(|w| team_key(&w.team) != key).unwrap_or(true) {
                    let mut line = format!("Player cam connected: {}", now.team);
                    if !now.name.is_empty() {
                        line.push_str(&format!(" ({})", now.name));
                    }
                    if let Some(l) = label.filter(|l| scc_core::pyjson::truthy(l)) {
                        line.push_str(&format!(", {}", py_str(l)));
                    }
                    log.info(line);
                }
                st.ids.insert(peer, now);
            } else {
                if let Some(w) = &was {
                    log.info(format!("Player cam left: {}", w.team));
                }
                st.ids.remove(peer);
            }
            match label {
                Some(l) => {
                    let l: String = py_str(l).chars().take(60).collect();
                    st.labels.insert(peer, l);
                }
                None if key.is_empty() => {
                    st.labels.remove(peer);
                }
                None => {}
            }
            Ok(())
        })?;
        Ok(json!({"team": t.map(|t| t.team), "messages": messages}))
    }

    /// A message for a peer (`ip`: where the sender is, as this app sees it).
    pub fn send(&self, to: &str, sender: &str, data: &Value, ip: Option<&str>) -> Result<(), String> {
        self.hub.send(to, sender, data, ip)
    }

    /// [{"id", "team", "name", "label"}] of the cams connected now, each with a team.
    pub fn publishers(&self) -> Vec<Value> {
        self.hub
            .publishers()
            .into_iter()
            .map(|(id, t, label)| json!({"id": id, "team": t.team, "name": t.name, "label": label}))
            .collect()
    }

    /// Every cam connected, with or without a team yet: [{"id", "team", "label"}].
    pub fn all_cams(&self) -> Vec<Value> {
        self.hub
            .all_cams()
            .into_iter()
            .map(|(id, t, label)| json!({"id": id, "team": t.map(|t| t.team).unwrap_or_default(), "label": label}))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hub() -> Hub {
        Hub::new(Arc::new(Log::new("test")))
    }

    // (tests/test_eafc.py HubTests)
    #[test]
    fn one_cam_per_team_the_newest_wins() {
        let h = hub();
        h.poll("a", Some(&json!("Fuel")), Some(&json!("Kai")), None, 0.0).unwrap();
        h.poll("b", Some(&json!(" fuel ")), Some(&json!("Max")), None, 0.0).unwrap();
        let p: Vec<(String, String)> = h.publishers().iter().map(|p| (p["id"].as_str().unwrap().into(), p["name"].as_str().unwrap().into())).collect();
        assert_eq!(p, vec![("b".to_string(), "Max".to_string())]);
        assert_eq!(h.poll("a", None, None, None, 0.0).unwrap()["messages"][0]["type"], "replaced");
    }

    #[test]
    fn leaving() {
        let h = hub();
        h.poll("a", Some(&json!("Fuel")), None, None, 0.0).unwrap();
        h.poll("a", Some(&json!("")), None, None, 0.0).unwrap();
        assert!(h.publishers().is_empty());
    }

    #[test]
    fn keys() {
        assert_eq!(team_key("  St.  Clair Saints "), "st. clair saints");
        assert_eq!(clean_name("  Max   Power "), "Max Power");
    }
}
