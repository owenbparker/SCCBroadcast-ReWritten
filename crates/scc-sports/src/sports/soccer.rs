//! Soccer: a clock that counts up past the 45 with the added time, goals,
//! cards, extra time and a shootout.

use crate::sport::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub struct Soccer;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub half_secs: u32,
    /// Each half of extra time; 0: none, a draw goes to penalties.
    pub et_secs: u32,
    /// Kicks each before sudden death.
    pub kicks: u32,
}

impl Default for Rules {
    fn default() -> Rules {
        Rules { half_secs: 2700, et_secs: 900, kicks: 5 }
    }
}

pub fn presets() -> Vec<(&'static str, &'static str, Rules)> {
    vec![
        ("full", "2 x 45, extra time", Rules::default()),
        ("no_et", "2 x 45, straight to penalties", Rules { et_secs: 0, ..Rules::default() }),
    ]
}

/// Added time can't run longer than this.
const MOST_ADDED: i64 = 60 * 60_000;
/// 1, 2: the halves; 3, 4: extra time; 5: penalties.
const PENS: u32 = 5;

impl Rules {
    /// What the clock says when this part starts, and when added time starts.
    fn span(&self, period: u32) -> (i64, i64) {
        let (h, e) = (1000 * i64::from(self.half_secs), 1000 * i64::from(self.et_secs));
        match period {
            1 => (0, h),
            2 => (h, 2 * h),
            3 => (2 * h, 2 * h + e),
            _ => (2 * h + e, 2 * h + 2 * e),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Team {
    pub score: i32,
    pub yellow: i32,
    pub red: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Core {
    pub period: u32,
    /// This part is over (HT, FT).
    pub over: bool,
    /// The added minutes on the board (+3); 0: none shown.
    pub added: i32,
    #[serde(flatten)]
    pub teams: Pair<Team>,
    pub kicks: Pair<Vec<bool>>,
    pub flash: Flash,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Clocks {
    pub game: Timer,
}

type St = State<Core, Clocks>;

impl Sport for Soccer {
    type Rules = Rules;
    type Core = Core;
    type Clocks = Clocks;

    fn clean(mut r: Rules) -> Rules {
        r.half_secs = r.half_secs.clamp(60, 3600);
        r.et_secs = r.et_secs.min(3600);
        r.kicks = r.kicks.clamp(1, 11);
        r
    }

    fn new_game(_: &Rules) -> St {
        State { core: Core { period: 1, ..Core::default() }, clocks: Clocks::default() }
    }

    /// ```text
    /// score / yellow / red   side, delta or value
    /// added                  value or delta: the added minutes on the board
    /// clock                  mode start / stop / toggle; set: ms; adjust: ms
    /// end                    this part is over: HT, FT (or, again: it isn't)
    /// period                 delta or value: 1, 2, 3 and 4 (extra time), 5 (penalties)
    /// kick                   side, goal true / false: a penalty in the shootout
    /// ```
    fn act(st: &mut St, a: &Act, r: &Rules, _: &Value) -> Result<Done, String> {
        let c = &mut st.core;
        match a.what() {
            "score" => {
                let side = a.side()?;
                let old = c.teams.get(side).score;
                let label = a.count(&mut c.teams.of(side).score, 99, "goals")?;
                if c.teams.get(side).score == old + 1 {
                    c.flash.play(side, "GOAL");
                }
                done(label)
            }
            "yellow" => done(a.count(&mut c.teams.of(a.side()?).yellow, 99, "yellow cards")?),
            "red" => done(a.count(&mut c.teams.of(a.side()?).red, 11, "red cards")?),
            "added" => {
                c.added = a.want(i64::from(c.added))?.clamp(0, 30) as i32;
                done(format!("added time +{}", c.added))
            }
            "clock" => {
                if c.period == PENS {
                    return Err("There's no clock in a shootout".into());
                }
                let (from, to) = r.span(c.period);
                let d = st.clocks.game.act(a, from, to + MOST_ADDED, false)?;
                if st.clocks.game.running {
                    c.over = false;
                }
                Ok(d)
            }
            "end" => {
                c.over = a.on(c.over);
                if c.over {
                    st.clocks.game.running = false;
                    c.added = 0;
                }
                done(if c.over { "whistle: it's over" } else { "not over" })
            }
            "period" => {
                let old = c.period;
                let mut want = a.want(i64::from(old))?.clamp(1, i64::from(PENS)) as u32;
                if r.et_secs == 0 && (want == 3 || want == 4) {
                    want = if want > old { PENS } else { 2 };
                }
                c.period = want;
                (c.over, c.added) = (false, 0);
                if want > old {
                    c.kicks = Pair::default();
                }
                st.clocks.game = Timer::at(if want == PENS { 0 } else { r.span(want).0 });
                done_clocks(name(want).1)
            }
            "kick" => {
                let (side, goal) = (a.side()?, a.0["goal"].as_bool().ok_or("goal must be true or false")?);
                if c.period != PENS {
                    return Err("Go to Penalties first".into());
                }
                if shootout_winner(&c.kicks, r.kicks as usize).is_some() {
                    return Err("The shootout is won".into());
                }
                let k = c.kicks.of(side);
                if k.len() >= 30 {
                    return Err("That's all the kicks there's room for".into());
                }
                k.push(goal);
                done(format!("{} penalty {}", side.key(), if goal { "scored" } else { "missed" }))
            }
            _ => unknown(a),
        }
    }

    fn advance(c: &mut Clocks, ms: i64) {
        c.game.up(ms, i64::MAX / 4);
    }
    fn running(c: &Clocks) -> bool {
        c.game.running
    }
    fn stop(c: &mut Clocks) {
        c.game.running = false;
    }

    fn swap(c: &mut Core) {
        c.teams.swap();
        c.kicks.swap();
        swap_side(&mut c.flash.side);
    }

    fn view(st: &St, r: &Rules) -> Value {
        let (c, k) = (&st.core, &st.clocks.game);
        let winner = if c.period == PENS { shootout_winner(&c.kicks, r.kicks as usize) } else { None };
        let team = |s: Side| {
            let t = c.teams.get(s);
            let kicks = c.kicks.get(s);
            json!({"score": t.score, "yellow": t.yellow, "red": t.red, "kicks": kicks,
                   "pens": if c.period == PENS { json!(kicks.iter().filter(|x| **x).count()) } else { json!("") }, "won": winner == Some(s)})
        };
        let (_, to) = r.span(c.period);
        let (short, long) = name(c.period);
        let pens = c.period == PENS;
        let text = match c.period {
            _ if !c.over => short,
            1 => "HT",
            2 => "FT",
            3 => "ET HT",
            4 => "AET",
            _ => "FT",
        };
        json!({"period": c.period, "period_text": text, "period_long": long, "over": c.over, "added": c.added,
               "clock": if pens { String::new() } else { clock_text(k.ms.min(to), false) },
               "stoppage": if !pens && k.ms > to { clock_text(k.ms - to, false) } else { String::new() },
               "in_added": !pens && k.ms > to, "pens": pens, "kicks": r.kicks,
               "flash": c.flash, "left": team(Side::Left), "right": team(Side::Right),
               "timers": {"clock": k.show(1, MOST_ADDED), "end": timer(to, 0, 0)}})
    }
}

fn name(period: u32) -> (&'static str, &'static str) {
    match period {
        1 => ("1ST", "1st half"),
        2 => ("2ND", "2nd half"),
        3 => ("ET1", "Extra time, 1st half"),
        4 => ("ET2", "Extra time, 2nd half"),
        _ => ("PENS", "Penalties"),
    }
}

pub fn buttons() -> Vec<Button> {
    let mut out = clock_buttons();
    out.extend(each_side("goal_{s}", "Goal: {s} team", "{short_{s}} GOAL\n{score_{s}}", json!({"do": "score", "delta": 1})));
    out.extend(each_side("goal_{s}_down", "Goal: {s} team -1", "{short_{s}} -1\n{score_{s}}", json!({"do": "score", "delta": -1})));
    out.extend(each_side("yellow_{s}", "Yellow card: {s} team", "{short_{s}} YEL\n{yellow_{s}}", json!({"do": "yellow", "delta": 1})));
    out.extend(each_side("red_{s}", "Red card: {s} team", "{short_{s}} RED\n{red_{s}}", json!({"do": "red", "delta": 1})));
    out.push(button("added_up", "Added time: 1 minute more", "ADDED +\n+{added}", json!({"do": "added", "delta": 1})));
    out.push(button("added_down", "Added time: 1 minute less", "ADDED -\n+{added}", json!({"do": "added", "delta": -1})));
    out.push(button("end", "Whistle: this half is over (HT, FT)", "WHISTLE\n{period}", json!({"do": "end", "on": true})).switch("game.over", json!({"do": "end", "on": false})));
    out.extend(each_side("kick_{s}_in", "Shootout: {s} team scores", "{short_{s}} PEN\nIN {pens_{s}}", json!({"do": "kick", "goal": true})));
    out.extend(each_side("kick_{s}_out", "Shootout: {s} team misses", "{short_{s}} PEN\nMISS", json!({"do": "kick", "goal": false})));
    out.push(button("pens", "Go to penalties", "PENS", json!({"do": "period", "value": 5})).lit("game.pens", json!(true)));
    out.extend(period_buttons());
    out.extend(last_buttons());
    out
}

pub const VARS: &[Var] = &[
    ("clock", "Game clock (45:00 in added time)", "game.clock"),
    ("stoppage", "How far into added time", "game.stoppage"),
    ("added", "Added minutes on the board", "game.added"),
    ("period", "Half (1ST, HT, FT...)", "game.period_text"),
    TEAM_VARS[0], TEAM_VARS[1], TEAM_VARS[2], TEAM_VARS[3],
    ("yellow_left", "Left team's yellow cards", "game.left.yellow"),
    ("yellow_right", "Right team's yellow cards", "game.right.yellow"),
    ("red_left", "Left team's red cards", "game.left.red"),
    ("red_right", "Right team's red cards", "game.right.red"),
    ("pens_left", "Left team's shootout goals", "game.left.pens"),
    ("pens_right", "Right team's shootout goals", "game.right.pens"),
    UNDO_VAR,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_and_added_time() {
        let mut t = Table::<Soccer>::new(Rules::default(), json!({}));
        t.ok(0.0, json!({"do": "clock", "mode": "start"}));
        assert_eq!(t.view(61.0)["clock"], "1:01");
        t.ok(2690.0, json!({"do": "added", "value": 3}));
        let v = t.view(2790.0);
        assert_eq!((&v["clock"], &v["stoppage"], &v["added"], &v["period_text"]), (&json!("45:00"), &json!("1:30"), &json!(3), &json!("1ST")));
        t.ok(2880.0, json!({"do": "end"}));
        let v = t.view(3000.0);
        assert_eq!((&v["period_text"], &v["running"], &v["added"]), (&json!("HT"), &json!(false), &json!(0)));
        t.ok(3000.0, json!({"do": "period", "delta": 1}));
        assert_eq!((&t.view(3000.0)["clock"], &t.view(3000.0)["period_text"]), (&json!("45:00"), &json!("2ND")));
        t.ok(3000.0, json!({"do": "clock", "adjust": -10_000}));
        assert_eq!(t.view(3000.0)["clock"], "45:00");
        t.ok(3000.0, json!({"do": "score", "side": "left", "delta": 1}));
        assert_eq!(t.view(3000.0)["flash"]["text"], "GOAL");
        t.ok(3000.0, json!({"do": "score", "side": "left", "delta": -1}));
        assert_eq!(t.view(3000.0)["flash"]["n"], 1);
    }

    #[test]
    fn a_shootout() {
        let mut t = Table::<Soccer>::new(Rules { et_secs: 0, ..Rules::default() }, json!({}));
        assert!(t.act(0.0, json!({"do": "kick", "side": "left", "goal": true})).is_err());
        t.all(0.0, &[json!({"do": "period", "value": 2}), json!({"do": "period", "delta": 1})]);
        assert_eq!((&t.view(0.0)["period_text"], &t.view(0.0)["clock"]), (&json!("PENS"), &json!("")));
        assert!(t.act(0.0, json!({"do": "clock", "mode": "start"})).is_err());
        for _ in 0..3 {
            t.ok(0.0, json!({"do": "kick", "side": "left", "goal": true}));
            t.ok(0.0, json!({"do": "kick", "side": "right", "goal": false}));
        }
        let v = t.view(0.0);
        assert_eq!((&v["left"]["pens"], &v["left"]["won"], &v["right"]["kicks"]), (&json!(3), &json!(true), &json!([false, false, false])));
        assert!(t.act(0.0, json!({"do": "kick", "side": "left", "goal": true})).is_err());
        t.ok(0.0, json!({"do": "undo"}));
        assert_eq!(t.view(0.0)["left"]["won"], false);
        t.ok(0.0, json!({"do": "period", "delta": -1}));
        assert_eq!(t.view(0.0)["period_text"], "2ND");
    }
}
