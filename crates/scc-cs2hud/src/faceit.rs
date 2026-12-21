//! FACEIT match link: a FACEIT match room link (or match id) and the user's
//! FACEIT Data API key (developers.faceit.com, "Server side" key) give both
//! teams' names and players with their Steam IDs, so the HUD knows who plays
//! for whom from the first round, and the players' FACEIT nicknames.

use serde_json::{json, Value};

/// `https://www.faceit.com/en/cs2/room/1-abc.../scoreboard` or a bare id -> `1-abc...`.
pub fn match_id(text: &str) -> Option<String> {
    let t = text.trim();
    let part = t.split("/room/").nth(1).unwrap_or(t);
    let id = part.split(['/', '?', '#']).next().unwrap_or("").trim();
    let ok = id.len() >= 8 && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    ok.then(|| id.to_string())
}

/// The teams out of a Data API v4 match: `{teams: [{name, players: [{steamid, nickname, name}]}], maps, status}`.
pub fn teams_of(m: &Value) -> Value {
    let mut teams = Vec::new();
    for f in ["faction1", "faction2"] {
        let t = &m["teams"][f];
        let players: Vec<Value> = t["roster"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|p| {
                let sid = p["game_player_id"].as_str().unwrap_or("").trim().to_string();
                (sid.len() >= 15 && sid.chars().all(|c| c.is_ascii_digit())).then(|| {
                    json!({"steamid": sid, "nickname": p["nickname"].as_str().unwrap_or(""), "name": p["game_player_name"].as_str().unwrap_or("")})
                })
            })
            .collect();
        teams.push(json!({"name": t["name"].as_str().unwrap_or(""), "players": players}));
    }
    let maps: Vec<Value> = m["voting"]["map"]["pick"].as_array().cloned().unwrap_or_default();
    json!({"id": m["match_id"], "teams": teams, "maps": maps, "status": m["status"], "competition": m["competition_name"]})
}

/// The internet (system proxy), TLS with ring like the other parts.
#[allow(deprecated)] // (ring: no post-quantum key exchange; fine here)
fn web() -> &'static ureq::Agent {
    static A: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    A.get_or_init(|| {
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::Rustls)
            .unversioned_rustls_crypto_provider(std::sync::Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        ureq::Agent::config_builder().http_status_as_error(false).user_agent("SCC-CS2-HUD").tls_config(tls).build().new_agent()
    })
}

/// Fetches a match from the Data API.
pub fn fetch(id: &str, key: &str) -> Result<Value, String> {
    if key.trim().is_empty() {
        return Err("Add your FACEIT Data API key first (developers.faceit.com > App Studio > API keys, Server side)".into());
    }
    let url = format!("https://open.faceit.com/data/v4/matches/{id}");
    let resp = web()
        .get(&url)
        .header("Authorization", &format!("Bearer {}", key.trim()))
        .header("Accept", "application/json")
        .config()
        .timeout_global(Some(std::time::Duration::from_secs(10)))
        .build()
        .call()
        .map_err(|e| format!("FACEIT didn't answer: {e}"))?;
    let code = resp.status().as_u16();
    let body = resp.into_body().with_config().limit(8 << 20).read_to_vec().map_err(|e| e.to_string())?;
    match code {
        200 => serde_json::from_slice(&body).map_err(|e| format!("FACEIT's answer can't be read: {e}")),
        401 | 403 => Err("FACEIT refused the API key".into()),
        404 => Err("FACEIT has no match with that id".into()),
        c => Err(format!("FACEIT answered {c}")),
    }
}

/// Which FACEIT team is the Global left team: by name (either way round), else the first.
pub fn left_index(teams: &Value, left_name: &str, right_name: &str) -> usize {
    let n = |i: usize| teams[i]["name"].as_str().unwrap_or("").to_lowercase();
    let (l, r) = (left_name.trim().to_lowercase(), right_name.trim().to_lowercase());
    let like = |a: &str, b: &str| !a.is_empty() && !b.is_empty() && (a == b || a.contains(b) || b.contains(a));
    if like(&n(1), &l) || like(&n(0), &r) {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids() {
        assert_eq!(match_id("https://www.faceit.com/en/cs2/room/1-0d1e2f3a-aaaa-bbbb-cccc-1234567890ab/scoreboard").as_deref(), Some("1-0d1e2f3a-aaaa-bbbb-cccc-1234567890ab"));
        assert_eq!(match_id(" 1-0d1e2f3a-aaaa-bbbb-cccc-1234567890ab ").as_deref(), Some("1-0d1e2f3a-aaaa-bbbb-cccc-1234567890ab"));
        assert_eq!(match_id("../../etc"), None);
    }

    #[test]
    fn teams() {
        let m = json!({"match_id": "1-x", "status": "ONGOING", "voting": {"map": {"pick": ["de_mirage"]}},
            "teams": {"faction1": {"name": "team_Fuel", "roster": [{"nickname": "zz", "game_player_id": "76561198000000001", "game_player_name": "zulu"}, {"nickname": "bad", "game_player_id": ""}]},
                      "faction2": {"name": "St Clair Saints", "roster": [{"nickname": "aa", "game_player_id": "76561198000000002", "game_player_name": "alpha"}]}}});
        let t = teams_of(&m);
        assert_eq!(t["teams"][0]["players"].as_array().unwrap().len(), 1);
        assert_eq!(t["teams"][1]["players"][0]["steamid"], "76561198000000002");
        assert_eq!(left_index(&t["teams"], "St Clair Saints", "Fuel"), 1);
        assert_eq!(left_index(&t["teams"], "Fuel", ""), 0);
        assert_eq!(t["maps"][0], "de_mirage");
    }
}
