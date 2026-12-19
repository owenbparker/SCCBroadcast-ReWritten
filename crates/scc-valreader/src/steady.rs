//! Port of apps/valhud/valhud/steady.py: keeping what's on air steady through
//! the odd misread (`Steady` on the observer PC, `ObservedKeeper` on the GFX PC).

use serde_json::{json, Value};

/// A value read again and again (None: nothing there). Something new over
/// nothing shows straight away; a change from one thing to another once it's
/// been read `confirm` times running; nothing, once it's lasted `lose_after`
/// seconds.
#[derive(Clone, Debug)]
pub struct Steady<T: Clone + PartialEq> {
    pub confirm: u32,
    pub lose_after: f64,
    pub value: Option<T>,
    pending: Option<T>,
    count: u32,
    gone_at: Option<f64>,
}

impl<T: Clone + PartialEq> Steady<T> {
    pub fn new(confirm: u32, lose_after: f64) -> Steady<T> {
        Steady { confirm, lose_after, value: None, pending: None, count: 0, gone_at: None }
    }

    pub fn see(&mut self, value: Option<T>, now: Option<f64>) -> Option<T> {
        let now = now.unwrap_or_else(scc_core::util::now);
        let Some(value) = value else {
            self.pending = None;
            self.count = 0;
            if self.value.is_some() {
                let gone = *self.gone_at.get_or_insert(now);
                if now - gone >= self.lose_after {
                    self.value = None;
                    self.gone_at = None;
                }
            }
            return self.value.clone();
        };
        self.gone_at = None;
        if self.value.as_ref() == Some(&value) || self.value.is_none() {
            self.value = Some(value);
            self.pending = None;
            self.count = 0;
            return self.value.clone();
        }
        self.count = if self.pending.as_ref() == Some(&value) { self.count + 1 } else { 1 };
        self.pending = Some(value.clone());
        if self.count >= self.confirm {
            self.value = Some(value);
            self.pending = None;
            self.count = 0;
        }
        self.value.clone()
    }

    pub fn reset(&mut self) {
        self.value = None;
        self.pending = None;
        self.count = 0;
        self.gone_at = None;
    }
}

/// Who's on air as spectated, from the observer's readings (GFX PC).
#[derive(Clone, Debug, Default)]
pub struct ObservedKeeper {
    pub current: Option<(String, i64)>,
    good_at: f64,
}

impl ObservedKeeper {
    pub const HOLD: f64 = 2.0;

    pub fn new() -> ObservedKeeper {
        ObservedKeeper::default()
    }

    /// who: (team, slot) the reading matched, or None. blank: the reading
    /// had nothing in it. at: when it came. Returns {"team", "slot"} or None.
    pub fn see(&mut self, who: Option<(String, i64)>, blank: bool, at: f64, now: Option<f64>, stale: f64) -> Option<Value> {
        let now = now.unwrap_or_else(scc_core::util::now);
        if now - at >= stale {
            self.current = None;
        } else if let Some(w) = who {
            self.current = Some(w);
            self.good_at = now;
        } else if blank || now - self.good_at >= Self::HOLD {
            self.current = None;
        }
        self.current.as_ref().map(|(t, s)| json!({"team": t, "slot": s}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_over_nothing_at_once_change_after_two_gone_after_a_while() {
        let mut s: Steady<&str> = Steady::new(2, 0.8);
        assert_eq!(s.see(Some("a"), Some(0.0)), Some("a"));
        assert_eq!(s.see(Some("b"), Some(0.1)), Some("a"));
        assert_eq!(s.see(Some("b"), Some(0.2)), Some("b"));
        assert_eq!(s.see(None, Some(0.3)), Some("b"));
        assert_eq!(s.see(None, Some(1.0)), Some("b"));
        assert_eq!(s.see(None, Some(1.2)), None);
    }

    #[test]
    fn keeper_holds_then_clears() {
        let mut k = ObservedKeeper::new();
        assert!(k.see(Some(("left".into(), 2)), false, 10.0, Some(10.0), 3.0).is_some());
        assert!(k.see(None, false, 11.0, Some(11.0), 3.0).is_some());
        assert!(k.see(None, false, 12.5, Some(12.5), 3.0).is_none());
        k.see(Some(("left".into(), 2)), false, 13.0, Some(13.0), 3.0);
        assert!(k.see(None, true, 13.1, Some(13.1), 3.0).is_none());
    }
}
