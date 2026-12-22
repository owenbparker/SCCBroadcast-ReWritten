//! The sports there are, and what each keeps in data/<folder>/config.json.

use crate::sport::{rules_of, AnyGame, Button, Game, Sport, Var};
use crate::sports::{baseball, basketball, football, hockey, soccer, volleyball};
use scc_core::store::JsonStore;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

pub struct Def {
    /// The part's key (registry.rs), also in front of its Companion controls.
    pub key: &'static str,
    pub folder: &'static str,
    pub title: &'static str,
    pub port: u16,
    /// (id, name, rules); the first is what a new install starts with.
    pub presets: fn() -> Vec<(&'static str, &'static str, Value)>,
    /// Rules a game can be played with, or why they can't be used.
    pub clean: fn(Value) -> Result<Value, String>,
    /// A saved game, or a new one.
    pub game: fn(&Value, Option<Value>) -> Box<dyn AnyGame>,
    /// What the scorebug shows, and other yes / no settings: (key, on to start with).
    pub show: &'static [(&'static str, bool)],
    pub options: &'static [(&'static str, bool)],
    pub buttons: fn() -> Vec<Button>,
    pub vars: &'static [Var],
}

fn json_rules<R: serde::Serialize>(list: Vec<(&'static str, &'static str, R)>) -> Vec<(&'static str, &'static str, Value)> {
    list.into_iter().map(|(id, name, r)| (id, name, serde_json::to_value(r).expect("rules"))).collect()
}

fn clean<S: Sport>(v: Value) -> Result<Value, String> {
    let r = serde_json::from_value::<S::Rules>(v).map_err(|e| format!("Those rules can't be used: {}", e))?;
    Ok(serde_json::to_value(S::clean(r)).expect("rules"))
}

fn game<S: Sport>(rules: &Value, saved: Option<Value>) -> Box<dyn AnyGame> {
    let st = saved.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_else(|| S::new_game(&rules_of::<S>(rules)));
    Box::new(Game::<S>::new(st))
}

pub static ALL: [Def; 6] = [
    Def {
        key: "bball",
        folder: "basketball",
        title: "Basketball",
        port: 8804,
        presets: || json_rules(basketball::presets()),
        clean: clean::<basketball::Basketball>,
        game: game::<basketball::Basketball>,
        // (the shot clock needs someone on it: off to start with)
        show: &[("bug", true), ("shot", false), ("fouls", true), ("timeouts", true), ("possession", true), ("logos", true)],
        options: &[("timeout_stops_clock", true)],
        buttons: basketball::buttons,
        vars: basketball::VARS,
    },
    Def {
        key: "football",
        folder: "football",
        title: "Football",
        port: 8805,
        presets: || json_rules(football::presets()),
        clean: clean::<football::Football>,
        game: game::<football::Football>,
        show: &[("bug", true), ("down", true), ("spot", true), ("play", true), ("timeouts", true), ("possession", true), ("logos", true)],
        options: &[("timeout_stops_clock", true)],
        buttons: football::buttons,
        vars: football::VARS,
    },
    Def {
        key: "soccer",
        folder: "soccer",
        title: "Soccer",
        port: 8806,
        presets: || json_rules(soccer::presets()),
        clean: clean::<soccer::Soccer>,
        game: game::<soccer::Soccer>,
        show: &[("bug", true), ("cards", true), ("added", true), ("logos", true)],
        options: &[],
        buttons: soccer::buttons,
        vars: soccer::VARS,
    },
    Def {
        key: "baseball",
        folder: "baseball",
        title: "Baseball",
        port: 8807,
        presets: || json_rules(baseball::presets()),
        clean: clean::<baseball::Baseball>,
        game: game::<baseball::Baseball>,
        show: &[("bug", true), ("pitches", true), ("logos", true)],
        options: &[],
        buttons: baseball::buttons,
        vars: baseball::VARS,
    },
    Def {
        key: "volley",
        folder: "volleyball",
        title: "Volleyball",
        port: 8808,
        presets: || json_rules(volleyball::presets()),
        clean: clean::<volleyball::Volleyball>,
        game: game::<volleyball::Volleyball>,
        show: &[("bug", true), ("sets", true), ("serve", true), ("timeouts", true), ("logos", true)],
        options: &[],
        buttons: volleyball::buttons,
        vars: volleyball::VARS,
    },
    Def {
        key: "hockey",
        folder: "hockey",
        title: "Hockey",
        port: 8809,
        presets: || json_rules(hockey::presets()),
        clean: clean::<hockey::Hockey>,
        game: game::<hockey::Hockey>,
        show: &[("bug", true), ("shots", true), ("power_play", true), ("logos", true)],
        options: &[("timeout_stops_clock", true), ("goal_adds_shot", true)],
        buttons: hockey::buttons,
        vars: hockey::VARS,
    },
];

pub fn by_key(key: &str) -> Option<&'static Def> {
    ALL.iter().find(|d| d.key == key)
}

impl Def {
    pub fn defaults(&self) -> Value {
        let on = |list: &[(&str, bool)]| Value::Object(list.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<Map<_, _>>());
        let (id, _, rules) = (self.presets)().swap_remove(0);
        json!({
            "http_host": "127.0.0.1",
            "http_port": self.port,
            // OBS / vMix on another PC show the scorebug: on from the start.
            "allow_network": true,
            // The two teams, as the GFX Engine's Global has them.
            "left": {"name": "", "short": "", "logo": "", "color": ""},
            "right": {"name": "", "short": "", "logo": "", "color": ""},
            "ruleset": id,
            "rules": rules,
            "show": on(self.show),
            "options": on(self.options),
            "gfx_engine": {"url": "", "name": "", "connected": false},
        })
    }

    /// The saved file over the defaults; a broken file is set aside, never thrown away.
    pub fn open(&self, path: &Path) -> JsonStore {
        if path.exists() && scc_core::safefile::load_json(path).filter(Value::is_object).is_none() {
            let mut aside = path.as_os_str().to_owned();
            aside.push(".broken");
            let _ = std::fs::rename(path, PathBuf::from(aside));
        }
        JsonStore::open(path, self.defaults(), &[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sport::fields;

    #[test]
    fn every_sports_buttons_work_and_only_name_what_there_is() {
        for d in &ALL {
            let cfg = d.defaults();
            let rules = &cfg["rules"];
            assert_eq!((d.clean)(rules.clone()).unwrap(), *rules, "{}", d.key);
            let mut g = (d.game)(rules, None);
            let state = json!({"config": cfg, "game": g.view(rules, 0.0), "names": {"left": "A", "right": "B"}});
            let at = |path: &str| path.split('.').try_fold(&state, |v, k| k.parse::<usize>().map_or_else(|_| v.get(k), |i| v.get(i)));
            for (name, _, path) in d.vars {
                assert!(at(path).is_some_and(|v| !v.is_object()), "{} {}: {}", d.key, name, path);
            }
            let buttons = (d.buttons)();
            for b in &buttons {
                assert_eq!(buttons.iter().filter(|x| x.id == b.id).count(), 1, "{} {} twice", d.key, b.id);
                for part in b.text.split('{').skip(1) {
                    let name = part.split('}').next().unwrap();
                    assert!(d.vars.iter().any(|v| v.0 == name), "{} {}: {}", d.key, b.id, b.text);
                }
                if let Some((path, _)) = &b.lit {
                    assert!(at(path).is_some(), "{} {}: {}", d.key, b.id, path);
                }
                for body in [Some(&b.body), b.off.as_ref()].into_iter().flatten().filter(|_| b.path == "/api/action") {
                    if let Err(e) = g.act(body, rules, &cfg["options"], 0.0) {
                        assert!(!e.starts_with("Unknown") && !e.contains("needed") && !e.contains("must be") && !e.contains(" is 1") && !e.contains("kind is"), "{} {}: {}", d.key, b.id, e);
                    }
                }
            }
            assert!(!fields(&g.view(rules, 0.0)).is_empty());
            // Saved and opened again: the same game.
            let saved = g.snapshot(1.0);
            assert_eq!((d.game)(rules, Some(saved.clone())).snapshot(9.0)["core"], saved["core"], "{}", d.key);
        }
        for (i, d) in ALL.iter().enumerate() {
            assert_eq!(d.port, 8804 + i as u16);
        }
    }
}
