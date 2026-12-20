//! Port of apps/smashhud/smashhud/crews.py: crew battles: each crew has one
//! pool of stocks (12 by default) shared by its players, and the score is
//! how many it has left.
//!
//! [`CrewTracker`] turns what the screen shows (how many stock icons each
//! crew's player has, and which character it is) into events:
//!
//! - `Lost(side, n)`: the crew lost n stocks
//! - `Out(side)`: the crew's player was knocked out of the game (the crew's
//!   next player comes in)
//! - `Check(text)`: it couldn't tell who lost a game: the operator checks
//!
//! Rules it follows, as crews are played:
//! - A count only counts once it's held for STEADY seconds (no flicker).
//! - A player who won the last game comes back with the stocks they had
//!   left; if the game starts them on more and they self-destruct down to
//!   that, those stocks aren't counted (they were lost last game already,
//!   or never had).
//! - When both rows are gone for GAME_OVER seconds the game's over. The
//!   loser is the side that went to 0 while the other still had stocks;
//!   else the one with fewer; else (both on 1) the side whose character
//!   changes next game.

use serde_json::{json, Value};

pub const SIDES: [&str; 2] = ["left", "right"];
pub const STEADY: f64 = 0.8;
pub const GAME_OVER: f64 = 6.0;

/// A side: 0 left, 1 right.
pub type Side = usize;

/// `other(side)`.
pub fn other(side: Side) -> Side {
    1 - side
}

/// One of the tracker's events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Lost(Side, i64),
    Out(Side),
    Check(String),
}

impl Event {
    /// As the Python's tuple (`["lost", "left", 3]`).
    pub fn to_json(&self) -> Value {
        match self {
            Event::Lost(s, n) => json!(["lost", SIDES[*s], n]),
            Event::Out(s) => json!(["out", SIDES[*s]]),
            Event::Check(t) => json!(["check", t]),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Tie {
    stocks: [i64; 2],
    character: [Option<i64>; 2],
}

/// `CrewTracker(per_game)`.
#[derive(Clone, Debug)]
pub struct CrewTracker {
    pub per_game: i64,
    /// raw count, since when
    seen: [(Option<i64>, f64); 2],
    steady: [Option<i64>; 2],
    empty_since: Option<f64>,
    pub in_game: bool,
    expected: [i64; 2],
    last: [i64; 2],
    character: [Option<i64>; 2],
    out: Option<Side>,
    /// (character, stocks) the last game's winner kept
    carry: [Option<(Option<i64>, i64)>; 2],
    tie: Option<Tie>,
}

impl CrewTracker {
    pub fn new(per_game: i64) -> CrewTracker {
        let mut t = CrewTracker {
            per_game,
            seen: [(None, 0.0); 2],
            steady: [None; 2],
            empty_since: None,
            in_game: false,
            expected: [per_game; 2],
            last: [0; 2],
            character: [None; 2],
            out: None,
            carry: [None; 2],
            tie: None,
        };
        t.reset();
        t
    }

    pub fn reset(&mut self) {
        self.seen = [(None, 0.0); 2];
        self.steady = [None; 2];
        self.empty_since = None;
        self.in_game = false;
        self.expected = [self.per_game; 2];
        self.last = [0; 2];
        self.character = [None; 2];
        self.out = None;
        self.carry = [None; 2];
        self.tie = None;
    }

    pub fn info(&self) -> Value {
        let stocks = if self.in_game {
            json!({"left": self.last[0], "right": self.last[1]})
        } else {
            json!({"left": null, "right": null})
        };
        json!({"in_game": self.in_game, "stocks": stocks,
               "expected": {"left": self.expected[0], "right": self.expected[1]}, "unsure": self.tie.is_some()})
    }

    /// `feed(t, counts, characters)`: one reading of the screen at time t:
    /// counts (stocks shown or None), characters (id of the icon learnt)
    /// -> the events.
    pub fn feed(&mut self, t: f64, counts: [Option<i64>; 2], characters: [Option<i64>; 2]) -> Vec<Event> {
        let mut events = Vec::new();
        let raw = [counts[0].unwrap_or(0), counts[1].unwrap_or(0)];
        for s in 0..2 {
            if Some(raw[s]) != self.seen[s].0 {
                self.seen[s] = (Some(raw[s]), t);
            }
        }
        if raw.iter().any(|&v| v != 0) {
            self.empty_since = None;
        } else if self.empty_since.is_none() {
            self.empty_since = Some(t);
        }
        for s in 0..2 {
            let (value, since) = self.seen[s];
            if t - since >= STEADY && value != self.steady[s] {
                let before = std::mem::replace(&mut self.steady[s], value);
                if self.in_game {
                    events.extend(self.changed(s, before, value.unwrap_or(0), raw));
                }
            }
        }
        let truthy = |v: Option<i64>| v.is_some_and(|n| n != 0);
        if !self.in_game && truthy(self.steady[0]) && truthy(self.steady[1]) {
            events.extend(self.start(characters));
        } else if self.in_game && self.empty_since.is_some_and(|e| t - e >= GAME_OVER) {
            events.extend(self.end());
        }
        events
    }

    fn start(&mut self, characters: [Option<i64>; 2]) -> Vec<Event> {
        let mut events = Vec::new();
        if let Some(tie) = self.tie.take() {
            let changed: Vec<Side> = (0..2).filter(|&s| characters[s] != tie.character[s]).collect();
            if changed.len() == 1 {
                let loser = changed[0];
                let winner = other(loser);
                events.extend(lost(loser, tie.stocks[loser]));
                events.push(Event::Out(loser));
                self.carry[loser] = None;
                self.carry[winner] = Some((tie.character[winner], tie.stocks[winner]));
            } else {
                events.push(Event::Check("Couldn't tell who lost the last game (both were on 1 stock): check the score".into()));
            }
        }
        self.in_game = true;
        self.out = None;
        for s in 0..2 {
            self.character[s] = characters[s];
            self.expected[s] = match self.carry[s] {
                Some((ch, n)) if ch == self.character[s] => n,
                _ => self.per_game,
            };
            self.last[s] = self.steady[s].unwrap_or(0);
        }
        events
    }

    fn changed(&mut self, side: Side, before: Option<i64>, now: i64, raw: [i64; 2]) -> Vec<Event> {
        if self.out.is_some() || before.is_none() || now >= self.last[side] {
            return Vec::new();
        }
        if now == 0 && raw[other(side)] == 0 {
            return Vec::new(); // (both rows gone at once: the game's over, not a KO)
        }
        let mut events = Vec::new();
        let n = 0.max(self.last[side].min(self.expected[side]) - now);
        self.last[side] = now;
        if n != 0 {
            events.extend(lost(side, n));
        }
        if now == 0 {
            self.out = Some(side);
            events.push(Event::Out(side));
        }
        events
    }

    fn end(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        self.in_game = false;
        let mut loser = self.out;
        if loser.is_none() && self.last[0] != self.last[1] {
            let l = if self.last[1] < self.last[0] { 1 } else { 0 };
            events.extend(lost(l, self.last[l].min(self.expected[l])));
            events.push(Event::Out(l));
            loser = Some(l);
        }
        match loser {
            Some(l) => {
                let w = other(l);
                self.carry[l] = None;
                self.carry[w] = Some((self.character[w], self.last[w].min(self.expected[w])));
            }
            None => {
                self.tie = Some(Tie {
                    stocks: [self.last[0].min(self.expected[0]), self.last[1].min(self.expected[1])],
                    character: self.character,
                });
                self.carry = [None; 2];
            }
        }
        self.steady = [None; 2];
        events
    }
}

/// `_lost(side, n)`.
fn lost(side: Side, n: i64) -> Vec<Event> {
    if n > 0 {
        vec![Event::Lost(side, n)]
    } else {
        Vec::new()
    }
}
