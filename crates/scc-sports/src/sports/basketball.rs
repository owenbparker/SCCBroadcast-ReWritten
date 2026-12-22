//! Basketball: the game and shot clocks, team fouls and the bonus, timeouts
//! and the possession arrow.

use crate::sport::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub struct Basketball;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub periods: u32,
    pub period_secs: u32,
    pub ot_secs: u32,
    pub shot_secs: u32,
    /// After an offensive rebound.
    pub shot_short_secs: u32,
    /// Team fouls in a period at which the other team's BONUS lights.
    pub bonus_at: u32,
    /// 0: no double bonus.
    pub double_bonus_at: u32,
    pub timeouts_first: i32,
    /// For the second half; -1: what's left of the first half's carries over.
    pub timeouts_second: i32,
    pub timeouts_ot: i32,
    /// Overtime's timeouts are added to what's left (else they replace it).
    pub ot_timeouts_add: bool,
}

/// FIBA.
impl Default for Rules {
    fn default() -> Rules {
        Rules {
            periods: 4,
            period_secs: 600,
            ot_secs: 300,
            shot_secs: 24,
            shot_short_secs: 14,
            bonus_at: 4,
            double_bonus_at: 0,
            timeouts_first: 2,
            timeouts_second: 3,
            timeouts_ot: 1,
            ot_timeouts_add: false,
        }
    }
}

impl Rules {
    fn period_ms(&self, period: u32) -> i64 {
        1000 * i64::from(if period > self.periods { self.ot_secs } else { self.period_secs })
    }
}

pub fn presets() -> Vec<(&'static str, &'static str, Rules)> {
    let ncaa = Rules { shot_secs: 30, shot_short_secs: 20, timeouts_first: 4, timeouts_second: -1, ot_timeouts_add: true, ..Rules::default() };
    vec![
        ("fiba", "FIBA", Rules::default()),
        ("ncaa_m", "NCAA men", Rules { periods: 2, period_secs: 1200, bonus_at: 7, double_bonus_at: 10, ..ncaa.clone() }),
        ("ncaa_w", "NCAA women", Rules { bonus_at: 5, ..ncaa }),
    ]
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Team {
    pub score: i32,
    pub fouls: i32,
    pub timeouts: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Core {
    pub period: u32,
    #[serde(flatten)]
    pub teams: Pair<Team>,
    /// The possession arrow: "left", "right" or "".
    pub arrow: String,
    /// The team whose timeout is on ("" once the clock starts).
    pub timeout: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Clocks {
    pub game: Timer,
    /// It runs with the game clock.
    pub shot_ms: i64,
    /// The shot clock is off: less game time was left than a new one needs.
    pub shot_blank: bool,
}

type St = State<Core, Clocks>;

fn full(r: &Rules, period: u32) -> Clocks {
    Clocks { game: Timer::at(r.period_ms(period)), shot_ms: 1000 * i64::from(r.shot_secs), shot_blank: false }
}

fn set_period(st: &mut St, period: u32, r: &Rules) {
    let old = st.core.period;
    st.core.period = period;
    st.clocks = full(r, period);
    st.core.timeout.clear();
    if period <= old {
        return; // (going back is a correction: the counts stay)
    }
    let second_half = r.periods / 2 + 1;
    for s in Side::BOTH {
        let t = st.core.teams.of(s);
        // (overtime carries on the last period's fouls)
        if period <= r.periods {
            t.fouls = 0;
        }
        if r.periods > 1 && old < second_half && period >= second_half && r.timeouts_second >= 0 {
            t.timeouts = r.timeouts_second;
        }
        if period > r.periods {
            t.timeouts = (r.timeouts_ot + if r.ot_timeouts_add { t.timeouts } else { 0 }).min(9);
        }
    }
}

fn shot(c: &mut Clocks, a: &Act, r: &Rules) -> Result<Done, String> {
    let most = 1000 * i64::from(r.shot_secs);
    let (set, adjust) = (a.int("set")?, a.int("adjust")?);
    if set.is_some() || adjust.is_some() {
        c.shot_ms = set.unwrap_or_else(|| c.shot_ms.saturating_add(adjust.unwrap_or(0))).clamp(0, most);
        c.shot_blank = false;
        return done_quiet(format!("shot clock {}", secs_up(c.shot_ms)));
    }
    let to = match a.text("mode") {
        "full" | "" => most,
        "short" => 1000 * i64::from(r.shot_short_secs),
        "off" => {
            c.shot_blank = true;
            return done_quiet("shot clock off");
        }
        _ => return Err("mode is full, short or off".into()),
    };
    c.shot_ms = to;
    c.shot_blank = c.game.ms < to;
    done_quiet(if c.shot_blank { "shot clock off (less time left in the period)".into() } else { format!("shot clock {}", to / 1000) })
}

impl Sport for Basketball {
    type Rules = Rules;
    type Core = Core;
    type Clocks = Clocks;

    fn clean(mut r: Rules) -> Rules {
        r.periods = r.periods.clamp(1, 8);
        r.period_secs = r.period_secs.clamp(10, 5999);
        r.ot_secs = r.ot_secs.clamp(10, 5999);
        r.shot_secs = r.shot_secs.clamp(1, 99);
        r.shot_short_secs = r.shot_short_secs.clamp(1, r.shot_secs);
        r.bonus_at = r.bonus_at.clamp(1, 99);
        r.double_bonus_at = r.double_bonus_at.min(99);
        r.timeouts_first = r.timeouts_first.clamp(0, 9);
        r.timeouts_second = r.timeouts_second.clamp(-1, 9);
        r.timeouts_ot = r.timeouts_ot.clamp(0, 9);
        r
    }

    fn new_game(r: &Rules) -> St {
        let teams = Pair::both(Team { timeouts: r.timeouts_first, ..Team::default() });
        State { core: Core { period: 1, teams, ..Core::default() }, clocks: full(r, 1) }
    }

    /// ```text
    /// score / foul     side, delta (or value: set it)
    /// timeout          side, delta -1 (calls one: uses one up) / +1 (gives one back), or value
    /// timeout_end      the TIMEOUT line off the scorebug
    /// clock            mode start / stop / toggle; set: ms; adjust: ms
    /// shot             mode full / short / off; set: ms; adjust: ms
    /// arrow            side ("" for none), or nothing: the other way
    /// period           delta or value (its clock set full, stopped)
    /// ```
    fn act(st: &mut St, a: &Act, r: &Rules, opts: &Value) -> Result<Done, String> {
        let c = &mut st.core;
        match a.what() {
            "score" => done(a.count(&mut c.teams.of(a.side()?).score, 999, "score")?),
            "foul" => done(a.count(&mut c.teams.of(a.side()?).fouls, 99, "team fouls")?),
            "timeout" => {
                let (label, called) = a.timeout(&mut c.teams.of(a.side()?).timeouts, &mut c.timeout)?;
                if called && opts["timeout_stops_clock"] == true {
                    st.clocks.game.running = false;
                }
                done(label)
            }
            "timeout_end" => {
                c.timeout.clear();
                done("timeout over")
            }
            "arrow" => {
                c.arrow = if a.0["side"].is_null() {
                    if c.arrow == "left" { "right".into() } else { "left".into() }
                } else if a.0["side"] == "" {
                    String::new()
                } else {
                    a.side()?.key().into()
                };
                done(format!("possession arrow {}", if c.arrow.is_empty() { "off" } else { &c.arrow }))
            }
            "period" => {
                let want = a.want(i64::from(c.period))?.clamp(1, 20) as u32;
                set_period(st, want, r);
                done_clocks(period_name(want, r.periods).1)
            }
            "clock" => {
                let d = st.clocks.game.act(a, 0, r.period_ms(c.period), true)?;
                if st.clocks.game.running {
                    c.timeout.clear();
                }
                Ok(d)
            }
            "shot" => shot(&mut st.clocks, a, r),
            _ => unknown(a),
        }
    }

    fn advance(c: &mut Clocks, ms: i64) {
        // (the shot clock can't outlast the game clock's run)
        let ran = c.game.down(ms);
        c.shot_ms = (c.shot_ms - ran).max(0);
    }
    fn running(c: &Clocks) -> bool {
        c.game.running
    }
    fn stop(c: &mut Clocks) {
        c.game.running = false;
    }

    fn swap(c: &mut Core) {
        c.teams.swap();
        swap_side(&mut c.arrow);
        swap_side(&mut c.timeout);
    }

    fn view(st: &St, r: &Rules) -> Value {
        let (c, k) = (&st.core, &st.clocks);
        // The bonus a team shoots comes from the other team's fouls.
        let team = |s: Side| {
            let (t, f) = (c.teams.get(s), c.teams.get(s.other()).fouls);
            let bonus = if r.double_bonus_at > 0 && f >= r.double_bonus_at as i32 {
                "BONUS+"
            } else if f >= r.bonus_at as i32 {
                "BONUS"
            } else {
                ""
            };
            json!({"score": t.score, "fouls": t.fouls, "timeouts": t.timeouts, "bonus": bonus,
                   "arrow": c.arrow == s.key(), "timeout": c.timeout == s.key()})
        };
        let (short, long) = period_name(c.period, r.periods);
        let tied = c.teams.left.score == c.teams.right.score;
        json!({"period": c.period, "period_text": if k.game.ms > 0 { short } else { break_name(c.period, r.periods, tied) }, "period_long": long,
               "clock": clock_text(k.game.ms, true), "shot": if k.shot_blank { String::new() } else { secs_up(k.shot_ms).to_string() }, "shot_blank": k.shot_blank,
               "arrow": c.arrow, "timeout": c.timeout, "left": team(Side::Left), "right": team(Side::Right),
               "timers": {"clock": k.game.show(-1, k.game.ms), "shot": timer(k.shot_ms, if k.game.running { -1 } else { 0 }, k.game.ms)}})
    }
}

pub fn buttons() -> Vec<Button> {
    let mut out = clock_buttons();
    for n in [1, 2, 3] {
        out.extend(each_side(&format!("score_{{s}}_{}", n), &format!("Score: {{s}} team +{}", n), &format!("{{short_{{s}}}} +{}\n{{score_{{s}}}}", n), json!({"do": "score", "delta": n})));
    }
    out.extend(each_side("score_{s}_down", "Score: {s} team -1", "{short_{s}} -1\n{score_{s}}", json!({"do": "score", "delta": -1})));
    out.extend(each_side("foul_{s}", "Team fouls: {s} team +1", "{short_{s}} FOUL\n{fouls_{s}}", json!({"do": "foul", "delta": 1})));
    out.extend(each_side("foul_{s}_down", "Team fouls: {s} team -1", "{short_{s}} FOUL -\n{fouls_{s}}", json!({"do": "foul", "delta": -1})));
    out.extend(timeout_buttons());
    for b in each_side("arrow_{s}", "Possession arrow: {s} team", "ARROW\n{short_{s}}", json!({"do": "arrow"})) {
        let side = b.body["side"].clone();
        out.push(b.lit("game.arrow", side));
    }
    out.push(button("arrow", "Possession arrow: the other way", "ARROW\n⇄", json!({"do": "arrow"})));
    out.push(button("shot_full", "Shot clock: full", "SHOT {shot}\nfull", json!({"do": "shot", "mode": "full"})));
    out.push(button("shot_short", "Shot clock: short (offensive rebound)", "SHOT {shot}\nshort", json!({"do": "shot", "mode": "short"})));
    out.push(button("shot_off", "Shot clock: off", "SHOT\noff", json!({"do": "shot", "mode": "off"})));
    out.push(show_button("shot", "Scorebug: shot clock", "SHOT CLK\non air"));
    out.extend(period_buttons());
    out.extend(last_buttons());
    out
}

pub const VARS: &[Var] = &[
    ("clock", "Game clock", "game.clock"),
    ("period", "Period (Q1, HALF, FINAL...)", "game.period_text"),
    ("shot", "Shot clock", "game.shot"),
    TEAM_VARS[0], TEAM_VARS[1], TEAM_VARS[2], TEAM_VARS[3],
    ("fouls_left", "Left team's fouls", "game.left.fouls"),
    ("fouls_right", "Right team's fouls", "game.right.fouls"),
    ("timeouts_left", "Left team's timeouts left", "game.left.timeouts"),
    ("timeouts_right", "Right team's timeouts left", "game.right.timeouts"),
    UNDO_VAR,
];

#[cfg(test)]
mod tests {
    use super::*;

    fn game() -> Table<Basketball> {
        Table::new(Rules::default(), json!({"timeout_stops_clock": true}))
    }

    #[test]
    fn the_clock_runs_stops_and_runs_out() {
        let mut t = game();
        assert_eq!(t.view(5.0)["clock"], "10:00");
        t.ok(10.0, json!({"do": "clock", "mode": "toggle"}));
        t.ok(12.0, json!({"do": "clock", "mode": "start"})); // (again: changes nothing)
        assert_eq!(t.view(20.5)["timers"]["clock"], json!({"ms": 589_500, "dir": -1, "most": 589_500}));
        assert_eq!(t.view(20.5)["clock"], "9:49");
        t.ok(20.5, json!({"do": "clock", "mode": "toggle"}));
        assert_eq!(t.view(99.0)["clock"], "9:49");
        t.ok(100.0, json!({"do": "clock", "set": 1500}));
        t.ok(100.0, json!({"do": "clock", "mode": "start"}));
        assert_eq!((&t.view(101.2)["clock"], &t.view(101.2)["running"]), (&json!("0.3"), &json!(true)));
        let v = t.view(101.7);
        assert_eq!((&v["running"], &v["period_text"]), (&json!(false), &json!("END Q1")));
        assert!(t.act(102.0, json!({"do": "clock", "mode": "start"})).is_err());
    }

    #[test]
    fn a_score_and_its_undo_leave_a_running_clock_alone() {
        let mut t = game();
        t.ok(0.0, json!({"do": "clock", "mode": "start"}));
        t.ok(5.0, json!({"do": "score", "side": "left", "delta": 3}));
        t.ok(6.0, json!({"do": "score", "side": "right", "delta": 2}));
        assert_eq!(t.view(6.0)["undo"], "right score 2");
        t.ok(10.0, json!({"do": "undo"}));
        let v = t.view(12.0);
        assert_eq!((&v["left"]["score"], &v["right"]["score"], &v["clock"], &v["running"]), (&json!(3), &json!(0), &json!("9:48"), &json!(true)));
        t.ok(12.0, json!({"do": "score", "side": "left", "delta": -5}));
        assert_eq!(t.view(12.0)["left"]["score"], 0);
        t.ok(13.0, json!({"do": "undo"}));
        assert_eq!(t.view(13.0)["left"]["score"], 3);
    }

    #[test]
    fn a_new_game_by_mistake_can_be_undone() {
        let mut t = game();
        t.ok(0.0, json!({"do": "score", "side": "left", "value": 41}));
        t.ok(0.0, json!({"do": "clock", "mode": "start"}));
        t.ok(30.0, json!({"do": "new_game"}));
        assert_eq!(t.view(31.0)["left"]["score"], 0);
        t.ok(32.0, json!({"do": "undo"}));
        let v = t.view(40.0);
        assert_eq!((&v["left"]["score"], &v["clock"], &v["running"]), (&json!(41), &json!("9:30"), &json!(false)));
    }

    #[test]
    fn fouls_and_timeouts_over_the_periods() {
        let mut t = game();
        for _ in 0..4 {
            t.ok(0.0, json!({"do": "foul", "side": "left", "delta": 1}));
        }
        let v = t.view(0.0);
        assert_eq!((&v["left"]["bonus"], &v["right"]["bonus"]), (&json!(""), &json!("BONUS")));
        t.ok(0.0, json!({"do": "clock", "mode": "start"}));
        t.ok(4.0, json!({"do": "timeout", "side": "right", "delta": -1}));
        assert_eq!((&t.view(5.0)["running"], &t.view(5.0)["timeout"]), (&json!(false), &json!("right")));
        t.ok(6.0, json!({"do": "clock", "mode": "start"}));
        assert_eq!(t.view(6.0)["timeout"], "");
        t.ok(7.0, json!({"do": "timeout", "side": "right", "delta": -1}));
        assert!(t.act(8.0, json!({"do": "timeout", "side": "right", "delta": -1})).is_err());
        t.ok(9.0, json!({"do": "period", "delta": 1}));
        assert_eq!((&t.view(9.0)["left"]["fouls"], &t.view(9.0)["right"]["timeouts"]), (&json!(0), &json!(0)));
        t.ok(9.0, json!({"do": "period", "delta": 1}));
        assert_eq!((&t.view(9.0)["left"]["timeouts"], &t.view(9.0)["right"]["timeouts"]), (&json!(3), &json!(3)));
        t.ok(9.0, json!({"do": "period", "delta": 1}));
        t.ok(9.0, json!({"do": "foul", "side": "left", "value": 5}));
        t.ok(9.0, json!({"do": "period", "delta": 1}));
        let v = t.view(9.0);
        assert_eq!((&v["left"]["fouls"], &v["left"]["timeouts"], &v["clock"], &v["period_text"]), (&json!(5), &json!(1), &json!("5:00"), &json!("OT")));
    }

    #[test]
    fn halves_and_the_end_of_the_game() {
        let mut t = Table::<Basketball>::new(presets()[1].2.clone(), json!({}));
        t.ok(0.0, json!({"do": "clock", "set": 0}));
        assert_eq!(t.view(0.0)["period_text"], "HALF");
        t.ok(0.0, json!({"do": "period", "delta": 1}));
        assert_eq!(t.view(0.0)["period_text"], "H2");
        t.ok(0.0, json!({"do": "clock", "set": 0}));
        assert_eq!(t.view(0.0)["period_text"], "END H2");
        t.ok(0.0, json!({"do": "score", "side": "left", "delta": 1}));
        assert_eq!(t.view(0.0)["period_text"], "FINAL");
    }

    #[test]
    fn the_shot_clock() {
        let mut t = game();
        t.ok(0.0, json!({"do": "clock", "mode": "start"}));
        assert_eq!(t.view(9.5)["shot"], "15");
        t.ok(10.0, json!({"do": "shot", "mode": "short"}));
        assert_eq!(t.view(12.0)["shot"], "12");
        t.ok(12.0, json!({"do": "clock", "mode": "stop"}));
        assert_eq!(t.view(20.0)["shot"], "12");
        t.ok(20.0, json!({"do": "clock", "set": 20_000}));
        t.ok(20.0, json!({"do": "shot", "mode": "full"}));
        assert_eq!(t.view(20.0)["shot"], "");
        t.ok(20.0, json!({"do": "shot", "mode": "short"}));
        assert_eq!(t.view(20.0)["shot"], "14");
    }

    #[test]
    fn swapped_sides_keep_each_teams_numbers_through_undo() {
        let mut t = game();
        t.all(0.0, &[json!({"do": "score", "side": "left", "value": 10}), json!({"do": "score", "side": "left", "delta": 2}), json!({"do": "arrow", "side": "left"})]);
        t.g.swap_sides();
        let v = t.view(0.0);
        assert_eq!((&v["right"]["score"], &v["arrow"]), (&json!(12), &json!("right")));
        t.all(0.0, &[json!({"do": "undo"}), json!({"do": "undo"})]);
        let v = t.view(0.0);
        assert_eq!((&v["left"]["score"], &v["right"]["score"]), (&json!(0), &json!(10)));
    }

    #[test]
    fn bad_actions_change_nothing() {
        let mut t = game();
        let new = t.g.snapshot(0.0);
        for v in [json!({}), json!({"do": "score", "side": "up", "delta": 1}), json!({"do": "score", "side": "left"}),
                  json!({"do": "score", "side": "left", "delta": "x"}), json!({"do": "clock", "mode": "fly"}), json!({"do": "undo"})] {
            assert!(t.act(0.0, v).is_err());
        }
        assert_eq!(t.g.snapshot(0.0), new);
        t.ok(0.0, json!({"do": "score", "side": "left", "delta": i64::MAX}));
        assert_eq!(t.view(0.0)["left"]["score"], 999);
    }
}
