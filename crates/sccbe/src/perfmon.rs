//! Port of sccbe/perfmon.py: Settings > Performance: where this PC's CPU and
//! memory go while a match is on.
//!
//! Asked for only while the panel is open (it asks every couple of seconds)
//! or a recording runs (every second for 2 minutes): nothing here runs
//! otherwise.
//!
//! - Programs: this app, its game HUDs running as programs of their own, the
//!   app window's WebView2 processes, the tools it runs (FFmpeg, MediaMTX),
//!   and OBS / vMix with their browser processes: CPU (% of one core) and
//!   memory each (sysinfo, where the Python used psutil).
//! - Threads, stalls and timings: what each program says about itself
//!   (scc_shared perf `report`).
//!
//! A recording is saved as data/shell/perf/perf-YYYYMMDD-HHMMSS.json.

use crate::log::log;
use crate::parts;
use parking_lot::Mutex;
use scc_core::pyjson;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System};

pub const OBS: [&str; 4] = ["obs64.exe", "obs32.exe", "obs.exe", "obs"];
pub const VMIX: [&str; 3] = ["vmix64.exe", "vmix.exe", "vmix"];
pub const WEBVIEW: [&str; 2] = ["msedgewebview2.exe", "msedgewebview2"];
pub const RECORD_SECONDS: f64 = 120.0;
pub const FIND_EVERY: f64 = 10.0;
/// Parts whose server answers /api/perf.
pub const PARTS_WITH_PERF: [&str; 2] = ["val", "engine"];

struct Inner {
    sys: System,
    cpu: HashMap<(u32, u64), (f64, f64)>,
    threads: HashMap<(i64, String), (f64, f64)>,
    found: (f64, Vec<(&'static str, &'static str, u32)>),
    last: Option<(f64, Value)>,
}

pub struct Recording {
    pub started: f64,
    pub until: f64,
    pub samples: Vec<Value>,
}

pub struct Monitor {
    pub folder: PathBuf,
    inner: Mutex<Inner>,
    pub recording: Mutex<Option<Arc<Mutex<Recording>>>>,
    pub last_file: Mutex<Option<String>>,
}

fn r1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

impl Monitor {
    pub fn new(folder: PathBuf) -> Monitor {
        Monitor {
            folder,
            inner: Mutex::new(Inner {
                sys: System::new_with_specifics(RefreshKind::nothing()),
                cpu: HashMap::new(),
                threads: HashMap::new(),
                found: (f64::NEG_INFINITY, vec![]),
                last: None,
            }),
            recording: Mutex::new(None),
            last_file: Mutex::new(None),
        }
    }

    /// Everything, now (or the look made under max_age seconds ago).
    pub fn sample(&self, max_age: f64) -> Value {
        let mut i = self.inner.lock();
        if let Some((t, v)) = &i.last {
            if scc_core::util::monotonic() - t < max_age {
                return v.clone();
            }
        }
        let out = self.sample_locked(&mut i);
        i.last = Some((scc_core::util::monotonic(), out.clone()));
        out
    }

    fn sample_locked(&self, i: &mut Inner) -> Value {
        let now = scc_core::util::now();
        let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
        let mut out = json!({"time": now, "version": crate::version::VERSION, "pc": scc_shared::netpeers::hostname(),
                             "platform": std::env::consts::OS, "psutil": true, "cpus": cpus, "programs": [], "threads": {},
                             "stalls": [], "timers": {}, "pages": []});
        i.sys.refresh_memory();
        i.sys.refresh_cpu_usage();
        let total = i.sys.total_memory();
        if total > 0 {
            out["ram"] = json!({"total_mb": (total as f64 / 1048576.0).round() as i64,
                                "used_pct": r1(i.sys.used_memory() as f64 * 100.0 / total as f64)});
        }
        out["cpu_total_pct"] = json!(r1(i.sys.global_cpu_usage() as f64));
        let (reports, frames) = reports();
        out["pages"] = Value::Array(frames);
        out["programs"] = Value::Array(self.programs(i));
        for rep in reports {
            let pid = rep.get("pid").cloned().unwrap_or(Value::Null);
            let name = rep.get("_label").map(pyjson::py_str).unwrap_or_else(|| pid.to_string());
            let mut stall = rep.get("stall").cloned().filter(Value::is_object).unwrap_or(json!({}));
            stall["program"] = json!(name);
            stall["pid"] = pid.clone();
            out["stalls"].as_array_mut().unwrap().push(stall);
            if let Some(n) = rep.get("native").filter(|v| !v.is_null()) {
                let mut n = n.clone();
                n["program"] = json!(name);
                if out.get("native").is_none() {
                    out["native"] = json!([]);
                }
                out["native"].as_array_mut().unwrap().push(n);
            }
            let ts = rep.get("threads").and_then(Value::as_array).cloned().unwrap_or_default();
            out["threads"][&name] = Value::Array(thread_cpu(&mut i.threads, pid.as_i64().unwrap_or(0), &ts));
            if let Some(t) = rep.get("timers").and_then(Value::as_object) {
                for (group, timers) in t {
                    if pyjson::truthy(timers) {
                        out["timers"][group] = timers.clone();
                    }
                }
            }
        }
        out["recording"] = self.recording_info();
        out
    }

    fn programs(&self, i: &mut Inner) -> Vec<Value> {
        i.sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_cpu().with_memory());
        let me = std::process::id();
        let mut kids: HashMap<u32, Vec<u32>> = HashMap::new();
        for (pid, p) in i.sys.processes() {
            // (on Linux sysinfo lists every thread as a process under its program: not a child)
            if p.thread_kind().is_some() {
                continue;
            }
            if let Some(pp) = p.parent() {
                kids.entry(pp.as_u32()).or_default().push(pid.as_u32());
            }
        }
        let family = |root: u32| -> Vec<u32> {
            let mut out = vec![root];
            let mut k = 0;
            while k < out.len() {
                if let Some(c) = kids.get(&out[k]) {
                    for x in c {
                        if !out.contains(x) {
                            out.push(*x);
                        }
                    }
                }
                k += 1;
            }
            out
        };
        let mut rows: Vec<Option<Value>> = vec![];
        let mine = family(me);
        rows.push(self.row(i, "app", "SCC Broadcast Engine", &[me]));
        let mut under_parts = std::collections::HashSet::new();
        for part in parts::all() {
            if let Some(pid) = part.pid() {
                let fam = family(pid);
                under_parts.extend(fam.iter().copied());
                rows.push(self.row(i, "part", &format!("{} (own program)", part.title), &fam));
            }
        }
        let (mut web, mut other) = (vec![], vec![]);
        for pid in mine.iter().skip(1).filter(|p| !under_parts.contains(*p)) {
            let Some(p) = i.sys.process(Pid::from_u32(*pid)) else { continue };
            let name = p.name().to_string_lossy().to_lowercase();
            if WEBVIEW.contains(&name.as_str()) {
                web.push(*pid);
            } else {
                other.push(*pid);
            }
        }
        rows.push(self.row(i, "webview", "App window (WebView2)", &web));
        rows.push(self.row(i, "other", "Tools the app runs (FFmpeg, MediaMTX...)", &other));
        let found = self.find_obs_vmix(i);
        for (group, label, root) in found {
            rows.push(self.row(i, group, label, &family(root)));
        }
        let alive: std::collections::HashSet<u32> = i.sys.processes().keys().map(|p| p.as_u32()).collect();
        i.cpu.retain(|(pid, _), _| alive.contains(pid));
        rows.into_iter().flatten().collect()
    }

    /// One line of the table: a program (and the processes under it).
    fn row(&self, i: &mut Inner, group: &str, label: &str, pids: &[u32]) -> Option<Value> {
        let now = scc_core::util::monotonic();
        let mut each = vec![];
        let (mut cpu, mut ram, mut known) = (0.0, 0.0, true);
        for pid in pids {
            let Some(p) = i.sys.process(Pid::from_u32(*pid)) else { continue };
            let total = p.accumulated_cpu_time() as f64 / 1000.0;
            let key = (*pid, p.start_time());
            let before = i.cpu.insert(key, (total, now));
            let c = match before {
                Some((t0, at)) if now > at => Some(r1(((total - t0) / (now - at) * 100.0).max(0.0))),
                _ => None,
            };
            let m = r1(p.memory() as f64 / 1048576.0);
            each.push(json!({"pid": pid, "name": p.name().to_string_lossy(), "cpu": c, "ram_mb": m}));
            match c {
                None => known = false,
                Some(c) => cpu += c,
            }
            ram += m;
        }
        if each.is_empty() {
            return None;
        }
        each.sort_by(|a, b| {
            let f = |v: &Value| -(v["cpu"].as_f64().unwrap_or(0.0));
            f(a).partial_cmp(&f(b)).unwrap_or(std::cmp::Ordering::Equal)
        });
        Some(json!({"group": group, "label": label, "count": each.len(), "cpu": if known { json!(r1(cpu)) } else { Value::Null },
                    "ram_mb": r1(ram), "processes": each}))
    }

    /// [(group, label, root pid)] for OBS and vMix (looked for every FIND_EVERY s).
    fn find_obs_vmix(&self, i: &mut Inner) -> Vec<(&'static str, &'static str, u32)> {
        let now = scc_core::util::monotonic();
        if now - i.found.0 > FIND_EVERY {
            let mut found = vec![];
            for (pid, p) in i.sys.processes() {
                if p.thread_kind().is_some() {
                    continue;
                }
                let name = p.name().to_string_lossy().to_lowercase();
                if OBS.contains(&name.as_str()) {
                    found.push(("obs", "OBS (with its browser sources)", pid.as_u32()));
                } else if VMIX.contains(&name.as_str()) {
                    found.push(("vmix", "vMix (with its browser inputs)", pid.as_u32()));
                }
            }
            i.found = (now, found);
        }
        let sys = &i.sys;
        i.found.1.iter().filter(|(_, _, pid)| sys.process(Pid::from_u32(*pid)).is_some()).copied().collect()
    }

    // --- recording ---------------------------------------------------------------

    pub fn recording_info(&self) -> Value {
        let r = self.recording.lock().clone();
        let left = r.as_ref().map(|r| (r.lock().until - scc_core::util::now()).round().max(0.0) as i64).unwrap_or(0);
        json!({"on": r.is_some(), "left": left, "seconds": RECORD_SECONDS as i64,
               "file": *self.last_file.lock(), "folder": self.folder.to_string_lossy()})
    }

    /// Every second for `seconds`, then saved. Returns at once.
    pub fn record(self: &Arc<Self>, seconds: f64) -> Value {
        if self.recording.lock().is_some() {
            return self.recording_info();
        }
        let start = scc_core::util::now();
        let rec = Arc::new(Mutex::new(Recording { started: start, until: start + seconds, samples: vec![] }));
        *self.recording.lock() = Some(rec.clone());
        let me = self.clone();
        let _ = std::thread::Builder::new().name("perf-recording".into()).spawn(move || me.run_recording(rec));
        log(format!("Performance: recording {} s", seconds as i64), "info");
        self.recording_info()
    }

    fn is_current(&self, rec: &Arc<Mutex<Recording>>) -> bool {
        self.recording.lock().as_ref().map(|r| Arc::ptr_eq(r, rec)).unwrap_or(false)
    }

    fn run_recording(&self, rec: Arc<Mutex<Recording>>) {
        loop {
            let until = rec.lock().until;
            if scc_core::util::now() >= until || !self.is_current(&rec) {
                break;
            }
            let t0 = std::time::Instant::now();
            let s = self.sample(0.2);
            rec.lock().samples.push(s);
            let spent = t0.elapsed().as_secs_f64();
            std::thread::sleep(std::time::Duration::from_secs_f64((1.0 - spent).max(0.0)));
        }
        match self.save(&rec.lock()) {
            Ok(p) => {
                log(format!("Performance: saved {}", p), "info");
                *self.last_file.lock() = Some(p);
            }
            Err(e) => log(format!("Performance: couldn't save the recording ({})", e), "error"),
        }
        if self.is_current(&rec) {
            *self.recording.lock() = None;
        }
    }

    pub fn save(&self, rec: &Recording) -> std::io::Result<String> {
        use chrono::TimeZone;
        std::fs::create_dir_all(&self.folder)?;
        let name = chrono::Local
            .timestamp_opt(rec.started as i64, 0)
            .single()
            .map(|t| t.format("perf-%Y%m%d-%H%M%S.json").to_string())
            .unwrap_or_else(|| "perf.json".into());
        let path = self.folder.join(name);
        let doc = json!({"what": "SCC Broadcast Engine performance recording", "version": crate::version::VERSION,
                         "pc": scc_shared::netpeers::hostname(), "started": rec.started,
                         "seconds": r1(scc_core::util::now() - rec.started),
                         "samples": rec.samples, "summary": summarise(&rec.samples)});
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        std::fs::write(&tmp, pyjson::dumps_indent(&doc, 1))?;
        scc_core::safefile::replace(std::path::Path::new(&tmp), &path)?;
        Ok(path.to_string_lossy().into_owned())
    }
}

/// [{name, cpu}] busiest first: % of one core since the last look.
fn thread_cpu(seen: &mut HashMap<(i64, String), (f64, f64)>, pid: i64, threads: &[Value]) -> Vec<Value> {
    let now = scc_core::util::monotonic();
    let mut out = vec![];
    for t in threads {
        let Some(cs) = t.get("cpu_s").and_then(Value::as_f64) else {
            out.push(json!({"name": t.get("name"), "cpu": null}));
            continue;
        };
        let key = (pid, t.get("id").map(|v| v.to_string()).unwrap_or_default());
        let before = seen.insert(key, (cs, now));
        let cpu = match before {
            Some((c0, at)) if now > at => Some(r1(((cs - c0) / (now - at) * 100.0).max(0.0))),
            _ => None,
        };
        out.push(json!({"name": t.get("name"), "cpu": cpu, "cpu_s": cs}));
    }
    out.sort_by(|a, b| {
        let f = |v: &Value| -(v["cpu"].as_f64().unwrap_or(0.0));
        f(a).partial_cmp(&f(b)).unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// (what each program says about itself, the pages' frame reports): this
/// app, each part with an /api/perf, and the game HUDs running as programs
/// of their own (in their status).
fn reports() -> (Vec<Value>, Vec<Value>) {
    let mut own = scc_shared::perf::report(Some("shell"), true);
    own["_label"] = json!("SCC Broadcast Engine");
    let mut by_pid: Vec<(i64, Value)> = vec![(own["pid"].as_i64().unwrap_or(0), own)];
    let mut frames = vec![];
    for part in parts::all() {
        if part.status() != "on" {
            continue;
        }
        if part.separate() {
            part.look();
            if let Some(rep) = part.child_status().get("perf").filter(|r| r.get("pid").map(pyjson::truthy).unwrap_or(false)) {
                let pid = rep["pid"].as_i64().unwrap_or(0);
                if !by_pid.iter().any(|(p, _)| *p == pid) {
                    let mut rep = rep.clone();
                    rep["_label"] = json!(format!("{} (own program)", part.title));
                    by_pid.push((pid, rep));
                }
            }
        }
        if PARTS_WITH_PERF.contains(&part.key) {
            let Ok(rep) = crate::net::get_json(&format!("http://127.0.0.1:{}/api/perf", part.port()), 2.0) else { continue };
            if let Some(f) = rep.get("frames").and_then(Value::as_array) {
                frames.extend(f.iter().cloned());
            }
            let pid = rep.get("pid").and_then(Value::as_i64).unwrap_or(0);
            if let Some((_, have)) = by_pid.iter_mut().find(|(p, _)| *p == pid) {
                if let Some(t) = rep.get("timers").and_then(Value::as_object) {
                    if !have.get("timers").map(Value::is_object).unwrap_or(false) {
                        have["timers"] = json!({});
                    }
                    for (g, timers) in t {
                        have["timers"][g] = timers.clone();
                    }
                }
            } else {
                let mut rep = rep;
                rep["_label"] = json!(format!("{} (own program)", part.title));
                by_pid.push((pid, rep));
            }
        }
    }
    (by_pid.into_iter().map(|(_, v)| v).collect(), frames)
}

/// Per program: average and highest CPU and memory over a recording; the
/// worst stall seen in each program.
pub fn summarise(samples: &[Value]) -> Value {
    let mut progs: Vec<(String, Vec<f64>, Vec<f64>)> = vec![];
    let mut stalls = Map::new();
    for s in samples {
        for r in s.get("programs").and_then(Value::as_array).into_iter().flatten() {
            let label = pyjson::py_str(&r["label"]);
            let idx = match progs.iter().position(|(l, _, _)| *l == label) {
                Some(i) => i,
                None => {
                    progs.push((label, vec![], vec![]));
                    progs.len() - 1
                }
            };
            if let Some(c) = r.get("cpu").and_then(Value::as_f64) {
                progs[idx].1.push(c);
            }
            progs[idx].2.push(r.get("ram_mb").and_then(Value::as_f64).unwrap_or(0.0));
        }
        for st in s.get("stalls").and_then(Value::as_array).into_iter().flatten() {
            let name = st.get("program").map(pyjson::py_str).unwrap_or_else(|| "None".into());
            if let Some(m) = st.get("max").filter(|v| !v.is_null()) {
                let cur = stalls.get(&name).and_then(Value::as_f64).unwrap_or(0.0);
                if m.as_f64().unwrap_or(0.0) > cur || !stalls.contains_key(&name) {
                    stalls.insert(name, if m.as_f64().unwrap_or(0.0) > cur { m.clone() } else { json!(0) });
                }
            }
        }
    }
    let mut out = Map::new();
    let avg = |v: &[f64]| if v.is_empty() { Value::Null } else { json!(r1(v.iter().sum::<f64>() / v.len() as f64)) };
    let max = |v: &[f64]| v.iter().cloned().fold(None, |a: Option<f64>, b| Some(a.map_or(b, |a| a.max(b)))).map(|x| json!(x)).unwrap_or(Value::Null);
    for (label, c, m) in progs {
        out.insert(label, json!({"cpu_avg": avg(&c), "cpu_max": max(&c), "ram_avg_mb": avg(&m), "ram_max_mb": max(&m)}));
    }
    json!({"programs": out, "worst_stall_ms": stalls})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_lists_this_app() {
        let d = tempfile::tempdir().unwrap();
        let m = Monitor::new(d.path().join("perf"));
        let s = m.sample(0.0);
        assert_eq!(s["psutil"], true);
        let progs = s["programs"].as_array().unwrap();
        assert_eq!(progs[0]["label"], "SCC Broadcast Engine");
        assert!(s["stalls"].as_array().unwrap().iter().any(|x| x["program"] == "SCC Broadcast Engine"));
        std::thread::sleep(std::time::Duration::from_millis(100));
        let s2 = m.sample(0.0);
        assert!(s2["programs"][0]["cpu"].is_number());
        assert!(m.sample(10.0)["time"] == s2["time"]); // (the last look, under max_age)
    }

    #[test]
    fn summary() {
        let samples = vec![
            json!({"programs": [{"label": "A", "cpu": 10.0, "ram_mb": 100.0}], "stalls": [{"program": "A", "max": 5.0}]}),
            json!({"programs": [{"label": "A", "cpu": null, "ram_mb": 200.0}], "stalls": [{"program": "A", "max": 9.0}]}),
        ];
        let s = summarise(&samples);
        assert_eq!(s["programs"]["A"], json!({"cpu_avg": 10.0, "cpu_max": 10.0, "ram_avg_mb": 150.0, "ram_max_mb": 200.0}));
        assert_eq!(s["worst_stall_ms"]["A"], json!(9.0));
    }

    #[test]
    fn saved_recording() {
        let d = tempfile::tempdir().unwrap();
        let m = Monitor::new(d.path().join("perf"));
        let p = m.save(&Recording { started: 1_700_000_000.0, until: 0.0, samples: vec![json!({"programs": []})] }).unwrap();
        let doc = pyjson::loads(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(doc["what"], "SCC Broadcast Engine performance recording");
        assert!(p.contains("perf-2023"));
    }
}
