//! Volleyball: points, sets, the serve and timeouts. There's no clock.

use crate::sport::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub struct Volleyball;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub best_of: u32,
    pub points: i32,
    /// The deciding set.
    pub last_points: i32,
    pub win_by: i32,
    /// For each set.
    pub timeouts: i32,
}

/// Best of 5 to 25, the 5th to 15, two timeouts a set.
impl Default for Rules {
    fn default() -> Rules {
        Rules { best_of: 5, points: 25, last_points: 15, win_by: 2, timeouts: 2 }
    }
}

pub fn presets() -> Vec<(&'static str, &'static str, Rules)> {
    vec![("five", "Best of 5", Rules::default()), ("three", "Best of 3", Rules { best_of: 3, ..Rules::default() })]
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Team {
    pub score: i32,
    pub timeouts: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Core {
    /// The sets that are over: their points.
    pub sets: Vec<Pair<i32>>,
    #[serde(flatten)]
    pub teams: Pair<Team>,
    /// The team that serves, or "".
    pub serve: String,
    pub timeout: String,
    pub flash: Flash,
}

type St = State<Core, ()>;

impl Core {
    fn points_to_win(&self, r: &Rules) -> i32 {
        if self.sets.len() as u32 + 1 >= r.best_of { r.last_points } else { r.points }
    }
    /// Who has won the set that's on.
    fn set_won(&self, r: &Rules) -> Option<Side> {
        let to = self.points_to_win(r);
        Side::BOTH.into_iter().find(|s| {
            let (us, them) = (self.teams.get(*s).score, self.teams.get(s.other()).score);
            us >= to && us - them >= r.win_by
        })
    }
    /// Sets won, the one that's on included once it's won.
    fn sets_won(&self, s: Side, r: &Rules) -> u32 {
        let past = self.sets.iter().filter(|p| p.get(s) > p.get(s.other())).count() as u32;
        past + u32::from(self.set_won(r) == Some(s))
    }
    fn match_won(&self, r: &Rules) -> Option<Side> {
        Side::BOTH.into_iter().find(|s| self.sets_won(*s, r) > r.best_of / 2)
    }
}

impl Sport for Volleyball {
    type Rules = Rules;
    type Core = Core;
    type Clocks = ();

    fn clean(mut r: Rules) -> Rules {
        r.best_of = r.best_of.clamp(1, 7) | 1;
        r.points = r.points.clamp(1, 99);
        r.last_points = r.last_points.clamp(1, 99);
        r.win_by = r.win_by.clamp(1, 9);
        r.timeouts = r.timeouts.clamp(0, 9);
        r
    }

    fn new_game(r: &Rules) -> St {
        State { core: Core { teams: Pair::both(Team { score: 0, timeouts: r.timeouts }), ..Core::default() }, clocks: () }
    }

    /// ```text
    /// score        side, delta or value: a point (and the serve goes to that team)
    /// serve        side ("" for nobody), or nothing: the other team
    /// next_set     once a set is won
    /// set_back     the last set again, as it ended
    /// timeout, timeout_end
    /// ```
    fn act(st: &mut St, a: &Act, r: &Rules, _: &Value) -> Result<Done, String> {
        let c = &mut st.core;
        match a.what() {
            "score" => {
                let side = a.side()?;
                let old = c.teams.get(side).score;
                let new = a.want(i64::from(old))?.clamp(0, 99) as i32;
                // (typing the points in puts a set right: that always works)
                if new > old && a.int("value")?.is_none() && c.set_won(r).is_some() {
                    return Err("This set is over: go to the next one".into());
                }
                c.teams.of(side).score = new;
                if new > old {
                    c.serve = side.key().into();
                    c.timeout.clear();
                }
                if c.match_won(r) == Some(side) {
                    c.flash.play(side, "WINS THE MATCH");
                } else if c.set_won(r) == Some(side) && new > old {
                    c.flash.play(side, "WINS THE SET");
                }
                done(format!("{} points {}", side.key(), new))
            }
            "serve" => {
                c.serve = if a.0["side"].is_null() {
                    Side::of(&c.serve).map_or("left", |s| s.other().key()).into()
                } else if a.0["side"] == "" {
                    String::new()
                } else {
                    a.side()?.key().into()
                };
                done(format!("serve: {}", if c.serve.is_empty() { "nobody" } else { &c.serve }))
            }
            "next_set" => {
                if c.match_won(r).is_some() {
                    return Err("The match is over".into());
                }
                if c.set_won(r).is_none() {
                    return Err("This set isn't won yet".into());
                }
                c.sets.push(Pair { left: c.teams.left.score, right: c.teams.right.score });
                c.teams = Pair::both(Team { score: 0, timeouts: r.timeouts });
                c.serve.clear();
                c.timeout.clear();
                done(format!("set {}", c.sets.len() + 1))
            }
            "set_back" => {
                let p = c.sets.pop().ok_or("This is the first set")?;
                (c.teams.left.score, c.teams.right.score) = (p.left, p.right);
                done(format!("back to set {}", c.sets.len() + 1))
            }
            "timeout" => done(a.timeout(&mut c.teams.of(a.side()?).timeouts, &mut c.timeout)?.0),
            "timeout_end" => {
                c.timeout.clear();
                done("timeout over")
            }
            _ => unknown(a),
        }
    }

    fn swap(c: &mut Core) {
        c.teams.swap();
        c.sets.iter_mut().for_each(Pair::swap);
        swap_side(&mut c.serve);
        swap_side(&mut c.timeout);
        swap_side(&mut c.flash.side);
    }

    fn view(st: &St, r: &Rules) -> Value {
        let c = &st.core;
        let (set_won, match_won) = (c.set_won(r), c.match_won(r));
        let to = c.points_to_win(r);
        let team = |s: Side| {
            let t = c.teams.get(s);
            // One more point wins it.
            let point = set_won.is_none() && t.score + 1 >= to && t.score + 1 - c.teams.get(s.other()).score >= r.win_by;
            let text = match (point, c.sets_won(s, r) + 1 > r.best_of / 2) {
                (false, _) => "",
                (_, true) => "MATCH POINT",
                _ => "SET POINT",
            };
            json!({"score": t.score, "sets": c.sets_won(s, r), "line": c.sets.iter().map(|p| *p.get(s)).collect::<Vec<_>>(), "timeouts": t.timeouts,
                   "serve": c.serve == s.key(), "point": text, "won": match_won == Some(s), "timeout": c.timeout == s.key()})
        };
        let n = c.sets.len() + 1;
        json!({"period": n, "period_text": if match_won.is_some() { "FINAL".into() } else { format!("SET {}", n) }, "period_long": format!("Set {}", n), "clock": "",
               "set_over": set_won.is_some(), "over": match_won.is_some(), "best_of": r.best_of, "sets_to_win": r.best_of / 2 + 1, "to": to,
               "serve": c.serve, "timeout": c.timeout, "flash": c.flash, "left": team(Side::Left), "right": team(Side::Right), "timers": {}})
    }
}

pub fn buttons() -> Vec<Button> {
    let mut out = each_side("point_{s}", "Point: {s} team (and the serve)", "{short_{s}} +1\n{score_{s}}", json!({"do": "score", "delta": 1}));
    out.extend(each_side("point_{s}_down", "Point: {s} team -1", "{short_{s}} -1\n{score_{s}}", json!({"do": "score", "delta": -1})));
    for b in each_side("serve_{s}", "Serve: {s} team", "SERVE\n{short_{s}}", json!({"do": "serve"})) {
        let side = b.body["side"].clone();
        out.push(b.lit("game.serve", side));
    }
    out.push(button("next_set", "Next set (once this one is won)", "NEXT SET\n{set}", json!({"do": "next_set"})).lit("game.set_over", json!(true)));
    out.push(button("set_back", "Back to the last set", "SET BACK\n{set}", json!({"do": "set_back"})));
    out.extend(timeout_buttons());
    out.extend(last_buttons());
    out
}

pub const VARS: &[Var] = &[
    ("set", "Set (SET 3, FINAL)", "game.period_text"),
    TEAM_VARS[0], TEAM_VARS[1],
    ("score_left", "Left team's points", "game.left.score"),
    ("score_right", "Right team's points", "game.right.score"),
    ("sets_left", "Left team's sets", "game.left.sets"),
    ("sets_right", "Right team's sets", "game.right.sets"),
    ("timeouts_left", "Left team's timeouts left", "game.left.timeouts"),
    ("timeouts_right", "Right team's timeouts left", "game.right.timeouts"),
    UNDO_VAR,
];

#[cfg(test)]
mod tests {
    use super::*;

    fn set(t: &mut Table<Volleyball>, l: i32, r: i32) {
        t.all(0.0, &[json!({"do": "score", "side": "left", "value": l}), json!({"do": "score", "side": "right", "value": r})]);
    }

    #[test]
    fn a_match() {
        let mut t = Table::<Volleyball>::new(Rules::default(), json!({}));
        t.ok(0.0, json!({"do": "score", "side": "right", "delta": 1}));
        assert_eq!(t.view(0.0)["serve"], "right");
        assert!(t.act(0.0, json!({"do": "next_set"})).is_err());
        set(&mut t, 24, 24);
        assert_eq!(t.view(0.0)["left"]["point"], "");
        t.ok(0.0, json!({"do": "score", "side": "left", "delta": 1}));
        let v = t.view(0.0);
        assert_eq!((&v["left"]["point"], &v["left"]["sets"]), (&json!("SET POINT"), &json!(0)));
        t.ok(0.0, json!({"do": "timeout", "side": "left", "delta": -1}));
        t.ok(0.0, json!({"do": "score", "side": "left", "delta": 1}));
        let v = t.view(0.0);
        assert_eq!((&v["left"]["sets"], &v["set_over"], &v["timeout"], &v["flash"]["text"]), (&json!(1), &json!(true), &json!(""), &json!("WINS THE SET")));
        assert!(t.act(0.0, json!({"do": "score", "side": "right", "delta": 1})).is_err());
        t.ok(0.0, json!({"do": "next_set"}));
        let v = t.view(0.0);
        assert_eq!((&v["left"]["line"], &v["right"]["line"], &v["left"]["timeouts"], &v["period_text"]), (&json!([26]), &json!([24]), &json!(2), &json!("SET 2")));
        for (l, r) in [(20, 25), (10, 25), (25, 9)] {
            set(&mut t, l, r);
            t.ok(0.0, json!({"do": "next_set"}));
        }
        assert_eq!(t.view(0.0)["to"], 15);
        set(&mut t, 14, 12);
        assert_eq!(t.view(0.0)["left"]["point"], "MATCH POINT");
        t.ok(0.0, json!({"do": "score", "side": "left", "delta": 1}));
        let v = t.view(0.0);
        assert_eq!((&v["period_text"], &v["left"]["sets"], &v["left"]["won"]), (&json!("FINAL"), &json!(3), &json!(true)));
        assert!(t.act(0.0, json!({"do": "next_set"})).is_err());
        t.g.swap_sides();
        assert_eq!((&t.view(0.0)["right"]["sets"], &t.view(0.0)["right"]["line"]), (&json!(3), &json!([26, 20, 10, 25])));
        t.all(0.0, &[json!({"do": "undo"}), json!({"do": "set_back"})]);
        assert_eq!(t.view(0.0)["right"]["score"], 25);
    }
}
