//! Baseball (and softball): the inning, the count, outs, runners, runs by
//! inning, hits, errors and pitches. There's no clock.

use crate::sport::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub struct Baseball;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub innings: u32,
}

impl Default for Rules {
    fn default() -> Rules {
        Rules { innings: 9 }
    }
}

pub fn presets() -> Vec<(&'static str, &'static str, Rules)> {
    vec![("nine", "9 innings", Rules::default()), ("seven", "7 innings", Rules { innings: 7 })]
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Team {
    /// By inning.
    pub runs: Vec<i32>,
    pub hits: i32,
    pub errors: i32,
    pub pitches: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Core {
    pub inning: u32,
    pub bottom: bool,
    /// The last half inning is over and the next hasn't had a pitch: MID 5, END 5.
    pub between: bool,
    pub over: bool,
    pub balls: u32,
    pub strikes: u32,
    pub outs: u32,
    /// Runners on 1st, 2nd and 3rd.
    pub bases: [bool; 3],
    /// The team that bats second: "right" (or "left").
    pub home: String,
    #[serde(flatten)]
    pub teams: Pair<Team>,
    pub flash: Flash,
}

type St = State<Core, ()>;

impl Core {
    fn batting(&self) -> Side {
        let home = Side::of(&self.home).unwrap_or(Side::Right);
        if self.bottom { home } else { home.other() }
    }
    fn count(&mut self) {
        (self.balls, self.strikes) = (0, 0);
    }
    fn pitch(&mut self) {
        let fielding = self.batting().other();
        self.teams.of(fielding).pitches += 1;
        self.between = false;
    }
    fn runs(&mut self, side: Side, n: i32) {
        let i = self.inning.max(1) as usize - 1;
        let r = &mut self.teams.of(side).runs;
        if r.len() <= i {
            r.resize(i + 1, 0);
        }
        r[i] = (r[i] + n).clamp(0, 99);
    }
    fn set_half(&mut self, inning: u32, bottom: bool) {
        (self.inning, self.bottom, self.outs, self.bases, self.over) = (inning.clamp(1, 30), bottom, 0, [false; 3], false);
        self.count();
        // (the inning has a number in the line score once the team bats)
        let side = self.batting();
        self.runs(side, 0);
    }
    fn next_half(&mut self) {
        if self.bottom {
            self.set_half(self.inning + 1, false);
        } else {
            self.set_half(self.inning, true);
        }
    }
    fn out(&mut self) {
        self.outs += 1;
        if self.outs >= 3 {
            self.next_half();
            self.between = true;
        }
    }
    /// The batter to first; runners only move when they're pushed.
    fn walk(&mut self) {
        self.count();
        match self.bases.iter().position(|on| !on) {
            Some(free) => self.bases[free] = true,
            None => self.runs(self.batting(), 1),
        }
    }
    /// The batter and every runner, `n` bases on. Gives the runs.
    fn advance(&mut self, n: usize) -> i32 {
        self.count();
        // (home is 0: the batter)
        let from = [true, self.bases[0], self.bases[1], self.bases[2]];
        self.bases = [false; 3];
        let mut runs = 0;
        for (i, _) in from.iter().enumerate().filter(|(_, on)| **on) {
            if i + n > 3 { runs += 1 } else { self.bases[i + n - 1] = true }
        }
        self.runs(self.batting(), runs);
        runs
    }
}

impl Sport for Baseball {
    type Rules = Rules;
    type Core = Core;
    type Clocks = ();

    fn clean(mut r: Rules) -> Rules {
        r.innings = r.innings.clamp(1, 20);
        r
    }

    fn new_game(_: &Rules) -> St {
        let mut c = Core { home: "right".into(), ..Core::default() };
        c.set_half(1, false);
        State { core: c, clocks: () }
    }

    /// ```text
    /// ball, strike, foul       a pitch (4 balls: a walk; 3 strikes: an out; the 3rd out: the other half)
    /// out                      kind batter (in play: a pitch, a new count) or runner (the count stays)
    /// hit                      bases 1-4: the batter and every runner move that far
    /// walk                     hit by pitch, intentional: the batter to 1st, runners pushed on
    /// error                    side: +1 (delta / value); the bases are set by hand
    /// score                    side, delta or value: runs this inning
    /// hits, pitches            side, delta or value
    /// base                     n 1-3, on: a runner there or not
    /// count                    balls, strikes, outs: any of them, set
    /// batter                   the next batter: a new count
    /// half                     delta 1 / -1, or value (the inning) and bottom
    /// home                     side: the team that bats second
    /// final                    on
    /// ```
    fn act(st: &mut St, a: &Act, _: &Rules, _: &Value) -> Result<Done, String> {
        let c = &mut st.core;
        let bat = c.batting();
        match a.what() {
            "ball" => {
                c.pitch();
                c.balls += 1;
                if c.balls < 4 {
                    return done(format!("ball {}-{}", c.balls, c.strikes));
                }
                c.walk();
                done("ball four: walk")
            }
            "strike" => {
                c.pitch();
                c.strikes += 1;
                if c.strikes < 3 {
                    return done(format!("strike {}-{}", c.balls, c.strikes));
                }
                c.count();
                c.out();
                c.flash.play(bat.other(), "STRIKEOUT");
                done("strikeout")
            }
            "foul" => {
                c.pitch();
                c.strikes = (c.strikes + 1).min(2);
                done(format!("foul {}-{}", c.balls, c.strikes))
            }
            "out" => {
                match a.text("kind") {
                    "batter" | "" => {
                        c.pitch();
                        c.count();
                    }
                    "runner" => {}
                    _ => return Err("kind is batter or runner".into()),
                }
                c.out();
                done("out")
            }
            "hit" => {
                let n = a.int("bases")?.unwrap_or(1);
                if !(1..=4).contains(&n) {
                    return Err("bases is 1 to 4".into());
                }
                c.pitch();
                c.teams.of(bat).hits += 1;
                let runs = c.advance(n as usize);
                let name = ["single", "double", "triple", "home run"][n as usize - 1];
                if n == 4 {
                    c.flash.play(bat, if runs == 4 { "GRAND SLAM" } else { "HOME RUN" });
                }
                done(name)
            }
            "walk" => {
                c.between = false;
                c.walk();
                done("batter to first")
            }
            "score" => {
                let side = a.side()?;
                let i = c.inning as usize - 1;
                let old = i64::from(*c.teams.get(side).runs.get(i).unwrap_or(&0));
                let new = a.want(old)?.clamp(0, 99);
                c.runs(side, (new - old) as i32);
                done(format!("{} runs this inning {}", side.key(), new))
            }
            "hits" => done(a.count(&mut c.teams.of(a.side()?).hits, 999, "hits")?),
            "error" => done(a.count(&mut c.teams.of(a.side()?).errors, 999, "errors")?),
            "pitches" => done(a.count(&mut c.teams.of(a.side()?).pitches, 999, "pitches")?),
            "base" => {
                let n = a.int("n")?.filter(|n| (1..=3).contains(n)).ok_or("n is 1, 2 or 3")? as usize;
                c.bases[n - 1] = a.on(c.bases[n - 1]);
                done(format!("{} base {}", nth(n as i64), if c.bases[n - 1] { "runner on" } else { "empty" }))
            }
            "count" => {
                let set = |k: &str, max: i64, v: &mut u32| -> Result<(), String> {
                    if let Some(n) = a.int(k)? {
                        *v = n.clamp(0, max) as u32;
                    }
                    Ok(())
                };
                set("balls", 3, &mut c.balls)?;
                set("strikes", 2, &mut c.strikes)?;
                set("outs", 2, &mut c.outs)?;
                done(format!("{}-{}, {} out", c.balls, c.strikes, c.outs))
            }
            "batter" => {
                c.count();
                done("new batter")
            }
            "half" => {
                match (a.int("value")?, a.int("delta")?) {
                    (Some(v), _) => c.set_half(v.clamp(1, 30) as u32, a.on(true)),
                    (None, Some(d)) if d > 0 => c.next_half(),
                    (None, Some(_)) if c.bottom => c.set_half(c.inning, false),
                    (None, Some(_)) if c.inning > 1 => c.set_half(c.inning - 1, true),
                    (None, Some(_)) => return Err("This is the first one".into()),
                    _ => return Err("delta or value is needed".into()),
                }
                c.between = false;
                done(half_text(c).to_lowercase())
            }
            "home" => {
                c.home = a.side()?.key().into();
                done(format!("{} bats second", c.home))
            }
            "final" => {
                c.over = a.on(c.over);
                done(if c.over { "final" } else { "not over" })
            }
            _ => unknown(a),
        }
    }

    fn swap(c: &mut Core) {
        c.teams.swap();
        swap_side(&mut c.home);
        swap_side(&mut c.flash.side);
    }

    fn view(st: &St, r: &Rules) -> Value {
        let c = &st.core;
        let bat = c.batting();
        let team = |s: Side| {
            let t = c.teams.get(s);
            json!({"score": t.runs.iter().sum::<i32>(), "line": t.runs, "hits": t.hits, "errors": t.errors, "pitches": t.pitches,
                   "batting": bat == s && !c.over && !c.between, "home": c.home == s.key()})
        };
        json!({"period": c.inning, "period_text": half_text(c), "period_long": half_text(c), "clock": "",
               "inning": c.inning, "bottom": c.bottom, "between": c.between, "over": c.over, "innings": r.innings,
               "balls": c.balls, "strikes": c.strikes, "count": format!("{}-{}", c.balls, c.strikes), "outs": c.outs,
               "base": c.bases, "batting": bat.key(), "home": c.home, "flash": c.flash,
               "left": team(Side::Left), "right": team(Side::Right), "timers": {}})
    }
}

fn half_text(c: &Core) -> String {
    match (c.over, c.between, c.bottom) {
        (true, ..) => "FINAL".into(),
        // (it's the half that just ended that's named)
        (_, true, true) => format!("MID {}", c.inning),
        (_, true, false) => format!("END {}", c.inning.saturating_sub(1)),
        (_, _, true) => format!("BOT {}", c.inning),
        _ => format!("TOP {}", c.inning),
    }
}

pub fn buttons() -> Vec<Button> {
    let mut out = vec![
        button("ball", "Pitch: ball (the 4th is a walk)", "BALL\n{count}", json!({"do": "ball"})),
        button("strike", "Pitch: strike (the 3rd is an out)", "STRIKE\n{count}", json!({"do": "strike"})),
        button("foul", "Pitch: foul", "FOUL\n{count}", json!({"do": "foul"})),
        button("out", "Out: the batter, in play", "OUT\n{outs} out", json!({"do": "out", "kind": "batter"})),
        button("out_runner", "Out: a runner (the count stays)", "RUNNER OUT\n{outs} out", json!({"do": "out", "kind": "runner"})),
    ];
    for (n, name) in [(1, "single"), (2, "double"), (3, "triple"), (4, "home run")] {
        out.push(button(format!("hit_{}", n), format!("Hit: {} (every runner moves {})", name, n), format!("{}\n{{inning}}", name.to_uppercase()), json!({"do": "hit", "bases": n})));
    }
    out.push(button("walk", "Batter to 1st (hit by pitch, intentional walk)", "TO 1ST\nHBP / IBB", json!({"do": "walk"})));
    for n in 1..=3 {
        let b = button(format!("base_{}", n), format!("Runner on {}", nth(n)), nth(n).to_uppercase(), json!({"do": "base", "n": n, "on": true}));
        out.push(Button { off: Some(json!({"do": "base", "n": n, "on": false})), ..b.lit(&format!("game.base.{}", n - 1), json!(true)) });
    }
    out.extend(each_side("run_{s}", "Run: {s} team +1", "{short_{s}} RUN\n{score_{s}}", json!({"do": "score", "delta": 1})));
    out.extend(each_side("run_{s}_down", "Run: {s} team -1", "{short_{s}} -1\n{score_{s}}", json!({"do": "score", "delta": -1})));
    out.extend(each_side("error_{s}", "Error: {s} team", "{short_{s}} ERR\n{errors_{s}}", json!({"do": "error", "delta": 1})));
    out.push(button("batter", "New batter (count 0-0)", "NEW\nBATTER", json!({"do": "batter"})));
    out.push(button("half_next", "Next half inning", "NEXT HALF\n{inning}", json!({"do": "half", "delta": 1})));
    out.push(button("half_back", "Back one half inning", "HALF BACK\n{inning}", json!({"do": "half", "delta": -1})));
    out.push(button("final", "Final", "FINAL", json!({"do": "final", "on": true})).switch("game.over", json!({"do": "final", "on": false})));
    out.push(show_button("pitches", "Scorebug: pitch count", "PITCHES\non air"));
    out.extend(last_buttons());
    out
}

pub const VARS: &[Var] = &[
    ("inning", "Inning (TOP 5, MID 5, FINAL...)", "game.period_text"),
    ("count", "Count (balls-strikes)", "game.count"),
    ("outs", "Outs", "game.outs"),
    TEAM_VARS[0], TEAM_VARS[1], TEAM_VARS[2], TEAM_VARS[3],
    ("hits_left", "Left team's hits", "game.left.hits"),
    ("hits_right", "Right team's hits", "game.right.hits"),
    ("errors_left", "Left team's errors", "game.left.errors"),
    ("errors_right", "Right team's errors", "game.right.errors"),
    ("pitches_left", "Left team's pitches", "game.left.pitches"),
    ("pitches_right", "Right team's pitches", "game.right.pitches"),
    UNDO_VAR,
];

#[cfg(test)]
mod tests {
    use super::*;

    fn game() -> Table<Baseball> {
        Table::new(Rules::default(), json!({}))
    }
    fn go(t: &mut Table<Baseball>, what: &[&str]) {
        for w in what {
            t.ok(0.0, json!({"do": w}));
        }
    }

    #[test]
    fn a_half_inning() {
        let mut t = game();
        go(&mut t, &["ball", "strike", "foul", "foul", "foul"]);
        let v = t.view(0.0);
        assert_eq!((&v["count"], &v["right"]["pitches"], &v["batting"]), (&json!("1-2"), &json!(5), &json!("left")));
        go(&mut t, &["strike"]);
        assert_eq!((&t.view(0.0)["count"], &t.view(0.0)["outs"]), (&json!("0-0"), &json!(1)));
        go(&mut t, &["hit", "ball", "ball", "ball", "ball"]);
        assert_eq!(t.view(0.0)["base"], json!([true, true, false]));
        t.ok(0.0, json!({"do": "hit", "bases": 2}));
        let v = t.view(0.0);
        assert_eq!((&v["base"], &v["left"]["score"], &v["left"]["hits"]), (&json!([false, true, true]), &json!(1), &json!(2)));
        go(&mut t, &["walk", "walk"]);
        assert_eq!((&t.view(0.0)["base"], &t.view(0.0)["left"]["score"]), (&json!([true, true, true]), &json!(2)));
        t.ok(0.0, json!({"do": "hit", "bases": 4}));
        assert_eq!((&t.view(0.0)["left"]["score"], &t.view(0.0)["flash"]["text"]), (&json!(6), &json!("GRAND SLAM")));
        go(&mut t, &["ball"]);
        t.ok(0.0, json!({"do": "out", "kind": "runner"}));
        assert_eq!((&t.view(0.0)["count"], &t.view(0.0)["outs"]), (&json!("1-0"), &json!(2)));
        go(&mut t, &["out"]);
        let v = t.view(0.0);
        assert_eq!((&v["period_text"], &v["outs"], &v["left"]["batting"], &v["right"]["line"]), (&json!("MID 1"), &json!(0), &json!(false), &json!([0])));
        go(&mut t, &["ball"]);
        assert_eq!((&t.view(0.0)["period_text"], &t.view(0.0)["batting"], &t.view(0.0)["left"]["pitches"]), (&json!("BOT 1"), &json!("right"), &json!(1)));
        go(&mut t, &["undo", "undo"]);
        assert_eq!((&t.view(0.0)["period_text"], &t.view(0.0)["outs"]), (&json!("TOP 1"), &json!(2)));
    }

    #[test]
    fn innings_line_score_and_swapped_sides() {
        let mut t = game();
        go(&mut t, &["out", "out", "out", "out", "out", "out"]);
        assert_eq!(t.view(0.0)["period_text"], "END 1");
        t.all(0.0, &[json!({"do": "half", "delta": 1}), json!({"do": "half", "delta": 1}), json!({"do": "score", "side": "left", "delta": 2})]);
        let v = t.view(0.0);
        assert_eq!((&v["period_text"], &v["left"]["line"], &v["right"]["line"]), (&json!("TOP 3"), &json!([0, 0, 2]), &json!([0, 0])));
        t.g.swap_sides();
        let v = t.view(0.0);
        assert_eq!((&v["batting"], &v["right"]["score"], &v["left"]["home"]), (&json!("right"), &json!(2), &json!(true)));
        t.ok(0.0, json!({"do": "half", "delta": -1}));
        assert_eq!(t.view(0.0)["period_text"], "BOT 2");
        t.ok(0.0, json!({"do": "final"}));
        assert_eq!(t.view(0.0)["period_text"], "FINAL");
        t.ok(0.0, json!({"do": "half", "value": 1, "on": false}));
        assert!(t.act(0.0, json!({"do": "half", "delta": -1})).is_err());
        assert!(t.act(0.0, json!({"do": "hit", "bases": 5})).is_err());
        assert!(t.act(0.0, json!({"do": "base", "n": 0})).is_err());
    }
}
