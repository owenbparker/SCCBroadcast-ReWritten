//! Football, Canadian to start with: the game and play clocks, downs, the ball
//! and its spot, timeouts and flags.

use crate::sport::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub struct Football;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub periods: u32,
    pub period_secs: u32,
    /// 0: overtime has no clock.
    pub ot_secs: u32,
    pub downs: u32,
    /// Goal line to goal line, in yards.
    pub field: i32,
    pub play_secs: u32,
    /// The other length (NCAA's 25 after a stoppage).
    pub play_short_secs: u32,
    /// For each half.
    pub timeouts: i32,
    pub timeouts_ot: i32,
    /// Seconds left in a half at which its clock turns red (the 3-minute warning).
    pub warning_secs: u32,
}

/// The Canadian Amateur Rule Book for Tackle Football: 4 x 15 minutes, 20
/// seconds to snap, two timeouts a half and none in overtime, a 3-minute
/// warning (rules 1-3-1, 1-3-6, 1-5-4 and 4-2-1).
impl Default for Rules {
    fn default() -> Rules {
        Rules { periods: 4, period_secs: 900, ot_secs: 0, downs: 3, field: 110, play_secs: 20, play_short_secs: 20, timeouts: 2, timeouts_ot: 0, warning_secs: 180 }
    }
}

impl Rules {
    fn period_ms(&self, period: u32) -> i64 {
        1000 * i64::from(if period > self.periods { self.ot_secs } else { self.period_secs })
    }
}

pub fn presets() -> Vec<(&'static str, &'static str, Rules)> {
    vec![
        ("canadian", "Canadian", Rules::default()),
        ("canadian_12", "Canadian, 12-minute quarters", Rules { period_secs: 720, ..Rules::default() }),
        ("ncaa", "American (NCAA)", Rules { downs: 4, field: 100, play_secs: 40, play_short_secs: 25, timeouts: 3, timeouts_ot: 1, warning_secs: 120, ..Rules::default() }),
    ]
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
    pub period: u32,
    #[serde(flatten)]
    pub teams: Pair<Team>,
    /// The team with the ball, or "".
    pub ball: String,
    /// 0: none to show (a kickoff, a convert).
    pub down: u32,
    /// Yards to go; 0: goal to go.
    pub distance: i32,
    /// Yards from the goal line of the team with the ball; 0: not known.
    pub spot: i32,
    pub flag: bool,
    pub timeout: String,
    pub flash: Flash,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Clocks {
    pub game: Timer,
    pub play: Timer,
    /// The play clock is on the scorebug.
    pub play_on: bool,
}

type St = State<Core, Clocks>;

impl Core {
    fn first_down(&mut self, r: &Rules) {
        self.down = 1;
        let to_goal = r.field - self.spot;
        self.distance = if self.spot > 0 && to_goal <= 10 { 0 } else { 10 };
    }
    fn next_down(&mut self, r: &Rules) {
        if self.down >= r.downs {
            self.other_ball(r); // (over on downs)
        } else {
            self.down += 1;
        }
    }
    fn give_ball(&mut self, to: Side, r: &Rules) {
        if self.ball != to.key() {
            if !self.ball.is_empty() && self.spot > 0 {
                self.spot = (r.field - self.spot).max(1);
            }
            self.ball = to.key().into();
        }
        self.first_down(r);
    }
    fn other_ball(&mut self, r: &Rules) {
        let to = Side::of(&self.ball).map_or(Side::Left, Side::other);
        self.give_ball(to, r);
    }
    fn down_text(&self) -> String {
        match (self.down, self.distance) {
            (0, _) => String::new(),
            (d, 0) => format!("{} & GOAL", nth(i64::from(d)).to_uppercase()),
            (d, n) => format!("{} & {}", nth(i64::from(d)).to_uppercase(), n),
        }
    }
}

/// kind: (points, what the scorebug says)
fn points(kind: &str) -> Option<(i32, &'static str)> {
    Some(match kind {
        "td" => (6, "TOUCHDOWN"),
        "fg" => (3, "FIELD GOAL"),
        "convert" => (1, "CONVERT GOOD"),
        "two" => (2, "2-POINT CONVERT"),
        "safety" => (2, "SAFETY"),
        "rouge" => (1, "SINGLE"),
        _ => return None,
    })
}

impl Sport for Football {
    type Rules = Rules;
    type Core = Core;
    type Clocks = Clocks;

    fn clean(mut r: Rules) -> Rules {
        r.periods = r.periods.clamp(1, 8);
        r.period_secs = r.period_secs.clamp(10, 5999);
        r.ot_secs = r.ot_secs.min(5999);
        r.downs = r.downs.clamp(1, 9);
        r.field = r.field.clamp(20, 120);
        r.play_secs = r.play_secs.clamp(1, 99);
        r.play_short_secs = r.play_short_secs.clamp(1, 99);
        r.timeouts = r.timeouts.clamp(0, 9);
        r.timeouts_ot = r.timeouts_ot.clamp(0, 9);
        r.warning_secs = r.warning_secs.min(r.period_secs);
        r
    }

    fn new_game(r: &Rules) -> St {
        let teams = Pair::both(Team { score: 0, timeouts: r.timeouts });
        State { core: Core { period: 1, teams, distance: 10, ..Core::default() }, clocks: Clocks { game: Timer::at(r.period_ms(1)), ..Clocks::default() } }
    }

    /// ```text
    /// score         side, kind td / fg / convert / two / safety / rouge; or delta / value
    /// ball          side ("" for none): that team's 1st & 10; nothing: the other team's
    /// down          mode next / first / none, or value / delta
    /// distance      value / delta (0: & GOAL)
    /// spot          yard, half own / opp; or delta
    /// gain          yards: the ball, the down and the distance after a play
    /// play          mode full / short (set and running), start / stop / toggle, off
    /// flag          on (or the other way round)
    /// timeout, timeout_end, clock, period: as in basketball
    /// ```
    fn act(st: &mut St, a: &Act, r: &Rules, opts: &Value) -> Result<Done, String> {
        let c = &mut st.core;
        match a.what() {
            "score" => {
                let side = a.side()?;
                let Some((n, text)) = points(a.text("kind")) else {
                    if !a.text("kind").is_empty() {
                        return Err("kind is td, fg, convert, two, safety or rouge".into());
                    }
                    return done(a.count(&mut c.teams.of(side).score, 999, "score")?);
                };
                let t = c.teams.of(side);
                t.score = (t.score + n).min(999);
                let label = format!("{} {} ({})", side.key(), text.to_lowercase(), t.score);
                c.flash.play(side, text);
                (c.down, c.spot, c.flag) = (0, 0, false);
                done(label)
            }
            "ball" => {
                if a.0["side"].is_null() {
                    c.other_ball(r);
                } else if a.0["side"] == "" {
                    (c.ball, c.down, c.spot) = (String::new(), 0, 0);
                } else {
                    c.give_ball(a.side()?, r);
                }
                done(format!("ball: {}", if c.ball.is_empty() { "nobody" } else { &c.ball }))
            }
            "down" => {
                match a.text("mode") {
                    "next" => c.next_down(r),
                    "first" => c.first_down(r),
                    "none" => c.down = 0,
                    "" => c.down = a.want(i64::from(c.down))?.clamp(0, i64::from(r.downs)) as u32,
                    _ => return Err("mode is next, first or none".into()),
                }
                done(if c.down == 0 { "no down".into() } else { c.down_text().to_lowercase() })
            }
            "distance" => {
                c.distance = a.want(i64::from(c.distance))?.clamp(0, 99) as i32;
                done(format!("{} to go", if c.distance == 0 { "goal".into() } else { c.distance.to_string() }))
            }
            "spot" => {
                let most = i64::from(r.field) - 1;
                c.spot = match a.int("yard")? {
                    Some(0) => 0,
                    Some(y) if a.text("half") == "opp" => i64::from(r.field).saturating_sub(y).clamp(1, most) as i32,
                    Some(y) => y.clamp(1, most) as i32,
                    None if c.spot == 0 => return Err("Set the yard line first".into()),
                    None => a.want(i64::from(c.spot))?.clamp(1, most) as i32,
                };
                done("ball spotted")
            }
            "gain" => {
                let y = a.int("yards")?.ok_or("yards is needed")?.clamp(-110, 110) as i32;
                if c.down == 0 {
                    return Err("No down yet: press 1st & 10 first".into());
                }
                if c.spot > 0 {
                    c.spot = (c.spot + y).clamp(1, r.field - 1);
                }
                let made = c.distance > 0 && y >= c.distance;
                if made {
                    c.first_down(r);
                } else {
                    if c.distance > 0 {
                        c.distance = (c.distance - y).min(99);
                    }
                    c.next_down(r);
                }
                done(format!("{} yards: {}", y, c.down_text().to_lowercase()))
            }
            "flag" => {
                c.flag = a.on(c.flag);
                done(if c.flag { "flag" } else { "flag off" })
            }
            "timeout" => {
                let (label, called) = a.timeout(&mut c.teams.of(a.side()?).timeouts, &mut c.timeout)?;
                if called && opts["timeout_stops_clock"] == true {
                    st.clocks.game.running = false;
                    st.clocks.play.running = false;
                }
                done(label)
            }
            "timeout_end" => {
                c.timeout.clear();
                done("timeout over")
            }
            "period" => {
                let (old, want) = (c.period, a.want(i64::from(c.period))?.clamp(1, 20) as u32);
                c.period = want;
                c.timeout.clear();
                st.clocks = Clocks { game: Timer::at(r.period_ms(want)), ..Clocks::default() };
                let half = r.periods / 2 + 1;
                let new = if want > old && want > r.periods {
                    Some(r.timeouts_ot)
                } else if r.periods > 1 && old < half && want >= half {
                    Some(r.timeouts)
                } else {
                    None
                };
                if let Some(n) = new {
                    c.teams.left.timeouts = n;
                    c.teams.right.timeouts = n;
                    // (a half or overtime starts with a kick or a new series)
                    (c.ball, c.down, c.spot) = (String::new(), 0, 0);
                }
                done_clocks(period_name(want, r.periods).1)
            }
            "clock" => {
                if r.period_ms(c.period) == 0 {
                    return Err("Overtime has no clock".into());
                }
                let d = st.clocks.game.act(a, 0, r.period_ms(c.period), true)?;
                if st.clocks.game.running {
                    c.timeout.clear();
                }
                Ok(d)
            }
            "play" => {
                let k = &mut st.clocks;
                let secs = match a.text("mode") {
                    "full" => r.play_secs,
                    "short" => r.play_short_secs,
                    "off" => {
                        (k.play_on, k.play.running) = (false, false);
                        return done_quiet("play clock off");
                    }
                    _ => {
                        k.play.act(a, 0, 99_000, true)?;
                        k.play_on = true;
                        return done_quiet(format!("play clock {}", secs_up(k.play.ms)));
                    }
                };
                k.play = Timer { ms: 1000 * i64::from(secs), running: true };
                k.play_on = true;
                done_quiet(format!("play clock {}", secs))
            }
            _ => unknown(a),
        }
    }

    fn advance(c: &mut Clocks, ms: i64) {
        c.game.down(ms);
        c.play.down(ms);
    }
    fn running(c: &Clocks) -> bool {
        c.game.running
    }
    fn stop(c: &mut Clocks) {
        c.game.running = false;
        c.play.running = false;
    }

    fn swap(c: &mut Core) {
        c.teams.swap();
        swap_side(&mut c.ball);
        swap_side(&mut c.timeout);
        swap_side(&mut c.flash.side);
    }

    fn view(st: &St, r: &Rules) -> Value {
        let (c, k) = (&st.core, &st.clocks);
        let team = |s: Side| {
            let t = c.teams.get(s);
            json!({"score": t.score, "timeouts": t.timeouts, "ball": c.ball == s.key(), "timeout": c.timeout == s.key()})
        };
        let (short, long) = period_name(c.period, r.periods);
        let clockless = r.period_ms(c.period) == 0;
        let tied = c.teams.left.score == c.teams.right.score;
        // Whose half the ball is in, and the yard line's number there.
        let (spot_side, spot_yard) = match Side::of(&c.ball) {
            Some(s) if c.spot > 0 && 2 * c.spot <= r.field => (s.key(), c.spot),
            Some(s) if c.spot > 0 => (s.other().key(), r.field - c.spot),
            _ => ("", 0),
        };
        let half_end = c.period == r.periods || (r.periods % 2 == 0 && c.period == r.periods / 2);
        json!({"period": c.period, "period_text": if k.game.ms > 0 || clockless { short } else { break_name(c.period, r.periods, tied) }, "period_long": long,
               "clock": if clockless { String::new() } else { clock_text(k.game.ms, true) },
               "warning": half_end && !clockless && k.game.ms <= 1000 * i64::from(r.warning_secs),
               "play": if k.play_on { secs_up(k.play.ms).to_string() } else { String::new() }, "play_on": k.play_on,
               "ball": c.ball, "down": c.down, "distance": c.distance, "down_text": c.down_text(),
               "spot": c.spot, "spot_side": spot_side, "spot_yard": spot_yard,
               "flag": c.flag, "timeout": c.timeout, "flash": c.flash, "left": team(Side::Left), "right": team(Side::Right),
               "timers": {"clock": k.game.show(-1, k.game.ms), "play": k.play.show(-1, k.play.ms)}})
    }
}

pub fn buttons() -> Vec<Button> {
    let mut out = clock_buttons();
    for (kind, label, text) in [("td", "touchdown (6)", "TD +6"), ("convert", "convert (1)", "CONV +1"), ("two", "2-point convert", "2PT +2"),
                                ("fg", "field goal (3)", "FG +3"), ("safety", "safety (2)", "SAFETY +2"), ("rouge", "single / rouge (1)", "ROUGE +1")] {
        out.extend(each_side(&format!("{}_{{s}}", kind), &format!("Score: {{s}} team {}", label), &format!("{{short_{{s}}}}\n{}", text), json!({"do": "score", "kind": kind})));
    }
    out.extend(each_side("score_{s}_up", "Score: {s} team +1", "{short_{s}} +1\n{score_{s}}", json!({"do": "score", "delta": 1})));
    out.extend(each_side("score_{s}_down", "Score: {s} team -1", "{short_{s}} -1\n{score_{s}}", json!({"do": "score", "delta": -1})));
    for b in each_side("ball_{s}", "Ball: {s} team, 1st down", "BALL\n{short_{s}}", json!({"do": "ball"})) {
        let side = b.body["side"].clone();
        out.push(b.lit("game.ball", side));
    }
    out.push(button("turnover", "Ball: the other team, 1st down", "BALL\n⇄", json!({"do": "ball"})));
    out.push(button("down_next", "Down: next (over on downs after the last)", "NEXT DOWN\n{down}", json!({"do": "down", "mode": "next"})));
    out.push(button("down_first", "Down: 1st & 10", "1ST & 10", json!({"do": "down", "mode": "first"})));
    out.push(button("down_none", "Down: none (kickoff, convert)", "DOWN\noff", json!({"do": "down", "mode": "none"})));
    out.push(button("distance_goal", "Distance: & goal", "& GOAL", json!({"do": "distance", "value": 0})));
    for n in [1i32, -1, 5, -5] {
        let (id, way) = if n > 0 { (format!("up_{}", n), "+") } else { (format!("down_{}", -n), "-") };
        out.push(button(format!("distance_{}", id), format!("Distance: {}{}", way, n.abs()), format!("TO GO {}{}\n{{down}}", way, n.abs()), json!({"do": "distance", "delta": n})));
    }
    for n in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, -1, -5] {
        let id = if n < 0 { format!("loss_{}", -n) } else { format!("gain_{}", n) };
        let words = match n {
            0 => "no gain".to_string(),
            n if n < 0 => format!("loss of {}", -n),
            n => format!("gain of {}", n),
        };
        out.push(button(id, format!("Play over: {} (ball, down and distance follow)", words), format!("{}\n{{down}}", words.to_uppercase()), json!({"do": "gain", "yards": n})));
    }
    for n in [1i32, -1, 5, -5] {
        let (id, way) = if n > 0 { (format!("on_{}", n), "+") } else { (format!("back_{}", -n), "-") };
        out.push(button(format!("spot_{}", id), format!("Yard line: {}{} (only the ball moves)", way, n.abs()), format!("SPOT {}{}\n{{spot}}", way, n.abs()), json!({"do": "spot", "delta": n})));
    }
    out.push(button("play_full", "Play clock: full, and running", "PLAY {play}\nfull", json!({"do": "play", "mode": "full"})));
    out.push(button("play_short", "Play clock: the short one, and running", "PLAY {play}\nshort", json!({"do": "play", "mode": "short"})));
    out.push(button("play_stop", "Play clock: stop / start", "PLAY {play}\nstop", json!({"do": "play", "mode": "toggle"})));
    out.push(button("play_off", "Play clock: off", "PLAY\noff", json!({"do": "play", "mode": "off"})));
    out.push(button("flag", "Flag", "FLAG", json!({"do": "flag", "on": true})).switch("game.flag", json!({"do": "flag", "on": false})));
    out.extend(timeout_buttons());
    out.extend(period_buttons());
    out.extend(last_buttons());
    out
}

pub const VARS: &[Var] = &[
    ("clock", "Game clock", "game.clock"),
    ("period", "Period (Q1, HALF, FINAL...)", "game.period_text"),
    ("play", "Play clock", "game.play"),
    ("down", "Down and distance (2ND & 7)", "game.down_text"),
    ("spot", "Yard line", "game.spot_yard"),
    TEAM_VARS[0], TEAM_VARS[1], TEAM_VARS[2], TEAM_VARS[3],
    ("timeouts_left", "Left team's timeouts left", "game.left.timeouts"),
    ("timeouts_right", "Right team's timeouts left", "game.right.timeouts"),
    UNDO_VAR,
];

#[cfg(test)]
mod tests {
    use super::*;

    fn game() -> Table<Football> {
        Table::new(Rules::default(), json!({"timeout_stops_clock": true}))
    }
    fn at(t: &Table<Football>) -> (String, String, String, i64) {
        let v = t.view(0.0);
        let s = |k: &str| v[k].as_str().unwrap().to_string();
        (s("ball"), s("down_text"), s("spot_side"), v["spot_yard"].as_i64().unwrap())
    }

    #[test]
    fn a_drive() {
        let mut t = game();
        assert!(t.act(0.0, json!({"do": "gain", "yards": 3})).is_err());
        t.all(0.0, &[json!({"do": "ball", "side": "left"}), json!({"do": "spot", "yard": 35, "half": "own"})]);
        assert_eq!(at(&t), ("left".into(), "1ST & 10".into(), "left".into(), 35));
        t.ok(0.0, json!({"do": "gain", "yards": 4}));
        assert_eq!(at(&t), ("left".into(), "2ND & 6".into(), "left".into(), 39));
        t.ok(0.0, json!({"do": "gain", "yards": -2}));
        assert_eq!(at(&t).1, "3RD & 8");
        // Three downs: the third, short, is over on downs. 37 from its own line is 37 from theirs to go.
        t.ok(0.0, json!({"do": "gain", "yards": 1}));
        assert_eq!(at(&t), ("right".into(), "1ST & 10".into(), "left".into(), 38));
        t.ok(0.0, json!({"do": "gain", "yards": 30}));
        assert_eq!(at(&t), ("right".into(), "1ST & GOAL".into(), "left".into(), 8));
        t.ok(0.0, json!({"do": "gain", "yards": 5}));
        assert_eq!(at(&t).1, "2ND & GOAL");
        t.ok(0.0, json!({"do": "undo"}));
        assert_eq!(at(&t), ("right".into(), "1ST & GOAL".into(), "left".into(), 8));
    }

    #[test]
    fn scores_and_what_the_bug_shouts() {
        let mut t = game();
        t.all(0.0, &[json!({"do": "ball", "side": "right"}), json!({"do": "score", "side": "right", "kind": "td"})]);
        let v = t.view(0.0);
        assert_eq!((&v["right"]["score"], &v["down_text"], &v["flash"]), (&json!(6), &json!(""), &json!({"n": 1, "side": "right", "text": "TOUCHDOWN"})));
        t.all(0.0, &[json!({"do": "score", "side": "right", "kind": "convert"}), json!({"do": "score", "side": "left", "kind": "rouge"})]);
        let v = t.view(0.0);
        assert_eq!((&v["right"]["score"], &v["left"]["score"]), (&json!(7), &json!(1)));
        assert!(t.act(0.0, json!({"do": "score", "side": "left", "kind": "goal"})).is_err());
        t.ok(0.0, json!({"do": "score", "side": "left", "delta": 1}));
        assert_eq!(t.view(0.0)["left"]["score"], 2);
    }

    #[test]
    fn the_two_clocks_run_on_their_own() {
        let mut t = game();
        t.ok(0.0, json!({"do": "play", "mode": "full"}));
        assert_eq!((&t.view(3.5)["play"], &t.view(3.5)["clock"], &t.view(3.5)["running"]), (&json!("17"), &json!("15:00"), &json!(false)));
        t.ok(4.0, json!({"do": "clock", "mode": "start"}));
        let v = t.view(30.0);
        assert_eq!((&v["play"], &v["clock"], &v["timers"]["play"]["dir"]), (&json!("0"), &json!("14:34"), &json!(0)));
        t.ok(30.0, json!({"do": "play", "mode": "off"}));
        assert_eq!(t.view(30.0)["play"], "");
        t.ok(30.0, json!({"do": "timeout", "side": "left", "delta": -1}));
        assert_eq!((&t.view(40.0)["clock"], &t.view(40.0)["left"]["timeouts"]), (&json!("14:34"), &json!(1)));
    }

    #[test]
    fn halves_overtime_and_the_warning() {
        let mut t = game();
        t.all(0.0, &[json!({"do": "timeout", "side": "left", "delta": -1}), json!({"do": "clock", "set": 100_000})]);
        assert_eq!(t.view(0.0)["warning"], false);
        t.ok(0.0, json!({"do": "period", "delta": 1}));
        assert_eq!((&t.view(0.0)["left"]["timeouts"], &t.view(0.0)["warning"]), (&json!(1), &json!(false)));
        t.ok(0.0, json!({"do": "clock", "set": 180_000}));
        assert_eq!(t.view(0.0)["warning"], true);
        t.ok(0.0, json!({"do": "period", "value": 3}));
        assert_eq!(t.view(0.0)["left"]["timeouts"], 2);
        t.ok(0.0, json!({"do": "period", "value": 5}));
        let v = t.view(0.0);
        assert_eq!((&v["left"]["timeouts"], &v["clock"], &v["period_text"]), (&json!(0), &json!(""), &json!("OT")));
        assert!(t.act(0.0, json!({"do": "clock", "mode": "start"})).is_err());
        t.g.swap_sides();
    }
}
