//! Port of apps/lolhud/lolhud/cams.py: player webcams on the HUD, on
//! scc_shared's Player Cam hub.
//!
//! Each team's cam shows one player at a time: whoever the action is on. A
//! player's cam is either a link (a VDO.Ninja view link, say) shown in the
//! overlay as-is, or a cam connected straight to the HUD from the player's
//! PC (the Player Cam client) and sent peer to peer over the local network
//! (WebRTC), with this app passing the connection messages between them.
//!
//! Who the action is on comes from, in order:
//!   1. a cam pinned to a player in the control panel;
//!   2. the "director": the PC whose game goes to air reads the player name
//!      tags on its screen and reports the players nearest the middle;
//!   3. the players in the latest kill.

use crate::ocr::Ocr;
use crate::pil::{Filter, Img};
use crate::py::{self, fnum, round0, round_n};
use parking_lot::Mutex;
use scc_core::log::Log;
use scc_core::pyjson::{py_str, truthy};
use scc_core::util::now;
use scc_shared::cams::CamHub as Hub;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

pub const SIDES: [&str; 2] = ["left", "right"];
pub const LONG_POLL: f64 = scc_shared::cams::LONG_POLL;
pub const GONE_AFTER: f64 = scc_shared::cams::GONE_AFTER;
/// seconds a director report counts for
pub const DIRECTOR_FRESH: f64 = 6.0;
/// seconds of game time a kill keeps the cams on its players
pub const FIGHT_FRESH: f64 = 12.0;

/// `SEATS`: "left-1".."right-5".
pub fn seats() -> Vec<String> {
    SIDES.iter().flat_map(|s| (1..=5).map(move |n| format!("{}-{}", s, n))).collect()
}

fn other(side: &str) -> &'static str {
    if side == "left" {
        "right"
    } else {
        "left"
    }
}

/// Python `==` between JSON values (1 == 1.0 == True).
pub fn py_eq(a: &Value, b: &Value) -> bool {
    let n = |v: &Value| -> Option<f64> {
        match v {
            Value::Number(x) => x.as_f64(),
            Value::Bool(b) => Some(*b as i64 as f64),
            _ => None,
        }
    };
    match (n(a), n(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

struct Focus {
    /// {"at", "left", "right", "seen", "source"}
    at: f64,
    dir: [Value; 2],
    seen: Value,
    source: String,
    shown: [Value; 2],
    why: [String; 2],
    changed: [f64; 2],
}

/// `CamHub`: passes WebRTC connection messages between player cams
/// (publishers) and the overlays showing them (viewers), keeps track of
/// which cam is in which seat ("" for none), and decides which player each
/// team's cam shows.
pub struct CamHub {
    pub hub: Hub<String>,
    focus: Mutex<Focus>,
    log: Arc<Log>,
}

impl CamHub {
    pub fn new(log: Arc<Log>) -> CamHub {
        let l = log.clone();
        CamHub {
            hub: Hub::new("overlay", move |seat: &String| {
                if !seat.is_empty() {
                    l.info("Player cam disconnected");
                }
            }),
            focus: Mutex::new(Focus {
                at: 0.0,
                dir: [Value::Null, Value::Null],
                seen: json!([]),
                source: String::new(),
                shown: [Value::Null, Value::Null],
                why: [String::new(), String::new()],
                changed: [0.0, 0.0],
            }),
            log,
        }
    }

    // --- connection messages ----------------------------------------------

    /// `poll(peer, seat, claim, label, wait)`: a cam or overlay checking in.
    /// Waits up to `wait` seconds for messages. A cam passes its seat, and
    /// claim=True when its user picks one (otherwise the hub's seat stands:
    /// "Swap teams" moves cams). `wait` is the request's "wait" (20 when
    /// missing).
    pub fn poll(&self, peer: &str, seat: Option<&Value>, claim: bool, label: Option<&Value>, wait: Option<&Value>) -> Result<Value, String> {
        if peer.is_empty() || peer.chars().count() > 64 {
            return Err("Bad peer id".into());
        }
        let wait = scc_shared::cams::wait_secs(wait, LONG_POLL)?;
        let seat = seat.filter(|s| !s.is_null());
        let label = label.filter(|l| !l.is_null());
        let log = self.log.clone();
        let (seat_now, messages) = self.hub.poll(peer, wait, |st| {
            if let Some(seat) = seat {
                let seat_s = match seat {
                    Value::String(s) if s.is_empty() || seats().contains(s) => s.clone(),
                    _ => return Err("Unknown seat".into()),
                };
                let known = st.ids.contains(peer);
                if claim || !known {
                    let others: Vec<String> =
                        st.ids.iter().filter(|(p, s)| *p != peer && **s == seat_s && !seat_s.is_empty()).map(|(p, _)| p.clone()).collect();
                    for o in others {
                        // one cam per seat: the newest wins
                        st.ids.insert(&o, String::new());
                        st.notify_replaced(&o);
                    }
                    if !known || claim {
                        let l = match label {
                            Some(l) if truthy(l) => py_str(l),
                            _ => "camera".into(),
                        };
                        log.info(format!(
                            "Player cam {}: {} as {}",
                            if !known { "connected" } else { "moved" },
                            l,
                            if seat_s.is_empty() { "no seat" } else { &seat_s }
                        ));
                    }
                    st.ids.insert(peer, seat_s.clone());
                }
                if let Some(l) = label {
                    st.labels.insert(peer, py_str(l).chars().take(60).collect());
                } else if seat_s.is_empty() {
                    st.labels.remove(peer); // (a cam leaving)
                }
            }
            Ok(())
        })?;
        Ok(json!({"seat": seat_now, "messages": messages}))
    }

    /// `send(to, sender, data, ip)`: a message for a peer.
    pub fn send(&self, to: &str, sender: &str, data: &Value, ip: Option<&str>) -> Result<(), String> {
        self.hub.send(to, sender, data, ip)
    }

    /// `swap_sides()`: teams swapped left/right: their cams go with them.
    pub fn swap_sides(&self) {
        self.hub.with(|st| {
            for (_, seat) in st.ids.0.iter_mut() {
                if let Some((side, slot)) = seat.split_once('-') {
                    *seat = format!("{}-{}", other(side), slot);
                }
            }
        });
        let mut f = self.focus.lock();
        f.shown.swap(0, 1);
    }

    pub fn seat_of(&self, peer: &str) -> Option<String> {
        self.hub.with(|st| st.ids.get(peer).cloned())
    }

    /// `all_cams()`: every cam connected, with or without a seat yet (the
    /// GFX Engine's Camera Control Room): [{"id", "seat", "label"}].
    pub fn all_cams(&self) -> Vec<Value> {
        self.hub.all_cams().into_iter().map(|(id, seat, label)| json!({"id": id, "seat": seat.unwrap_or_default(), "label": label})).collect()
    }

    /// `publishers()`: {"left-1": {"id": ..., "label": ...}} for the cams connected now.
    pub fn publishers(&self) -> Value {
        let mut out = Map::new();
        for (id, seat, label) in self.hub.publishers() {
            if !seat.is_empty() {
                out.insert(seat, json!({"id": id, "label": label}));
            }
        }
        Value::Object(out)
    }

    // --- who's on screen ----------------------------------------------------

    /// `report(focus, seen, source)`: the director's latest read.
    pub fn report(&self, focus: &Value, seen: Value, source: &str) {
        let mut f = self.focus.lock();
        f.at = now();
        f.dir = [focus.get("left").cloned().unwrap_or(Value::Null), focus.get("right").cloned().unwrap_or(Value::Null)];
        f.seen = if truthy(&seen) { seen } else { json!([]) };
        f.source = source.to_string();
    }

    /// `resolve(cfg, detail)`: which player (1-5) each team's cam shows now,
    /// with the reason.
    pub fn resolve(&self, cfg: &Value, detail: &Value) -> Value {
        let empty = json!({});
        let cams = cfg.get("cams").unwrap_or(&empty);
        let t = now();
        let mut f = self.focus.lock();
        let fresh = t - f.at < DIRECTOR_FRESH;
        let fight = detail.get("fight").filter(|x| truthy(x));
        let fight_on = fight
            .map(|fi| {
                let d = py::float(detail.get("game_time")) - py::float(fi.get("time"));
                (0.0..FIGHT_FRESH).contains(&d)
            })
            .unwrap_or(false);
        for (i, side) in SIDES.iter().enumerate() {
            let pin = py::int(cams.get("pin").filter(|p| truthy(p)).and_then(|p| p.get(*side)));
            let (mut want, mut why) = (Value::Null, "");
            if (1..=5).contains(&pin) {
                want = json!(pin);
                why = "pinned";
            } else if cams.get("auto").map(truthy).unwrap_or(true) {
                if fresh && truthy(&f.dir[i]) {
                    want = f.dir[i].clone();
                    why = "on screen";
                } else if let (true, Some(v)) = (fight_on, fight.and_then(|fi| fi.get(*side)).filter(|v| truthy(v))) {
                    want = v.clone();
                    why = "latest kill";
                }
            }
            if want.is_null() || py_eq(&want, &f.shown[i]) {
                if !want.is_null() {
                    f.why[i] = why.to_string();
                }
                continue;
            }
            let hold = cams.get("hold").map(|h| py::float(Some(h))).unwrap_or(3.0);
            if why == "pinned" || f.shown[i].is_null() || t - f.changed[i] >= hold {
                f.shown[i] = want;
                f.why[i] = why.to_string();
                f.changed[i] = t;
            }
        }
        json!({"left": f.shown[0], "right": f.shown[1], "why": {"left": f.why[0], "right": f.why[1]}})
    }

    /// `info(cfg, detail)`.
    pub fn info(&self, cfg: &Value, detail: &Value) -> Value {
        let focus = self.resolve(cfg, detail);
        let publishers = self.publishers();
        let f = self.focus.lock();
        let age = if f.at != 0.0 { fnum(round_n(now() - f.at, 1)) } else { Value::Null };
        json!({"focus": focus, "publishers": publishers,
               "director": {"left": f.dir[0], "right": f.dir[1], "seen": f.seen, "source": f.source, "age": age}})
    }
}

// --- reading name tags ------------------------------------------------------

/// `normalise(text)`.
pub fn normalise(text: &str) -> String {
    let ascii: String = text.nfkd().filter(|c| c.is_ascii()).collect();
    ascii
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .map(|c| match c {
            '0' => 'o',
            '1' => 'l',
            '5' => 's',
            '8' => 'b',
            c => c,
        })
        .collect()
}

/// `seat_by_riot_id(riot_id, roster)`: the seat ("left-1".."right-5") of the
/// player in the game with that Riot ID, or None.
pub fn seat_by_riot_id(riot_id: Option<&Value>, roster: Option<&Value>) -> Option<String> {
    let rid = py::s(riot_id);
    let key = normalise(rid.split('#').next().unwrap_or(""));
    if key.is_empty() {
        return None;
    }
    let roster = roster.filter(|r| truthy(r))?;
    for side in SIDES {
        let players = roster.get(side).filter(|v| truthy(v)).and_then(Value::as_array);
        for (i, p) in players.into_iter().flatten().enumerate() {
            let slot = i + 1;
            if slot <= 5 && truthy(p) {
                if let Some(name) = p.get("name").filter(|n| truthy(n)) {
                    if normalise(&py_str(name)) == key {
                        return Some(format!("{}-{}", side, slot));
                    }
                }
            }
        }
    }
    None
}

/// `_names_match(name, line)`: is the (normalised) name in the (normalised)
/// OCR line? Allows a misread letter in longer names.
pub fn names_match(name: &str, line: &str) -> bool {
    let n = name.chars().count();
    let l = line.chars().count();
    if n < 3 || line.is_empty() {
        return false;
    }
    if line.contains(name) {
        return true;
    }
    if n < 5 || l + 1 < n {
        return false;
    }
    let lc: Vec<char> = line.chars().collect();
    for size in [n - 1, n, n + 1] {
        let count = if l >= size { l - size + 1 } else { 0 }.max(1);
        for i in 0..count {
            let end = (i + size).min(l);
            let piece: String = lc[i.min(l)..end].iter().collect();
            if crate::difflib::ratio(name, &piece) >= 0.83 {
                return true;
            }
        }
    }
    false
}

/// `find_players(lines, roster)`: players whose name tag is in the OCR lines.
pub fn find_players(lines: &[(String, (f64, f64, f64, f64))], roster: &Value) -> Vec<Value> {
    let mut found: Vec<((String, Value), Vec<(f64, f64)>)> = Vec::new();
    let norm: Vec<(String, (f64, f64, f64, f64))> = lines.iter().map(|(t, b)| (normalise(t), *b)).collect();
    for side in SIDES {
        let players = roster.get(side).filter(|v| truthy(v)).and_then(Value::as_array);
        for p in players.into_iter().flatten() {
            if p.get("dead").map(truthy).unwrap_or(false) {
                continue;
            }
            let mut names: Vec<String> = Vec::new();
            for n in p.get("names").filter(|v| truthy(v)).and_then(Value::as_array).into_iter().flatten() {
                if truthy(n) {
                    let k = normalise(&py_str(n));
                    if !names.contains(&k) {
                        names.push(k);
                    }
                }
            }
            if let Some(c) = p.get("champion_name").filter(|v| truthy(v)) {
                let k = normalise(&py_str(c));
                if !names.contains(&k) {
                    names.push(k);
                }
            }
            for (text, (x, y, w, h)) in &norm {
                if names.iter().any(|n| names_match(n, text)) {
                    let key = (side.to_string(), p.get("slot").cloned().unwrap_or(Value::Null));
                    let spot = (x + w / 2.0, y + h / 2.0);
                    match found.iter_mut().find(|(k, _)| k.0 == key.0 && py_eq(&k.1, &key.1)) {
                        Some((_, spots)) => spots.push(spot),
                        None => found.push((key, vec![spot])),
                    }
                }
            }
        }
    }
    found
        .into_iter()
        .flat_map(|((s, slot), spots)| spots.into_iter().map(move |(x, y)| json!({"side": s, "slot": slot, "x": round0(x), "y": round0(y)})))
        .collect()
}

/// `pick_focus(seen, centre)`: each team's player nearest the middle of the
/// screen, or None.
pub fn pick_focus(seen: &[Value], centre: (f64, f64)) -> Value {
    let (cx, cy) = centre;
    let mut best: Vec<(String, f64, Value)> = Vec::new();
    for p in seen {
        // The tag sits above the champion; aim at the champion.
        let (x, y) = (py::float(p.get("x")), py::float(p.get("y")));
        let d = (x - cx).powi(2) + (y + 60.0 - cy).powi(2);
        let side = py::s(p.get("side"));
        match best.iter_mut().find(|b| b.0 == side) {
            Some(b) => {
                if d < b.1 {
                    b.1 = d;
                    b.2 = p.get("slot").cloned().unwrap_or(Value::Null);
                }
            }
            None => best.push((side, d, p.get("slot").cloned().unwrap_or(Value::Null))),
        }
    }
    let get = |s: &str| best.iter().find(|b| b.0 == s).map(|b| b.2.clone()).unwrap_or(Value::Null);
    json!({"left": get("left"), "right": get("right")})
}

pub type RosterFn = Box<dyn Fn() -> Option<Value> + Send + Sync>;
pub type SendFn = Box<dyn Fn(Value, Value) -> Result<(), String> + Send + Sync>;
pub type EnabledFn = Box<dyn Fn() -> bool + Send + Sync>;

/// One read: (focus, seen, image, lines).
pub type DirectorRead = (Value, Vec<Value>, Img, Vec<(String, (f64, f64, f64, f64))>);

/// `Director`: reads the player name tags off this PC's League screen and
/// reports which player of each team is nearest the middle (Windows only).
pub struct Director {
    config: Arc<crate::config::Config>,
    get_roster: RosterFn,
    send: SendFn,
    pub enabled: Mutex<EnabledFn>,
    pub status: Mutex<String>,
    pending: Mutex<Value>,
    steady: Mutex<[Value; 2]>,
    stop: Arc<AtomicBool>,
    ocr: Mutex<Option<Arc<dyn Ocr>>>,
}

pub const INTERVAL: f64 = 0.6;

impl Director {
    pub fn new(config: Arc<crate::config::Config>, get_roster: RosterFn, send: SendFn) -> Arc<Director> {
        Arc::new(Director {
            config,
            get_roster,
            send,
            enabled: Mutex::new(Box::new(|| false)),
            status: Mutex::new("off".into()),
            pending: Mutex::new(json!({})),
            steady: Mutex::new([Value::Null, Value::Null]),
            stop: Arc::new(AtomicBool::new(false)),
            ocr: Mutex::new(None),
        })
    }

    pub fn start(self: &Arc<Self>) {
        let me = Arc::downgrade(self);
        let stop = self.stop.clone();
        std::thread::Builder::new()
            .name("lol-director".into())
            .spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let Some(d) = me.upgrade() else { return };
                    let wait = d.run_once();
                    drop(d);
                    if crate::draft::sleep_unless(&stop, wait) {
                        return;
                    }
                }
            })
            .expect("thread");
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn status(&self) -> String {
        self.status.lock().clone()
    }

    /// Tests: the text recognition to use.
    pub fn set_ocr(&self, ocr: Arc<dyn Ocr>) {
        *self.ocr.lock() = Some(ocr);
    }

    fn engine(&self) -> Result<Arc<dyn Ocr>, String> {
        let mut o = self.ocr.lock();
        if o.is_none() {
            if !cfg!(windows) {
                return Err("Reading the screen only works on Windows".into());
            }
            *o = Some(Arc::new(crate::ocr::WindowsOcr::new()?));
        }
        Ok(o.clone().unwrap())
    }

    /// `read_once()`: one read, or the reason it couldn't.
    pub fn read_once(&self) -> Result<DirectorRead, String> {
        let roster = (self.get_roster)();
        let has = roster.as_ref().map(|r| SIDES.iter().any(|s| r.get(*s).map(truthy).unwrap_or(false))).unwrap_or(false);
        let Some(roster) = roster.filter(|_| has) else { return Err("No game: waiting for the players' names".into()) };
        let ocr = self.engine()?;
        let (image, _height) = crate::ocr::capture(true, None)?;
        let k = image.h as f64 / 1080.0;
        let area = self.config.with(|c| c.get("cams").and_then(|c| c.get("director_area")).filter(|a| truthy(a)).cloned());
        let area = area.unwrap_or(json!([120, 110, 1680, 690]));
        let a: Vec<f64> = area.as_array().map(|v| v.iter().map(|x| py::float(Some(x))).collect()).unwrap_or_default();
        let (ax, ay, aw, ah) = (a.first().copied().unwrap_or(0.0), a.get(1).copied().unwrap_or(0.0), a.get(2).copied().unwrap_or(0.0), a.get(3).copied().unwrap_or(0.0));
        // The area is for a 16:9 screen, centred like the game's HUD.
        let left = (image.w as f64 - 1920.0 * k) / 2.0;
        let bx = ((left + ax * k) as i64, (ay * k) as i64, (left + (ax + aw) * k) as i64, ((ay + ah) * k) as i64);
        let mut crop = image.crop(bx.0, bx.1, bx.2, bx.3);
        // Small text reads better bigger, but Windows' text recognition takes
        // at most 2600 pixels a side.
        let scale = 2.0f64.min(2590.0 / crop.w.max(crop.h).max(1) as f64);
        if (scale - 1.0).abs() > 0.01 {
            crop = crop.resize(round0(crop.w as f64 * scale) as usize, round0(crop.h as f64 * scale) as usize, Filter::Bicubic);
        }
        let lines: Vec<(String, (f64, f64, f64, f64))> = ocr
            .read_lines(&crop)?
            .into_iter()
            .map(|(t, (x, y, w, h))| (t, (bx.0 as f64 + x / scale, bx.1 as f64 + y / scale, w / scale, h / scale)))
            .collect();
        let seen = find_players(&lines, &roster);
        let focus = pick_focus(&seen, (image.w as f64 / 2.0, image.h as f64 / 2.0));
        Ok((focus, seen, image, lines))
    }

    /// One turn of `_run`; returns how long to wait.
    fn run_once(&self) -> f64 {
        if !(self.enabled.lock())() {
            *self.status.lock() = "off".into();
            return 1.0;
        }
        match self.read_once() {
            Ok((focus, seen, _, _)) => {
                // A new player must be seen twice running, so one misread
                // doesn't switch the cam.
                let steady = {
                    let mut steady = self.steady.lock();
                    let mut pending = self.pending.lock();
                    for (i, side) in SIDES.iter().enumerate() {
                        let f = focus.get(*side).cloned().unwrap_or(Value::Null);
                        if f.is_null() || pending.get(*side).map(|p| py_eq(p, &f)).unwrap_or(false) {
                            steady[i] = f;
                        }
                    }
                    *pending = focus.clone();
                    steady.clone()
                };
                let names = seen.iter().map(|p| format!("{} {}", py::s(p.get("side")), py_str(&p["slot"]))).collect::<Vec<_>>().join(", ");
                let sent = (self.send)(json!({"left": steady[0], "right": steady[1]}), Value::Array(seen));
                *self.status.lock() = match sent {
                    Ok(()) => format!("Reading the screen: {}", if names.is_empty() { "no name tags" } else { &names }),
                    Err(e) => e,
                };
            }
            Err(e) => *self.status.lock() = e,
        }
        INTERVAL
    }
}

/// `new_id()`.
pub fn new_id() -> String {
    use rand::Rng;
    let mut r = rand::rng();
    (0..16).map(|_| format!("{:x}", r.random_range(0..16u8))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests::{cfg, dirs, load};
    use crate::state::{build_state, Extra};

    fn detail(changes: Value) -> Value {
        build_state(Some(&load()), &cfg(changes), &dirs(), Extra::default())["detail"].clone()
    }

    fn hub() -> CamHub {
        CamHub::new(scc_core::log::get("lolhud-test"))
    }

    // (test_cams.py RosterTests)
    #[test]
    fn seats_follow_positions() {
        let roster = detail(json!({}))["roster"].clone();
        let names: Vec<&str> = roster["left"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["DSG Atlas", "DSG Aelune", "DSG Wren", "DSG Ember", "DSG Quill"]);
        assert_eq!(roster["right"][2]["name"], "MU Moth");
        assert_eq!(roster["left"][1]["champion_name"], "Wukong");
    }

    #[test]
    fn latest_kill() {
        // DSG Wren (left mid) killed MU Moth (right mid).
        assert_eq!(detail(json!({}))["fight"], json!({"time": 300.1, "left": 3, "right": 3}));
        let swapped = detail(json!({"swap_sides": true}))["fight"].clone();
        assert_eq!((swapped["left"].clone(), swapped["right"].clone()), (json!(3), json!(3)));
    }

    // (test_cams.py NameTagTests)
    fn roster() -> Value {
        json!({"left": [{"slot": 1, "names": ["DSG Atlas"], "champion_name": "Gnar"},
                        {"slot": 3, "names": ["DSG Wren"], "champion_name": "Ahri"}],
               "right": [{"slot": 2, "names": ["MU Cinder"], "champion_name": "Vi"},
                         {"slot": 5, "names": ["MU Brightvale"], "champion_name": "Rakan", "dead": true}]})
    }

    fn lines(l: &[(&str, (f64, f64, f64, f64))]) -> Vec<(String, (f64, f64, f64, f64))> {
        l.iter().map(|(t, b)| (t.to_string(), *b)).collect()
    }

    fn sides(seen: &[Value]) -> Vec<(String, i64)> {
        seen.iter().map(|p| (p["side"].as_str().unwrap().to_string(), p["slot"].as_i64().unwrap())).collect()
    }

    #[test]
    fn normalise_names() {
        assert_eq!(normalise("KC Yike"), "kcyike");
        assert_eq!(normalise("Ñoño 01"), "nonool");
    }

    #[test]
    fn finds_name_tags() {
        let l = lines(&[
            ("DSG Wren", (900.0, 400.0, 80.0, 14.0)),
            ("MU Cinder", (1300.0, 300.0, 90.0, 14.0)),
            ("DSG Atlas", (200.0, 700.0, 80.0, 14.0)),
            ("12", (10.0, 10.0, 10.0, 10.0)),
        ]);
        let seen = find_players(&l, &roster());
        let mut got = sides(&seen);
        got.sort();
        assert_eq!(got, [("left".to_string(), 1), ("left".to_string(), 3), ("right".to_string(), 2)]);
        // Wren is nearer the middle than Atlas
        assert_eq!(pick_focus(&seen, (960.0, 540.0)), json!({"left": 3, "right": 2}));
    }

    #[test]
    fn misread_letter_still_matches() {
        let seen = find_players(&lines(&[("DSG Wrcn", (900.0, 400.0, 80.0, 14.0)), ("MU Cinbcr", (0.0, 0.0, 1.0, 1.0))]), &roster());
        assert_eq!(sides(&seen), [("left".to_string(), 3)]); // one letter off, not two
    }

    #[test]
    fn dead_players_and_short_names_ignored() {
        let seen = find_players(&lines(&[("MU Brightvale", (900.0, 400.0, 80.0, 14.0)), ("Vi", (900.0, 500.0, 20.0, 14.0))]), &roster());
        assert!(seen.is_empty());
        assert_eq!(pick_focus(&[], (960.0, 540.0)), json!({"left": null, "right": null}));
    }

    // (test_cams.py HubTests)
    #[test]
    fn messages_and_seats() {
        let hub = Arc::new(hub());
        let z = json!(0);
        hub.poll("cam1", Some(&json!("left-2")), true, Some(&json!("Logitech")), Some(&z)).unwrap();
        hub.poll("viewer", None, false, None, Some(&z)).unwrap();
        assert_eq!(hub.publishers(), json!({"left-2": {"id": "cam1", "label": "Logitech"}}));
        let h = hub.clone();
        let t = std::thread::spawn(move || h.poll("cam1", Some(&json!("left-2")), false, None, Some(&json!(5))).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(100));
        hub.send("cam1", "viewer", &json!({"type": "offer", "sdp": "x"}), None).unwrap();
        let got = t.join().unwrap();
        assert_eq!(got["messages"], json!([{"type": "offer", "sdp": "x", "from": "viewer"}]));
        assert!(hub.send("nobody", "viewer", &json!({"type": "offer"}), None).is_err());
        // A second cam claiming the seat takes it.
        hub.poll("cam2", Some(&json!("left-2")), true, None, Some(&z)).unwrap();
        assert_eq!(hub.publishers()["left-2"]["id"], "cam2");
        assert_eq!(hub.poll("cam1", Some(&json!("left-2")), false, None, Some(&z)).unwrap()["messages"][0]["type"], "replaced");
        // Swapping teams moves the cam; its next check-in doesn't undo that.
        hub.swap_sides();
        assert_eq!(hub.poll("cam2", Some(&json!("left-2")), false, None, Some(&z)).unwrap()["seat"], "right-2");
        assert!(hub.publishers().get("right-2").is_some());
    }

    #[test]
    fn seat_found_by_riot_id() {
        let roster = json!({"left": [{"name": "Top1"}, {"name": "Jungle1"}, {"name": "Mid1"}, {"name": "Bot1"}, {"name": "Sup1"}],
                            "right": [{"name": "Top2"}, {"name": "Jüngle2"}, {"name": ""}, {"name": "Bot2"}, {"name": "Sup2"}]});
        assert_eq!(seat_by_riot_id(Some(&json!("Mid1#NA1")), Some(&roster)).as_deref(), Some("left-3"));
        assert_eq!(seat_by_riot_id(Some(&json!("jungle2#euw")), Some(&roster)).as_deref(), Some("right-2"));
        assert_eq!(seat_by_riot_id(Some(&json!("Nobody#NA1")), Some(&roster)), None);
        assert_eq!(seat_by_riot_id(Some(&json!("#NA1")), Some(&roster)), None);
        assert_eq!(seat_by_riot_id(Some(&json!("Mid1#NA1")), Some(&json!({}))), None);
    }

    #[test]
    fn who_is_on_camera() {
        let hub = hub();
        let mut c = cfg(json!({}));
        let d = json!({"game_time": 305, "fight": {"time": 300.1, "left": 3, "right": 4}});
        assert_eq!(hub.resolve(&c, &d)["left"], 3); // the latest kill
        hub.report(&json!({"left": 1, "right": 2}), json!([]), "");
        let f = hub.resolve(&c, &d);
        assert_eq!((f["left"].clone(), f["right"].clone()), (json!(3), json!(4))); // held: switched less than 3 s ago
        c["cams"]["hold"] = json!(0);
        let f = hub.resolve(&c, &d);
        assert_eq!((f["left"].clone(), f["right"].clone(), f["why"]["left"].clone()), (json!(1), json!(2), json!("on screen")));
        c["cams"]["pin"]["right"] = json!(5);
        assert_eq!(hub.resolve(&c, &d)["right"], 5);
        c["cams"]["auto"] = json!(false);
        c["cams"]["pin"]["right"] = json!(0);
        hub.report(&json!({"left": 4, "right": 4}), json!([]), "");
        assert_eq!(hub.resolve(&c, &d)["left"], 1); // auto off: stays put
    }

    // (test_cams.py DirectorTests)
    struct FakeOcr {
        size: Mutex<(usize, usize)>,
    }

    impl Ocr for FakeOcr {
        fn read(&self, _image: &Img) -> Result<String, String> {
            Ok(String::new())
        }
        fn read_lines(&self, image: &Img) -> Result<Vec<(String, (f64, f64, f64, f64))>, String> {
            // The crop is the name-tag area at 2x: report a tag at screen
            // (1000, 500) and one at (300, 600), in crop pixels.
            *self.size.lock() = (image.w, image.h);
            let k = 2590.0 / 1680.0; // scaled up, to the most the text recognition takes
            let to_crop = |x: f64, y: f64| ((x - 120.0) * k, (y - 110.0) * k);
            let (a, b) = to_crop(1000.0, 500.0);
            let (c, d) = to_crop(300.0, 600.0);
            Ok(vec![("MU Cinder".into(), (a, b, 60.0 * k, 14.0 * k)), ("DSG Wren".into(), (c, d, 60.0 * k, 14.0 * k))])
        }
    }

    #[test]
    fn reads_tags_where_they_are_on_screen() {
        let d = tempfile::tempdir().unwrap();
        let config = Arc::new(crate::config::Config::open(&d.path().join("config.json"), d.path()).unwrap());
        let roster = detail(json!({}))["roster"].clone();
        let director = Director::new(config, Box::new(move || Some(roster.clone())), Box::new(|_, _| Ok(())));
        let fake = Arc::new(FakeOcr { size: Mutex::new((0, 0)) });
        director.set_ocr(fake.clone());
        crate::ocr::set_capture(Some(Box::new(|_, _| Ok((Img::new(1920, 1080, 3, 0), 1080.0)))));
        let r = director.read_once();
        crate::ocr::set_capture(None);
        let (focus, seen, _, _) = r.unwrap();
        assert_eq!(*fake.size.lock(), (2590, round0(690.0 * 2590.0 / 1680.0) as usize));
        assert_eq!(focus, json!({"left": 3, "right": 2}));
        let tag = seen.iter().find(|p| p["side"] == "right").unwrap();
        assert_eq!((tag["x"].clone(), tag["y"].clone()), (json!(1030), json!(507))); // centre of the tag, in screen pixels
    }
}
