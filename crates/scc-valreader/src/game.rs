//! Port of the parts of apps/valhud/valhud/game.py the reader uses: the
//! agents and weapons it recognises, the ultimate points each agent needs,
//! and the name lookups. (The game state, `merge` and the vMix fields are the
//! HUD server's.)

/// Agent folder names in web/hud/Resources/Agentes (KAY/O is "Kayo").
pub const AGENTS: [&str; 30] = [
    "Astra", "Breach", "Brimstone", "Chamber", "Clove", "Cypher", "Deadlock", "Fade", "Gekko", "Harbor", "Hush", "Iso",
    "Jett", "Kayo", "Killjoy", "Miks", "Neon", "Omen", "Phoenix", "Raze", "Reyna", "Sage", "Skye", "Sova", "Tejo", "Veto",
    "Viper", "Vyse", "Waylay", "Yoru",
];

/// Ultimate points needed (only a fallback: live data gives the real value).
pub const ULT_MAX: [(&str, i64); 30] = [
    ("Astra", 7), ("Breach", 8), ("Brimstone", 8), ("Chamber", 8), ("Clove", 8), ("Cypher", 6), ("Deadlock", 7),
    ("Fade", 8), ("Gekko", 8), ("Harbor", 7), ("Hush", 8), ("Iso", 7), ("Jett", 8), ("Kayo", 8), ("Killjoy", 9),
    ("Miks", 8), ("Neon", 8), ("Omen", 7), ("Phoenix", 6), ("Raze", 8), ("Reyna", 7), ("Sage", 8), ("Skye", 8),
    ("Sova", 8), ("Tejo", 8), ("Veto", 8), ("Viper", 9), ("Vyse", 8), ("Waylay", 8), ("Yoru", 8),
];

/// Weapon image names in web/hud/Resources/Armas, with their price (in
/// game.WEAPONS' order: the weapon matcher keeps the first best).
pub const WEAPONS: [(&str, i64); 20] = [
    ("Classic", 0), ("Shorty", 300), ("Frenzy", 450), ("Ghost", 500), ("Sheriff", 800), ("Stinger", 1100),
    ("Spectre", 1600), ("Bucky", 850), ("Judge", 1850), ("Bulldog", 2050), ("Guardian", 2250), ("Phantom", 2900),
    ("Vandal", 2900), ("Marshal", 950), ("Outlaw", 2400), ("Operator", 4700), ("Ares", 1600), ("Odin", 3200),
    ("Bandit", 600), ("Warden", 2900),
];

pub fn ult_max(agent: &str) -> Option<i64> {
    ULT_MAX.iter().find(|(a, _)| *a == agent).map(|(_, n)| *n)
}

pub fn is_weapon(name: &str) -> bool {
    WEAPONS.iter().any(|(w, _)| *w == name)
}

/// Our folder name for an agent, from whatever spelling a feed uses.
pub fn agent_name(text: &str) -> String {
    let t = text.trim();
    let low = t.to_lowercase();
    if let Some(a) = AGENTS.iter().find(|a| a.to_lowercase() == low) {
        return a.to_string();
    }
    match low.as_str() {
        "kay/o" | "kay-o" | "kayo" => "Kayo".into(),
        _ => t.to_string(),
    }
}

pub fn weapon_name(text: &str) -> String {
    let t = text.trim();
    let low = t.to_lowercase();
    if let Some((w, _)) = WEAPONS.iter().find(|(w, _)| w.to_lowercase() == low) {
        return w.to_string();
    }
    match low.as_str() {
        "melee" | "knife" => "Knife".into(),
        _ => t.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(agent_name(" kay/o "), "Kayo");
        assert_eq!(agent_name("jett"), "Jett");
        assert_eq!(agent_name("Nobody"), "Nobody");
        assert_eq!(weapon_name("melee"), "Knife");
        assert_eq!(weapon_name("vandal"), "Vandal");
        assert_eq!(ult_max("Killjoy"), Some(9));
    }
}
