//! The common core of every HUD's cams.py (valhud, lolhud, codhud, r6hud,
//! rlhud, eafchud): players' SCC Player Cams connect straight to the
//! overlays over the local network (WebRTC, peer to peer); the HUD only
//! passes the connection messages between a cam (publisher) and the pages
//! showing it (viewers), long-polled through `/api/cam/poll` and
//! `/api/cam/send`, and keeps track of whose cam is whose.
//!
//! What's the same in every copy is here, in [`CamHub`]:
//!
//! * the inboxes (`_inbox`, the last 50 messages a peer), when each peer was
//!   last seen (`_seen`; gone after [`GONE_AFTER`] seconds), each cam's
//!   camera name (`_label`) and each cam's identity (`T`: the team for EA FC,
//!   the Riot ID for VALORANT, the in-game name for CoD/R6, the seat for
//!   League...), all in Python dict order ([`OrderedMap`]);
//! * [`CamHub::poll`]: checks the peer id, waits up to `wait` (at most
//!   [`LONG_POLL`]) seconds for messages; the game's own part of a poll (its
//!   identity rules: one cam per team/player/seat, the log lines) is the
//!   `update` closure, run under the hub's lock with the [`HubState`];
//! * [`CamHub::send`]: a message for a peer (`{**data, "from": sender,
//!   "ip": ip}`), "Bad message" over 64 KB;
//! * [`CamHub::publishers`] / [`CamHub::all_cams`]: the cams connected now,
//!   with and without an identity.
//!
//! What differs per game stays in the HUD's crate: the identity type and
//! its cleaning (`clean_riot_id`, `clean_cam_name`, `team_key`), the text of
//! "That cam or overlay isn't connected" ([`CamHub::new`]'s `viewer`), the
//! log line when a cam goes ([`CamHub::new`]'s `on_gone`), what a poll
//! returns ({"team"}, {"riot_id"}, {"seat"}) and the matching of cams to
//! players (match_players, cam links...).
//!
//! A HUD port (see `scc-eafchud/src/cams.rs` for the whole of EA FC's):
//!
//! ```ignore
//! pub struct Hub(pub CamHub<String>);   // T = the Riot ID
//! impl Hub {
//!     pub fn new(log: Arc<Log>) -> Hub {
//!         let l = log.clone();
//!         Hub(CamHub::new("overlay", move |rid: &String| l.info(format!("Player cam disconnected: {}", rid))))
//!     }
//!     pub fn poll(&self, peer: &str, riot_id: Option<&str>, label: Option<String>, wait: f64) -> Result<Value, String> {
//!         let (rid, messages) = self.0.poll(peer, wait, |st| {
//!             if let Some(r) = riot_id {
//!                 let rid = if r.is_empty() { String::new() } else { clean_riot_id(r)? };
//!                 if !rid.is_empty() {
//!                     st.replace_where(peer, |other| other.to_lowercase() == rid.to_lowercase());
//!                 }
//!                 // ... log, st.ids.insert(peer, rid) / st.ids.remove(peer), st.labels ...
//!             }
//!             Ok(())
//!         })?;
//!         Ok(json!({"riot_id": rid, "messages": messages}))
//!     }
//! }
//! ```

use parking_lot::{Condvar, Mutex};
use scc_core::util::now;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// Seconds a poll waits for a message.
pub const LONG_POLL: f64 = 20.0;
/// A peer not seen for this long has gone.
pub const GONE_AFTER: f64 = LONG_POLL + 15.0;

/// A small map in insertion order, like a Python dict (re-setting a key
/// keeps its place; removing and setting again puts it last).
#[derive(Clone, Debug)]
pub struct OrderedMap<T>(pub Vec<(String, T)>);

impl<T> Default for OrderedMap<T> {
    fn default() -> Self {
        OrderedMap(Vec::new())
    }
}

impl<T> OrderedMap<T> {
    pub fn get(&self, k: &str) -> Option<&T> {
        self.0.iter().find(|(a, _)| a == k).map(|(_, v)| v)
    }
    pub fn get_mut(&mut self, k: &str) -> Option<&mut T> {
        self.0.iter_mut().find(|(a, _)| a == k).map(|(_, v)| v)
    }
    pub fn contains(&self, k: &str) -> bool {
        self.0.iter().any(|(a, _)| a == k)
    }
    pub fn insert(&mut self, k: &str, v: T) {
        match self.get_mut(k) {
            Some(x) => *x = v,
            None => self.0.push((k.to_string(), v)),
        }
    }
    pub fn remove(&mut self, k: &str) -> Option<T> {
        let i = self.0.iter().position(|(a, _)| a == k)?;
        Some(self.0.remove(i).1)
    }
    pub fn iter(&self) -> impl Iterator<Item = (&String, &T)> {
        self.0.iter().map(|(k, v)| (k, v))
    }
    pub fn keys(&self) -> Vec<String> {
        self.0.iter().map(|(k, _)| k.clone()).collect()
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The hub's state, as a game's poll sees it (under the hub's lock).
pub struct HubState<T> {
    /// peer id -> [messages]
    pub inbox: OrderedMap<Vec<Value>>,
    /// peer id -> last poll (`time.time()`)
    pub seen: OrderedMap<f64>,
    /// publisher id -> its identity (team, Riot ID, seat...)
    pub ids: OrderedMap<T>,
    /// publisher id -> camera name
    pub labels: OrderedMap<String>,
}

impl<T> HubState<T> {
    /// Tells `other` it was replaced (`{"from": "hub", "type": "replaced"}`).
    pub fn notify_replaced(&mut self, other: &str) {
        match self.inbox.get_mut(other) {
            Some(b) => b.push(json!({"from": "hub", "type": "replaced"})),
            None => self.inbox.insert(other, vec![json!({"from": "hub", "type": "replaced"})]),
        }
    }

    /// One cam per identity, the newest wins: every other cam whose identity
    /// `same` says is this one loses it and is told it was replaced.
    pub fn replace_where(&mut self, peer: &str, same: impl Fn(&T) -> bool) {
        let others: Vec<String> = self.ids.iter().filter(|(p, t)| *p != peer && same(t)).map(|(p, _)| p.clone()).collect();
        for other in others {
            self.ids.remove(&other);
            self.notify_replaced(&other);
        }
    }
}

/// The connection-message hub (`CamHub`), generic over the cam identity `T`.
pub struct CamHub<T: Clone + Send> {
    st: Mutex<HubState<T>>,
    cv: Condvar,
    not_connected: String,
    on_gone: Box<dyn Fn(&T) + Send + Sync>,
}

/// `float(wait or 0)` of a poll's "wait" (`default` when it's missing),
/// with Python's errors.
pub fn wait_secs(v: Option<&Value>, default: f64) -> Result<f64, String> {
    match v {
        None => Ok(default),
        Some(Value::Null) => Ok(0.0),
        Some(Value::Bool(b)) => Ok(*b as i64 as f64),
        Some(Value::Number(n)) => Ok(n.as_f64().unwrap_or(0.0)),
        Some(Value::String(s)) if s.is_empty() => Ok(0.0),
        Some(Value::String(s)) => {
            let t = s.trim().to_ascii_lowercase().replace('_', "");
            match t.as_str() {
                "inf" | "+inf" | "infinity" | "+infinity" => Ok(f64::INFINITY),
                "-inf" | "-infinity" => Ok(f64::NEG_INFINITY),
                "nan" | "+nan" | "-nan" => Ok(f64::NAN),
                _ => t.parse::<f64>().map_err(|_| format!("could not convert string to float: '{}'", s)),
            }
        }
        Some(Value::Array(a)) if a.is_empty() => Ok(0.0),
        Some(Value::Object(o)) if o.is_empty() => Ok(0.0),
        Some(Value::Array(_)) => Err("float() argument must be a string or a real number, not 'list'".into()),
        Some(Value::Object(_)) => Err("float() argument must be a string or a real number, not 'dict'".into()),
    }
}

impl<T: Clone + Send> CamHub<T> {
    /// `viewer`: what the pages showing cams are called in "That cam or
    /// {viewer} isn't connected" ("overlay"; EA FC: "page"). `on_gone`: a
    /// cam with an identity went quiet (logs "Player cam disconnected: ...").
    pub fn new(viewer: &str, on_gone: impl Fn(&T) + Send + Sync + 'static) -> CamHub<T> {
        CamHub {
            st: Mutex::new(HubState {
                inbox: OrderedMap::default(),
                seen: OrderedMap::default(),
                ids: OrderedMap::default(),
                labels: OrderedMap::default(),
            }),
            cv: Condvar::new(),
            not_connected: format!("That cam or {} isn't connected", viewer),
            on_gone: Box::new(on_gone),
        }
    }

    fn touch(&self, st: &mut HubState<T>, peer: &str) {
        let t = now();
        st.seen.insert(peer, t);
        let gone: Vec<String> = st.seen.iter().filter(|(_, s)| t - **s > GONE_AFTER).map(|(p, _)| p.clone()).collect();
        for p in gone {
            st.seen.remove(&p);
            st.inbox.remove(&p);
            st.labels.remove(&p);
            if let Some(id) = st.ids.remove(&p) {
                (self.on_gone)(&id);
            }
        }
    }

    /// A cam or viewer checking in: `update` (the game's part) runs first,
    /// then it waits up to `wait` seconds (0..LONG_POLL) for messages.
    /// Returns the peer's identity now and its messages.
    pub fn poll(
        &self,
        peer: &str,
        wait: f64,
        update: impl FnOnce(&mut HubState<T>) -> Result<(), String>,
    ) -> Result<(Option<T>, Vec<Value>), String> {
        if peer.is_empty() || peer.chars().count() > 64 {
            return Err("Bad peer id".into());
        }
        let secs = if wait.is_nan() { 0.0 } else { wait.clamp(0.0, LONG_POLL) };
        let deadline = Instant::now() + Duration::from_secs_f64(secs);
        let mut st = self.st.lock();
        self.touch(&mut st, peer);
        update(&mut st)?;
        while st.inbox.get(peer).map(|b| b.is_empty()).unwrap_or(true) && Instant::now() < deadline {
            let _ = self.cv.wait_until(&mut st, deadline);
            self.touch(&mut st, peer);
        }
        let id = st.ids.get(peer).cloned();
        let messages = st.inbox.remove(peer).unwrap_or_default();
        Ok((id, messages))
    }

    /// A message for a peer. `ip`: where the sender is, as this app sees it
    /// (WebRTC hides a PC's own address behind a ".local" name: the other end
    /// puts this address in its place).
    pub fn send(&self, to: &str, sender: &str, data: &Value, ip: Option<&str>) -> Result<(), String> {
        let Some(obj) = data.as_object() else { return Err("Bad message".into()) };
        if scc_core::pyjson::dumps(data).len() > 64 * 1024 {
            return Err("Bad message".into());
        }
        let mut st = self.st.lock();
        if !st.seen.contains(to) {
            return Err(self.not_connected.clone());
        }
        let mut msg = obj.clone();
        msg.insert("from".into(), Value::String(sender.into()));
        if let Some(ip) = ip.filter(|i| !i.is_empty()) {
            msg.insert("ip".into(), Value::String(ip.into()));
        }
        if !st.inbox.contains(to) {
            st.inbox.insert(to, vec![]);
        }
        let b = st.inbox.get_mut(to).unwrap();
        b.push(Value::Object(msg));
        if b.len() > 50 {
            let cut = b.len() - 50;
            b.drain(..cut);
        }
        self.cv.notify_all();
        Ok(())
    }

    /// The cams connected now that have an identity: [(id, identity, label)]
    /// in the order they got it.
    pub fn publishers(&self) -> Vec<(String, T, String)> {
        let st = self.st.lock();
        let t = now();
        st.ids
            .iter()
            .filter(|(p, _)| t - st.seen.get(p).copied().unwrap_or(0.0) < GONE_AFTER)
            .map(|(p, id)| (p.clone(), id.clone(), st.labels.get(p).cloned().unwrap_or_default()))
            .collect()
    }

    /// Every cam connected (each that gave a camera name), with or without an
    /// identity yet: [(id, identity, label)].
    pub fn all_cams(&self) -> Vec<(String, Option<T>, String)> {
        let st = self.st.lock();
        let t = now();
        st.labels
            .iter()
            .filter(|(p, _)| t - st.seen.get(p).copied().unwrap_or(0.0) < GONE_AFTER)
            .map(|(p, label)| (p.clone(), st.ids.get(p).cloned(), label.clone()))
            .collect()
    }

    /// Runs `f` on the state under the hub's lock (seat moves, swaps...).
    pub fn with<R>(&self, f: impl FnOnce(&mut HubState<T>) -> R) -> R {
        f(&mut self.st.lock())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_pass_and_peers_go() {
        let hub: CamHub<String> = CamHub::new("overlay", |_| {});
        assert_eq!(hub.send("v", "c", &json!({"type": "offer"}), None).unwrap_err(), "That cam or overlay isn't connected");
        hub.poll("v", 0.0, |_| Ok(())).unwrap();
        hub.send("v", "c", &json!({"type": "offer", "from": "x"}), Some("10.0.0.2")).unwrap();
        let (_, m) = hub.poll("v", 0.0, |_| Ok(())).unwrap();
        assert_eq!(m, vec![json!({"type": "offer", "from": "c", "ip": "10.0.0.2"})]);
        assert_eq!(hub.send("v", "c", &json!([1]), None).unwrap_err(), "Bad message");
        assert_eq!(hub.poll("", 0.0, |_| Ok(())).unwrap_err(), "Bad peer id");
        // a long poll wakes for a message
        let hub = std::sync::Arc::new(hub);
        let h2 = hub.clone();
        let t = std::thread::spawn(move || h2.poll("v", 5.0, |_| Ok(())).unwrap().1);
        std::thread::sleep(Duration::from_millis(200));
        hub.send("v", "c", &json!({"n": 1}), None).unwrap();
        assert_eq!(t.join().unwrap().len(), 1);
        // the newest of the same identity wins
        hub.poll("a", 0.0, |st| {
            st.ids.insert("a", "x".into());
            Ok(())
        })
        .unwrap();
        hub.poll("b", 0.0, |st| {
            st.replace_where("b", |t| t == "x");
            st.ids.insert("b", "x".into());
            Ok(())
        })
        .unwrap();
        assert_eq!(hub.publishers().iter().map(|p| p.0.clone()).collect::<Vec<_>>(), vec!["b"]);
        assert_eq!(hub.poll("a", 0.0, |_| Ok(())).unwrap().1[0]["type"], "replaced");
        assert_eq!(wait_secs(Some(&json!("x")), 20.0).unwrap_err(), "could not convert string to float: 'x'");
        assert_eq!(wait_secs(None, 20.0).unwrap(), 20.0);
    }
}
