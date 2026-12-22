//! Hockey: the clock, goals, shots, penalties and the power play, empty nets,
//! overtime and a shootout.
//!
//! A penalty is kept as the moment it started in the game's own time, so its
//! clock is always right with the game clock, corrections to it included.

use crate::sport::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub struct Hockey;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub periods: u32,
    pub period_secs: u32,
    /// 0: no overtime.
    pub ot_secs: u32,
    pub ot_skaters: u32,
    /// Shooters each before sudden death; 0: no shootout, overtime again and again.
    pub shootout: u32,
    pub timeouts: i32,
}

impl Default for Rules {
    fn default() -> Rules {
        Rules { periods: 3, period_secs: 1200, ot_secs: 300, ot_skaters: 3, shootout: 3, timeouts: 1 }
    }
}

pub fn presets() -> Vec<(&'static str, &'static str, Rules)> {
    vec![
        ("season", "Season: 3-on-3 overtime, shootout", Rules::default()),
        ("playoffs", "Playoffs: 20-minute overtimes, 5-on-5", Rules { ot_secs: 1200, ot_skaters: 5, shootout: 0, ..Rules::default() }),
    ]
}

impl Rules {
    fn shootout_at(&self) -> Option<u32> {
        (self.shootout > 0).then_some(self.periods + if self.ot_secs > 0 { 2 } else { 1 })
    }
    fn period_ms(&self, p: u32) -> i64 {
        1000 * i64::from(if self.shootout_at().is_some_and(|s| p >= s) {
            0
        } else if p > self.periods {
            self.ot_secs
        } else {
            self.period_secs
        })
    }
    /// The game's own time: how long has been played, with this much left.
    fn played(&self, period: u32, left: i64) -> i64 {
        (1..period).map(|p| self.period_ms(p)).sum::<i64>() + self.period_ms(period) - left
    }
    fn name(&self, p: u32) -> (String, String) {
        if self.shootout_at().is_some_and(|s| p >= s) {
            ("SO".into(), "Shootout".into())
        } else {
            period_name(p, self.periods)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Penalty {
    pub side: String,
    /// The player's number, or "".
    pub number: String,
    pub secs: u32,
    /// In the game's own time.
    pub start: i64,
    /// The team plays short.
    pub short: bool,
}

impl Penalty {
    fn end(&self) -> i64 {
        self.start + 1000 * i64::from(self.secs)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Team {
    pub score: i32,
    pub shots: i32,
    pub timeouts: i32,
    pub empty_net: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Core {
    pub period: u32,
    #[serde(flatten)]
    pub teams: Pair<Team>,
    pub penalties: Vec<Penalty>,
    pub kicks: Pair<Vec<bool>>,
    pub timeout: String,
    pub flash: Flash,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Clocks {
    pub game: Timer,
}

type St = State<Core, Clocks>;

/// The penalties a side is short for right now, the first to end first.
/// (never more than two at once: a third starts when one of them ends)
fn serving(c: &Core, s: Side, now: i64) -> Vec<usize> {
    let mut v: Vec<usize> = (0..c.penalties.len())
        .filter(|&i| {
            let p = &c.penalties[i];
            p.side == s.key() && p.short && p.start <= now && p.end() > now
        })
        .collect();
    v.sort_by_key(|&i| c.penalties[i].end());
    v
}

/// Skaters: (left, right).
fn skaters(c: &Core, r: &Rules, now: i64) -> (i32, i32) {
    let base = if c.period > r.periods { r.ot_skaters as i32 } else { 5 };
    let mut n = Side::BOTH.map(|s| base - serving(c, s, now).len().min(2) as i32);
    // (never under 3: the other team gets one more instead, as in 3-on-3)
    while n[0].min(n[1]) < 3 {
        n = [n[0] + 1, n[1] + 1];
    }
    (n[0].min(5), n[1].min(5))
}

/// When a new penalty of this side starts: now, or once one of two is over.
fn starts(c: &Core, s: Side, now: i64) -> i64 {
    let mut ends: Vec<i64> = c.penalties.iter().filter(|p| p.side == s.key() && p.short && p.end() > now).map(Penalty::end).collect();
    ends.sort_unstable();
    if ends.len() < 2 { now } else { ends[ends.len() - 2] }
}

/// A penalty ended early: those waiting behind it start sooner.
fn requeue(c: &mut Core, s: Side, now: i64) {
    let waiting: Vec<Penalty> = c.penalties.iter().filter(|p| p.side == s.key() && p.short && p.start > now).cloned().collect();
    c.penalties.retain(|p| !(p.side == s.key() && p.short && p.start > now));
    for mut p in waiting {
        p.start = starts(c, s, now);
        c.penalties.push(p);
    }
}

fn played(st: &St, r: &Rules) -> i64 {
    r.played(st.core.period, st.clocks.game.ms)
}

impl Sport for Hockey {
    type Rules = Rules;
    type Core = Core;
    type Clocks = Clocks;

    fn clean(mut r: Rules) -> Rules {
        r.periods = r.periods.clamp(1, 8);
        r.period_secs = r.period_secs.clamp(10, 5999);
        r.ot_secs = r.ot_secs.min(5999);
        r.ot_skaters = r.ot_skaters.clamp(3, 5);
        r.shootout = r.shootout.min(11);
        if r.ot_secs == 0 && r.shootout == 0 {
            r.shootout = 3; // (something has to come after a tie)
        }
        r.timeouts = r.timeouts.clamp(0, 9);
        r
    }

    fn new_game(r: &Rules) -> St {
        let teams = Pair::both(Team { timeouts: r.timeouts, ..Team::default() });
        State { core: Core { period: 1, teams, ..Core::default() }, clocks: Clocks { game: Timer::at(r.period_ms(1)) } }
    }

    /// ```text
    /// score          side, delta or value (a goal on the power play ends the first minor)
    /// shots          side, delta or value
    /// penalty        side, secs, number, short (false: the team isn't short, e.g. a misconduct)
    /// penalty_both   secs, short: one each at the same time
    /// penalty_end    n (in the list), or side: its first to end
    /// net            side, on: the net is empty
    /// kick           side, goal: a shootout attempt
    /// timeout, timeout_end, clock, period: as in basketball
    /// ```
    fn act(st: &mut St, a: &Act, r: &Rules, opts: &Value) -> Result<Done, String> {
        let now = played(st, r);
        let c = &mut st.core;
        // (kept for a minute of play, so that turning the clock back brings it back)
        c.penalties.retain(|p| p.end() + 60_000 > now);
        match a.what() {
            "score" => {
                let side = a.side()?;
                let (them, old) = (side.other(), c.teams.get(side).score);
                let label = a.count(&mut c.teams.of(side).score, 99, "goals")?;
                if a.int("value")?.is_some() || c.teams.get(side).score != old + 1 {
                    return done(label);
                }
                let (l, rt) = skaters(c, r, now);
                let up = if side == Side::Left { l - rt } else { rt - l };
                let empty = c.teams.get(them).empty_net;
                c.flash.play(side, match up {
                    1.. => "POWER PLAY GOAL",
                    ..=-1 => "SHORT-HANDED GOAL",
                    _ if empty => "EMPTY NET GOAL",
                    _ => "GOAL",
                });
                if opts["goal_adds_shot"] == true {
                    c.teams.of(side).shots += 1;
                }
                if up > 0 {
                    // (a major runs its full time; a double minor loses the part that was on)
                    if let Some(i) = serving(c, them, now).into_iter().find(|&i| matches!(c.penalties[i].secs, 120 | 240)) {
                        let left = c.penalties[i].end() - now;
                        if c.penalties[i].secs == 240 && left > 120_000 {
                            c.penalties[i].start -= left - 120_000;
                        } else {
                            c.penalties.remove(i);
                        }
                        requeue(c, them, now);
                    }
                }
                done(label)
            }
            "shots" => done(a.count(&mut c.teams.of(a.side()?).shots, 999, "shots")?),
            "penalty" | "penalty_both" => {
                let secs = a.int("secs")?.unwrap_or(120).clamp(1, 1800) as u32;
                let short = a.0["short"].as_bool().unwrap_or(secs != 600);
                let number: String = match &a.0["number"] {
                    Value::Number(n) => n.to_string(),
                    v => v.as_str().unwrap_or("").trim().trim_start_matches('#').chars().take(3).collect(),
                };
                if c.penalties.len() >= 20 {
                    return Err("Too many penalties at once".into());
                }
                let both = a.what() == "penalty_both";
                let sides = if both { Side::BOTH.to_vec() } else { vec![a.side()?] };
                for s in sides {
                    let start = if short { starts(c, s, now) } else { now };
                    c.penalties.push(Penalty { side: s.key().into(), number: if both { String::new() } else { number.clone() }, secs, start, short });
                }
                done(format!("{} penalty {}:{:02}", if both { "each side a" } else { a.text("side") }, secs / 60, secs % 60))
            }
            "penalty_end" => {
                let i = match a.int("n")? {
                    Some(n) => usize::try_from(n).ok().filter(|n| *n < c.penalties.len()),
                    None => {
                        let s = a.side()?;
                        (0..c.penalties.len()).filter(|&i| c.penalties[i].side == s.key() && c.penalties[i].end() > now).min_by_key(|&i| c.penalties[i].end())
                    }
                };
                let p = c.penalties.remove(i.ok_or("There's no penalty to end")?);
                if let Some(s) = Side::of(&p.side) {
                    requeue(c, s, now);
                }
                done(format!("{} penalty over", p.side))
            }
            "net" => {
                let side = a.side()?;
                let t = c.teams.of(side);
                t.empty_net = a.on(t.empty_net);
                done(format!("{} net {}", side.key(), if t.empty_net { "empty" } else { "not empty" }))
            }
            "kick" => {
                let (side, goal) = (a.side()?, a.0["goal"].as_bool().ok_or("goal must be true or false")?);
                if r.shootout_at() != Some(c.period) {
                    return Err("Go to the shootout first".into());
                }
                if shootout_winner(&c.kicks, r.shootout as usize).is_some() {
                    return Err("The shootout is won".into());
                }
                let k = c.kicks.of(side);
                if k.len() >= 30 {
                    return Err("That's all the shooters there's room for".into());
                }
                k.push(goal);
                done(format!("{} shooter {}", side.key(), if goal { "scored" } else { "missed" }))
            }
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
            "period" => {
                let old = c.period;
                let want = a.want(i64::from(old))?.clamp(1, i64::from(r.shootout_at().unwrap_or(20))) as u32;
                st.clocks.game = Timer::at(r.period_ms(want));
                c.period = want;
                c.timeout.clear();
                c.teams.left.empty_net = false;
                c.teams.right.empty_net = false;
                if want > old {
                    c.kicks = Pair::default();
                }
                // (what's left of a penalty carries over, whatever the clock said)
                let skip = r.played(want, st.clocks.game.ms) - now;
                c.penalties.iter_mut().for_each(|p| p.start += skip);
                if r.shootout_at() == Some(want) {
                    c.penalties.clear();
                }
                done_clocks(r.name(want).1)
            }
            "clock" => {
                if r.period_ms(c.period) == 0 {
                    return Err("There's no clock in a shootout".into());
                }
                let d = st.clocks.game.act(a, 0, r.period_ms(c.period), true)?;
                if st.clocks.game.running {
                    c.timeout.clear();
                }
                Ok(d)
            }
            _ => unknown(a),
        }
    }

    fn advance(c: &mut Clocks, ms: i64) {
        c.game.down(ms);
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
        c.penalties.iter_mut().for_each(|p| swap_side(&mut p.side));
        swap_side(&mut c.timeout);
        swap_side(&mut c.flash.side);
    }

    fn view(st: &St, r: &Rules) -> Value {
        let (c, k) = (&st.core, &st.clocks.game);
        let now = played(st, r);
        let shootout = r.shootout_at() == Some(c.period);
        let winner = if shootout { shootout_winner(&c.kicks, r.shootout as usize) } else { None };
        let runs = |until: i64| {
            let ms = (until - now).max(0);
            timer(ms, if k.running { -1 } else { 0 }, k.ms)
        };
        let team = |s: Side| {
            let (t, kicks) = (c.teams.get(s), c.kicks.get(s));
            json!({"score": t.score, "shots": t.shots, "timeouts": t.timeouts, "empty_net": t.empty_net, "timeout": c.timeout == s.key(),
                   "kicks": kicks, "goals_so": if shootout { json!(kicks.iter().filter(|x| **x).count()) } else { json!("") }, "won": winner == Some(s)})
        };
        let penalties: Vec<Value> = c.penalties.iter().enumerate().filter(|(_, p)| p.end() > now)
            .map(|(i, p)| json!({"n": i, "side": p.side, "number": p.number, "secs": p.secs, "short": p.short, "waiting": p.start > now,
                                 "remaining": clock_text(p.end() - now.max(p.start), false),
                                 "timer": if p.start > now { timer(1000 * i64::from(p.secs), 0, 0) } else { runs(p.end()) }}))
            .collect();
        // The power play: whose, what it's called, and until when.
        let (l, rt) = skaters(c, r, now);
        let full = if c.period > r.periods { r.ot_skaters as i32 } else { 5 };
        let (side, short) = if l > rt { ("left", Some(Side::Right)) } else if rt > l { ("right", Some(Side::Left)) } else { ("", None) };
        let text = match (l - rt).abs() {
            _ if shootout => String::new(),
            0 if l < full => format!("{} ON {}", l, rt),
            0 => String::new(),
            1 if l.max(rt) == full.max(5) => "POWER PLAY".into(),
            _ => format!("{} ON {}", l.max(rt), l.min(rt)),
        };
        let until = |s: Side| serving(c, s, now).first().map(|&i| c.penalties[i].end());
        let ends = match short {
            Some(s) => until(s),
            None => Side::BOTH.into_iter().filter_map(until).min(),
        }
        .filter(|_| !text.is_empty())
        .unwrap_or(now);
        let (name, long) = r.name(c.period);
        let tied = c.teams.left.score == c.teams.right.score;
        json!({"period": c.period, "period_text": if k.ms > 0 || shootout { name } else { break_name(c.period, r.periods, tied) }, "period_long": long,
               "clock": if shootout { String::new() } else { clock_text(k.ms, true) }, "shootout": shootout, "kicks": r.shootout,
               "pp": {"side": side, "text": text, "remaining": if text.is_empty() { String::new() } else { clock_text(ends - now, false) }, "timer": runs(ends)},
               "penalties": penalties, "timeout": c.timeout, "flash": c.flash, "left": team(Side::Left), "right": team(Side::Right),
               "timers": {"clock": k.show(-1, k.ms)}})
    }
}

pub fn buttons() -> Vec<Button> {
    let mut out = clock_buttons();
    out.extend(each_side("goal_{s}", "Goal: {s} team", "{short_{s}} GOAL\n{score_{s}}", json!({"do": "score", "delta": 1})));
    out.extend(each_side("goal_{s}_down", "Goal: {s} team -1", "{short_{s}} -1\n{score_{s}}", json!({"do": "score", "delta": -1})));
    out.extend(each_side("shot_{s}", "Shots: {s} team +1", "{short_{s}} SHOT\n{shots_{s}}", json!({"do": "shots", "delta": 1})));
    out.extend(each_side("shot_{s}_down", "Shots: {s} team -1", "{short_{s}} SHOT -\n{shots_{s}}", json!({"do": "shots", "delta": -1})));
    for (secs, name) in [(120, "2:00"), (240, "4:00"), (300, "5:00")] {
        out.extend(each_side(&format!("penalty_{{s}}_{}", secs / 60), &format!("Penalty: {{s}} team {}", name), &format!("{{short_{{s}}}} PEN\n{}", name), json!({"do": "penalty", "secs": secs})));
    }
    out.push(button("penalty_both", "Penalty: 2:00 each at the same time", "BOTH PEN\n2:00", json!({"do": "penalty_both", "secs": 120})));
    out.extend(each_side("penalty_{s}_end", "Penalty: {s} team's first one is over", "{short_{s}} PEN\nover", json!({"do": "penalty_end"})));
    for b in each_side("net_{s}", "Empty net: {s} team", "{short_{s}} NET\nempty", json!({"do": "net", "on": true})) {
        let (path, off) = (format!("game.{}.empty_net", b.body["side"].as_str().unwrap_or("")), json!({"do": "net", "side": b.body["side"], "on": false}));
        out.push(b.switch(&path, off));
    }
    out.extend(each_side("kick_{s}_in", "Shootout: {s} team scores", "{short_{s}} S.O.\nGOAL", json!({"do": "kick", "goal": true})));
    out.extend(each_side("kick_{s}_out", "Shootout: {s} team misses", "{short_{s}} S.O.\nMISS", json!({"do": "kick", "goal": false})));
    out.push(show_button("shots", "Scorebug: shots on goal", "SHOTS\non air"));
    out.extend(timeout_buttons());
    out.extend(period_buttons());
    out.extend(last_buttons());
    out
}

pub const VARS: &[Var] = &[
    ("clock", "Game clock", "game.clock"),
    ("period", "Period (1ST, END 1ST, FINAL...)", "game.period_text"),
    ("strength", "Power play (POWER PLAY, 5 ON 3, 4 ON 4)", "game.pp.text"),
    ("strength_time", "Power play: time left", "game.pp.remaining"),
    TEAM_VARS[0], TEAM_VARS[1], TEAM_VARS[2], TEAM_VARS[3],
    ("shots_left", "Left team's shots", "game.left.shots"),
    ("shots_right", "Right team's shots", "game.right.shots"),
    ("timeouts_left", "Left team's timeouts left", "game.left.timeouts"),
    ("timeouts_right", "Right team's timeouts left", "game.right.timeouts"),
    UNDO_VAR,
];

#[cfg(test)]
mod tests {
    use super::*;

    fn game() -> Table<Hockey> {
        Table::new(Rules::default(), json!({"timeout_stops_clock": true, "goal_adds_shot": true}))
    }
    fn pp(t: &Table<Hockey>, now: f64) -> (String, String, String) {
        let v = t.view(now);
        let s = |k: &str| v["pp"][k].as_str().unwrap().to_string();
        (s("side"), s("text"), s("remaining"))
    }
    fn is(side: &str, text: &str, left: &str) -> (String, String, String) {
        (side.into(), text.into(), left.into())
    }

    #[test]
    fn a_power_play_runs_with_the_clock_and_ends_on_a_goal() {
        let mut t = game();
        t.ok(0.0, json!({"do": "penalty", "side": "left", "number": "#12"}));
        assert_eq!(pp(&t, 50.0), is("right", "POWER PLAY", "2:00"));
        t.ok(50.0, json!({"do": "clock", "mode": "start"}));
        assert_eq!(pp(&t, 80.0), is("right", "POWER PLAY", "1:30"));
        t.ok(80.0, json!({"do": "clock", "adjust": 10_000})); // (a late whistle, put right)
        assert_eq!(pp(&t, 80.0), is("right", "POWER PLAY", "1:40"));
        assert_eq!(t.view(80.0)["penalties"][0]["number"], "12");
        t.ok(80.0, json!({"do": "score", "side": "right", "delta": 1}));
        let v = t.view(80.0);
        assert_eq!((&v["flash"]["text"], &v["penalties"], &v["right"]["shots"], &v["pp"]["text"]), (&json!("POWER PLAY GOAL"), &json!([]), &json!(1), &json!("")));
        t.ok(90.0, json!({"do": "undo"}));
        assert_eq!(pp(&t, 90.0), is("right", "POWER PLAY", "1:30"));
        assert_eq!(pp(&t, 200.0), is("", "", ""));
        t.ok(200.0, json!({"do": "penalty", "side": "left", "secs": 300}));
        t.ok(210.0, json!({"do": "score", "side": "left", "delta": 1}));
        assert_eq!(t.view(210.0)["flash"]["text"], "SHORT-HANDED GOAL");
        t.ok(210.0, json!({"do": "score", "side": "right", "delta": 1}));
        assert_eq!(pp(&t, 210.0), is("right", "POWER PLAY", "4:50"));
    }

    #[test]
    fn two_men_down_and_a_third_waits() {
        let mut t = game();
        t.ok(0.0, json!({"do": "clock", "mode": "start"}));
        t.ok(0.0, json!({"do": "penalty", "side": "left"}));
        t.ok(30.0, json!({"do": "penalty", "side": "left", "secs": 240}));
        assert_eq!(pp(&t, 30.0), is("right", "5 ON 3", "1:30"));
        t.ok(40.0, json!({"do": "penalty", "side": "left"}));
        let v = t.view(40.0);
        assert_eq!((&v["penalties"][2]["waiting"], &v["penalties"][2]["remaining"]), (&json!(true), &json!("2:00")));
        assert_eq!(pp(&t, 130.0), is("right", "5 ON 3", "1:50"));
        // A goal ends the first of them; the double minor loses its first half.
        t.ok(50.0, json!({"do": "score", "side": "right", "delta": 1}));
        assert_eq!(pp(&t, 50.0), is("right", "5 ON 3", "2:00"));
        t.ok(50.0, json!({"do": "penalty_end", "side": "left"}));
        t.ok(60.0, json!({"do": "score", "side": "right", "delta": 1}));
        assert_eq!(pp(&t, 60.0), is("right", "POWER PLAY", "2:00"));
        t.ok(60.0, json!({"do": "penalty", "side": "right"}));
        assert_eq!(pp(&t, 60.0), is("", "4 ON 4", "2:00"));
        t.ok(60.0, json!({"do": "penalty", "side": "right", "secs": 600}));
        assert_eq!(pp(&t, 60.0), is("", "4 ON 4", "2:00"));
        assert!(t.act(60.0, json!({"do": "penalty_end", "n": 9})).is_err());
    }

    #[test]
    fn periods_overtime_and_a_shootout() {
        let mut t = game();
        assert_eq!(t.view(0.0)["period_text"], "1ST");
        t.all(0.0, &[json!({"do": "clock", "set": 30_000}), json!({"do": "penalty", "side": "right"}), json!({"do": "clock", "mode": "start"})]);
        assert_eq!((&t.view(31.0)["period_text"], pp(&t, 31.0)), (&json!("END 1ST"), is("left", "POWER PLAY", "1:30")));
        t.ok(31.0, json!({"do": "period", "delta": 1}));
        assert_eq!(pp(&t, 31.0), is("left", "POWER PLAY", "1:30"));
        // Going on with time left on the clock doesn't shorten it either.
        t.ok(31.0, json!({"do": "period", "value": 4}));
        assert_eq!((&t.view(31.0)["period_text"], &t.view(31.0)["clock"]), (&json!("OT"), &json!("5:00")));
        assert_eq!(pp(&t, 31.0), is("left", "4 ON 3", "1:30"));
        t.ok(31.0, json!({"do": "penalty_end", "side": "right"}));
        assert_eq!(pp(&t, 31.0), is("", "", ""));
        assert!(t.act(31.0, json!({"do": "kick", "side": "left", "goal": true})).is_err());
        t.ok(31.0, json!({"do": "period", "delta": 1}));
        t.ok(31.0, json!({"do": "period", "delta": 1}));
        assert_eq!((&t.view(31.0)["period_text"], &t.view(31.0)["clock"]), (&json!("SO"), &json!("")));
        t.all(31.0, &[json!({"do": "kick", "side": "left", "goal": true}), json!({"do": "kick", "side": "right", "goal": false}), json!({"do": "kick", "side": "left", "goal": true}), json!({"do": "kick", "side": "right", "goal": false})]);
        assert_eq!((&t.view(31.0)["left"]["won"], &t.view(31.0)["left"]["goals_so"]), (&json!(true), &json!(2)));
        t.g.swap_sides();
        assert_eq!(t.view(31.0)["right"]["won"], true);
    }
}
