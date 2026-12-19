//! Port of apps/gfxengine/gfxengine/live.py: what's on air, the Preview and
//! Program buses.
//!
//! Each bus has the graphics that are on it and the field values they show.
//! Graphics are cued up and edited on Preview, then Take puts them on Program
//! with a transition and clears Preview. A bus shows one board and one lower
//! third at a time, and any number of overlays.
//!
//! ```text
//! {"preview": {"on": [comp ids], "values": {comp id: {field: value}}, "seq"},
//!  "program": {...same...},
//!  "take": {"seq", "transition": {...}, "comps": [ids] or null, "at"}}
//! ```

use crate::error::{key, val, R};
use crate::project::Workspace;
use crate::py::{g, list};
use parking_lot::ReentrantMutex;
use scc_core::pyjson;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

pub const BUSES: [&str; 2] = ["preview", "program"];
pub const KINDS: [&str; 3] = ["board", "lower third", "overlay"];
pub const ONE_AT_A_TIME: [&str; 2] = ["board", "lower third"];

fn bus() -> Value {
    json!({"on": [], "values": {}, "seq": 0})
}

type Listener = Arc<dyn Fn() + Send + Sync>;

pub struct Live {
    ws: Arc<Workspace>,
    pub path: PathBuf,
    state: ReentrantMutex<RefCell<Value>>,
    listeners: parking_lot::Mutex<Vec<Listener>>,
}

fn seq_up(b: &mut Value) {
    let n = b["seq"].as_i64().unwrap_or(0);
    b["seq"] = json!(n + 1);
}

impl Live {
    pub fn new(ws: Arc<Workspace>, path: Option<PathBuf>) -> Live {
        let path = path.unwrap_or_else(|| ws.folder.join("live.json"));
        let mut state = json!({"preview": bus(), "program": bus(), "take": {"seq": 0, "transition": {"type": "cut"}, "comps": null}});
        let log = crate::log();
        let saved = scc_core::safefile::read_json_with(
            &path,
            Some(json!({})),
            &scc_core::safefile::ReadOpts { what: Some("What was on air (live.json)"), log: Some(&log), ..Default::default() },
        )
        .unwrap_or_else(|| json!({}));
        for b in BUSES {
            if let Some(o) = saved.get(b).and_then(Value::as_object) {
                for (k, v) in o {
                    state[b][k] = v.clone();
                }
            }
        }
        let live = Live { ws, path, state: ReentrantMutex::new(RefCell::new(state)), listeners: Default::default() };
        // (graphics that are gone since, off the buses)
        let ids = live.ids();
        {
            let s = live.state.lock();
            let mut st = s.borrow_mut();
            for b in BUSES {
                let on: Vec<Value> = list(&st[b]["on"]).iter().filter(|c| c.as_str().is_some_and(|c| ids.contains(c))).cloned().collect();
                st[b]["on"] = Value::Array(on);
            }
        }
        live
    }

    pub fn on_change(&self, f: impl Fn() + Send + Sync + 'static) {
        self.listeners.lock().push(Arc::new(f));
    }

    pub fn get(&self) -> Value {
        self.state.lock().borrow().clone()
    }

    /// Reads the state in place.
    pub fn with<T>(&self, f: impl FnOnce(&Value) -> T) -> T {
        let s = self.state.lock();
        let b = s.borrow();
        f(&b)
    }

    fn changed(&self) {
        let snapshot = {
            let s = self.state.lock();
            let st = s.borrow();
            pyjson::dumps(&json!({"preview": st["preview"], "program": st["program"]}))
        };
        if let Err(e) = scc_core::safefile::write_text(&self.path, &snapshot, false) {
            crate::log().log_once("live-save", format!("Couldn't save live.json: {}", e), "warn", 60.0);
        }
        let ls: Vec<Listener> = self.listeners.lock().clone();
        for f in ls {
            f();
        }
    }

    fn ids(&self) -> HashSet<String> {
        let p = self.ws.snapshot();
        list(g(&p, "compositions")).iter().filter_map(|c| g(c, "id").as_str().map(String::from)).collect()
    }

    /// The transition to play, by id (default: the project's default).
    pub fn transition(&self, tid: Option<&Value>) -> R<Value> {
        let project = self.ws.snapshot();
        let tid = match tid {
            Some(t) if crate::py::truthy(t) => t.clone(),
            _ => g(&project, "default_transition").clone(),
        };
        let t = list(g(&project, "transitions")).iter().find(|t| g(t, "id") == &tid).cloned();
        if let Some(t) = t {
            return Ok(t);
        }
        if tid == "cut" {
            return Ok(json!({"id": "cut", "name": "Cut", "type": "cut"}));
        }
        let shown = match &tid {
            Value::String(s) => crate::error::py_repr(s),
            Value::Null => "None".into(),
            other => crate::py::repr_value(other),
        };
        Err(key(format!("No transition {}", shown)))
    }

    /// For one graphic in or out: the transition asked for, else the graphic's own animation.
    fn quick(&self, tid: &str) -> Value {
        self.ws.transition(tid).unwrap_or_else(|| json!({"id": "animate", "type": "animate"}))
    }

    /// on, plus the graphics in new: each board or lower third replaces the one of its kind.
    fn with_new(&self, on: &[Value], new: &[Value]) -> Vec<Value> {
        let p = self.ws.snapshot();
        let comps = list(g(&p, "compositions"));
        let kind_of = |id: &Value| -> Option<String> {
            comps.iter().find(|c| g(c, "id") == id).map(|c| {
                let k = g(c, "kind");
                if crate::py::truthy(k) {
                    crate::py::pystr(k)
                } else {
                    "overlay".into()
                }
            })
        };
        let mut out: Vec<Value> = on.to_vec();
        for cid in new {
            let kind = kind_of(cid);
            if let Some(k) = &kind {
                if ONE_AT_A_TIME.contains(&k.as_str()) {
                    out.retain(|i| kind_of(i).as_deref() != Some(k));
                }
            }
            if !out.contains(cid) {
                out.push(cid.clone());
            }
        }
        // (in the project's order, which is also their stacking order)
        comps.iter().map(|c| g(c, "id")).filter(|i| out.contains(i)).cloned().collect()
    }

    // --- Preview -------------------------------------------------------

    /// Put a graphic on Preview (or take it off).
    pub fn cue(&self, cid: &str, on: bool) -> R<()> {
        if !self.ids().contains(cid) {
            return Err(key("No such graphic"));
        }
        {
            let s = self.state.lock();
            let on_now: Vec<Value> = list(&s.borrow()["preview"]["on"]).to_vec();
            let new = if on {
                self.with_new(&on_now, &[json!(cid)])
            } else {
                on_now.into_iter().filter(|i| i != cid).collect()
            };
            let mut st = s.borrow_mut();
            st["preview"]["on"] = Value::Array(new);
            seq_up(&mut st["preview"]);
        }
        self.changed();
        Ok(())
    }

    /// Change a graphic's field values on a bus ("preview", "program" or "both").
    pub fn set_values(&self, cid: &str, values: &Value, bus: &str) -> R<()> {
        if !self.ids().contains(cid) {
            return Err(key("No such graphic"));
        }
        let buses: Vec<&str> = if bus == "both" { BUSES.to_vec() } else { vec![bus] };
        {
            let s = self.state.lock();
            let mut st = s.borrow_mut();
            for b in buses {
                if !BUSES.contains(&b) {
                    return Err(val(format!("No bus {}", crate::error::py_repr(b))));
                }
                let vals = &mut st[b]["values"];
                if !vals.is_object() {
                    *vals = json!({});
                }
                if vals.get(cid).is_none() {
                    vals[cid] = json!({});
                }
                let current = vals[cid].as_object_mut();
                if let (Some(current), Some(values)) = (current, values.as_object()) {
                    for (k, v) in values {
                        if v.is_null() {
                            current.shift_remove(k);
                        } else {
                            let v = match v {
                                Value::String(_) | Value::Number(_) | Value::Bool(_) => v.clone(),
                                other => json!(pyjson::dumps(other)),
                            };
                            current.insert(k.clone(), v);
                        }
                    }
                }
                seq_up(&mut st[b]);
            }
        }
        self.changed();
        Ok(())
    }

    /// Show a graphic's Preview values on Program, in place (no transition).
    pub fn send_values(&self, cid: &str) {
        {
            let s = self.state.lock();
            let mut st = s.borrow_mut();
            let values = st["preview"]["values"].get(cid).cloned().unwrap_or_else(|| json!({}));
            st["program"]["values"][cid] = values;
            seq_up(&mut st["program"]);
        }
        self.changed();
    }

    // --- Program -------------------------------------------------------

    /// What's on Preview goes to Program with a transition, and comes off Preview.
    pub fn take(&self, transition: Option<&Value>) -> R<Value> {
        let t = self.transition(transition)?;
        {
            let s = self.state.lock();
            let cued: Vec<Value> = list(&s.borrow()["preview"]["on"]).to_vec();
            if cued.is_empty() {
                return Ok(t);
            }
            let prog_on: Vec<Value> = list(&s.borrow()["program"]["on"]).to_vec();
            let new_on = self.with_new(&prog_on, &cued);
            let mut st = s.borrow_mut();
            st["program"]["on"] = Value::Array(new_on);
            for cid in &cued {
                let k = crate::py::pystr(cid);
                let v = st["preview"]["values"].get(&k).cloned().unwrap_or_else(|| json!({}));
                st["program"]["values"][&k] = v;
            }
            seq_up(&mut st["program"]);
            st["preview"]["on"] = json!([]);
            seq_up(&mut st["preview"]);
            bump_take(&mut st, &t, Value::Null);
        }
        self.changed();
        Ok(t)
    }

    /// Take one graphic in or out of Program, leaving the rest as it is.
    pub fn program(&self, cid: &str, on: bool, transition: &str) -> R<()> {
        if !self.ids().contains(cid) {
            return Err(key("No such graphic"));
        }
        let t = self.quick(transition);
        {
            let s = self.state.lock();
            let on_now: Vec<Value> = list(&s.borrow()["program"]["on"]).to_vec();
            let new_on = if on { self.with_new(&on_now, &[json!(cid)]) } else { on_now.into_iter().filter(|i| i != cid).collect() };
            let mut st = s.borrow_mut();
            if on {
                // Goes on air with what it shows on Preview (and comes off Preview).
                if let Some(v) = st["preview"]["values"].get(cid).cloned() {
                    st["program"]["values"][cid] = v;
                }
                if let Some(a) = st["preview"]["on"].as_array_mut() {
                    if let Some(i) = a.iter().position(|x| x == cid) {
                        a.remove(i);
                        seq_up(&mut st["preview"]);
                    }
                }
            }
            st["program"]["on"] = Value::Array(new_on);
            seq_up(&mut st["program"]);
            bump_take(&mut st, &t, json!([cid]));
        }
        self.changed();
        Ok(())
    }

    pub fn clear(&self, bus: &str, transition: &str) {
        {
            let s = self.state.lock();
            if bus == "preview" {
                let mut st = s.borrow_mut();
                st["preview"]["on"] = json!([]);
                seq_up(&mut st["preview"]);
            } else {
                let t = self.quick(transition);
                let mut st = s.borrow_mut();
                st["program"]["on"] = json!([]);
                seq_up(&mut st["program"]);
                bump_take(&mut st, &t, Value::Null);
            }
        }
        self.changed();
    }

    /// A graphic was deleted: take it off both buses.
    pub fn forget(&self, cid: &str) {
        {
            let s = self.state.lock();
            let mut st = s.borrow_mut();
            for b in BUSES {
                let mut bumped = false;
                if let Some(a) = st[b]["on"].as_array_mut() {
                    if let Some(i) = a.iter().position(|x| x == cid) {
                        a.remove(i);
                        bumped = true;
                    }
                }
                if bumped {
                    seq_up(&mut st[b]);
                }
                if let Some(v) = st[b]["values"].as_object_mut() {
                    v.shift_remove(cid);
                }
            }
        }
        self.changed();
    }
}

fn bump_take(st: &mut Value, t: &Value, comps: Value) {
    let seq = st["take"]["seq"].as_i64().unwrap_or(0) + 1;
    st["take"] = json!({"seq": seq, "transition": t, "comps": comps, "at": scc_core::util::now()});
}
