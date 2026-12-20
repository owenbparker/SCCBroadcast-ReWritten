//! Port of scc_shared/perf.py: where the time goes (SCC Broadcast Engine's
//! Settings > Performance).
//!
//! * [`Stats`]: rolling timings (the last 60 s: count, average, p50, p95,
//!   max); [`timers`]`(group)` a named set of them (`timers("val.reader")
//!   .time("capture", || ...)`).
//! * The stall probe ([`probe`]): a thread that sleeps 20 ms over and over
//!   and notes how late it wakes; it runs only while someone is looking (it
//!   starts with [`look`] and stops 2 minutes after the last).
//! * [`frame_report`] / [`frames`]: the overlay pages' own frame reports
//!   (POST /api/perf/frame).
//! * [`threads`]: this process's threads with their CPU time (Linux: from
//!   /proc, Windows from a ToolHelp snapshot; elsewhere none are listed).
//! * [`report`]: the answer to GET /api/perf (and a part's `perf()`).

use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

/// Seconds the rolling numbers cover.
pub const WINDOW: f64 = 60.0;
/// The probe and the pages' frame meters keep going this long after the last look.
pub const WATCH_FOR: f64 = 120.0;

fn mono() -> f64 {
    scc_core::util::monotonic()
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn r1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// Timings (ms) of one thing over the last `window` seconds.
pub struct Stats {
    pub window: f64,
    keep: usize,
    d: Mutex<(VecDeque<(f64, f64)>, u64)>,
}

impl Stats {
    pub fn new(window: f64, keep: usize) -> Stats {
        Stats { window, keep, d: Mutex::new((VecDeque::new(), 0)) }
    }

    pub fn add(&self, ms: f64, at: Option<f64>) {
        let t = at.unwrap_or_else(mono);
        let mut d = self.d.lock();
        if d.0.len() >= self.keep {
            d.0.pop_front();
        }
        d.0.push_back((t, ms));
        d.1 += 1;
    }

    /// How many since the start.
    pub fn total(&self) -> u64 {
        self.d.lock().1
    }

    pub fn summary(&self, at: Option<f64>) -> Value {
        let t = at.unwrap_or_else(mono);
        let cut = t - self.window;
        let mut vals: Vec<f64> = {
            let mut d = self.d.lock();
            while d.0.front().map(|x| x.0 < cut).unwrap_or(false) {
                d.0.pop_front();
            }
            d.0.iter().map(|x| x.1).collect()
        };
        if vals.is_empty() {
            return json!({"count": 0, "per_s": 0.0, "avg": null, "p50": null, "p95": null, "max": null});
        }
        vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = vals.len();
        let sum: f64 = vals.iter().sum();
        json!({"count": n, "per_s": r2(n as f64 / self.window), "avg": r2(sum / n as f64),
               "p50": r2(vals[n / 2]), "p95": r2(vals[(n - 1).min((n as f64 * 0.95) as usize)]), "max": r2(vals[n - 1])})
    }
}

/// A named set of [`Stats`].
#[derive(Default)]
pub struct Timers {
    stats: Mutex<HashMap<String, Arc<Stats>>>,
}

impl Timers {
    pub fn stats(&self, name: &str) -> Arc<Stats> {
        self.stats.lock().entry(name.to_string()).or_insert_with(|| Arc::new(Stats::new(WINDOW, 4000))).clone()
    }
    pub fn add(&self, name: &str, ms: f64) {
        self.stats(name).add(ms, None);
    }
    /// Times `f` as `name`.
    pub fn time<R>(&self, name: &str, f: impl FnOnce() -> R) -> R {
        let t0 = Instant::now();
        let r = f();
        self.stats(name).add(t0.elapsed().as_secs_f64() * 1000.0, None);
        r
    }
    pub fn summary(&self) -> Value {
        let items: BTreeMap<String, Arc<Stats>> = self.stats.lock().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        Value::Object(items.into_iter().map(|(k, v)| (k, v.summary(None))).collect())
    }
}

fn all_timers() -> &'static Mutex<BTreeMap<String, Arc<Timers>>> {
    static T: OnceLock<Mutex<BTreeMap<String, Arc<Timers>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// The process's timers for one group (created on first use).
pub fn timers(group: &str) -> Arc<Timers> {
    all_timers().lock().entry(group.to_string()).or_default().clone()
}

// --- the stall probe --------------------------------------------------------------

/// Sleeps TICK over and over; how late each wake-up is (ms).
pub struct StallProbe {
    pub stats: Stats,
    state: Mutex<(f64, bool)>, // (until, running)
}

impl StallProbe {
    pub const TICK: f64 = 0.02;

    pub fn new() -> Arc<StallProbe> {
        Arc::new(StallProbe { stats: Stats::new(WINDOW, (WINDOW / Self::TICK) as usize + 100), state: Mutex::new((0.0, false)) })
    }

    /// Started (or kept going) for WATCH_FOR seconds from now.
    pub fn keep_running(self: &Arc<Self>) {
        let mut s = self.state.lock();
        s.0 = mono() + WATCH_FOR;
        if !s.1 {
            s.1 = true;
            let me = self.clone();
            std::thread::Builder::new().name("perf-stall-probe".into()).spawn(move || me.run()).expect("thread");
        }
    }

    pub fn running(&self) -> bool {
        self.state.lock().1
    }

    fn run(&self) {
        let tick = std::time::Duration::from_secs_f64(Self::TICK);
        loop {
            {
                let mut s = self.state.lock();
                if mono() >= s.0 {
                    s.1 = false;
                    return;
                }
            }
            let t0 = Instant::now();
            std::thread::sleep(tick);
            let late = (t0.elapsed().as_secs_f64() - Self::TICK) * 1000.0;
            self.stats.add(late.max(0.0), None);
        }
    }

    pub fn summary(&self) -> Value {
        let mut out = self.stats.summary(None);
        out["running"] = json!(self.running());
        out
    }

    #[cfg(test)]
    fn keep_running_for(self: &Arc<Self>, secs: f64) {
        self.keep_running();
        self.state.lock().0 = mono() + secs;
    }
}

/// The process's stall probe.
pub fn probe() -> &'static Arc<StallProbe> {
    static P: OnceLock<Arc<StallProbe>> = OnceLock::new();
    P.get_or_init(StallProbe::new)
}

static WATCHED_AT: Mutex<f64> = Mutex::new(0.0);

/// Someone's looking (the Performance panel or a recording asked).
pub fn look() {
    *WATCHED_AT.lock() = mono().max(1e-9);
    probe().keep_running();
}

/// Is anyone looking (asked within WATCH_FOR s)?
pub fn watched() -> bool {
    let w = *WATCHED_AT.lock();
    w > 0.0 && mono() - w < WATCH_FOR
}

// --- the pages' frame reports ---------------------------------------------------------

type FrameList = Vec<((String, String, String), Value)>;

fn frames_map() -> &'static Mutex<FrameList> {
    static F: OnceLock<Mutex<FrameList>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(Vec::new()))
}

/// POST /api/perf/frame from an overlay page: {page, fps, long_frames,
/// worst_ms, seconds, hidden, width, height}. Returns {"watch": bool}.
pub fn frame_report(part: &str, body: &Value, client: &str) -> Result<Value, String> {
    let Some(b) = body.as_object() else { return Err("Expected a JSON object".into()) };
    let page: String = {
        let p = crate::enginelink::or_str(b.get("page"));
        let p = if p.is_empty() { "?".to_string() } else { p };
        p.chars().take(120).collect()
    };
    let num = |k: &str, lo: f64, hi: f64| -> f64 {
        let v = b.get(k).cloned().unwrap_or(Value::Null);
        if !scc_core::pyjson::truthy(&v) {
            return 0.0f64.clamp(lo, hi);
        }
        let f = match &v {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            Value::Bool(x) => Some(*x as i64 as f64),
            _ => None,
        };
        match f {
            Some(f) => f.min(hi).max(lo),
            None => 0.0,
        }
    };
    let client: String = client.chars().take(60).collect();
    let t = scc_core::util::now();
    let rep = json!({"part": part, "page": page, "client": client, "fps": r1(num("fps", 0.0, 1000.0)),
                     "long_frames": num("long_frames", 0.0, 1e6) as i64, "worst_ms": r1(num("worst_ms", 0.0, 1e6)),
                     "seconds": r1(num("seconds", 0.0, 3600.0)),
                     "hidden": scc_core::pyjson::truthy(b.get("hidden").unwrap_or(&Value::Null)),
                     "width": num("width", 0.0, 20000.0) as i64, "height": num("height", 0.0, 20000.0) as i64, "at": t});
    {
        let mut f = frames_map().lock();
        let key = (part.to_string(), page, client);
        match f.iter_mut().find(|(k, _)| *k == key) {
            Some(e) => e.1 = rep,
            None => f.push((key, rep)),
        }
        f.retain(|(_, v)| t - v["at"].as_f64().unwrap_or(0.0) <= 60.0);
    }
    Ok(json!({"watch": watched()}))
}

/// The pages' frame reports of the last 30 s (of `part`, or all).
pub fn frames(part: Option<&str>) -> Vec<Value> {
    let t = scc_core::util::now();
    frames_map()
        .lock()
        .iter()
        .filter(|((p, _, _), v)| t - v["at"].as_f64().unwrap_or(0.0) < 30.0 && part.map(|x| x == p).unwrap_or(true))
        .map(|(_, v)| {
            let mut v = v.clone();
            v["age"] = json!(r1(t - v["at"].as_f64().unwrap_or(0.0)));
            v
        })
        .collect()
}

// --- threads ----------------------------------------------------------------------

/// This process's threads: [{id, name, cpu_s}].
pub fn threads() -> Vec<Value> {
    #[cfg(target_os = "linux")]
    {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir("/proc/self/task") else { return out };
        let mut ids: Vec<u64> = rd.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok()).collect();
        ids.sort();
        for id in ids {
            let base = format!("/proc/self/task/{}", id);
            let name = std::fs::read_to_string(format!("{}/comm", base)).map(|s| s.trim().to_string()).unwrap_or_default();
            let cpu = std::fs::read_to_string(format!("{}/stat", base)).ok().and_then(|s| {
                let rest = s.rsplit_once(')')?.1;
                let f: Vec<&str> = rest.split_whitespace().collect();
                let ut: f64 = f.get(11)?.parse().ok()?;
                let st: f64 = f.get(12)?.parse().ok()?;
                Some(((ut + st) / 100.0 * 1000.0).round() / 1000.0)
            });
            out.push(json!({"id": id, "name": name, "cpu_s": cpu}));
        }
        out
    }
    #[cfg(windows)]
    {
        win_threads()
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        Vec::new()
    }
}

/// Windows: every thread of this process (ToolHelp snapshot), its name
/// (SetThreadDescription, which Rust's thread names set) and CPU time.
#[cfg(windows)]
fn win_threads() -> Vec<Value> {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows::Win32::System::Threading::{
        GetThreadDescription, GetThreadTimes, OpenThread, THREAD_QUERY_LIMITED_INFORMATION,
    };
    let mut out = Vec::new();
    let pid = std::process::id();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else { return out };
        let mut e = THREADENTRY32 { dwSize: std::mem::size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut ok = Thread32First(snap, &mut e).is_ok();
        while ok {
            if e.th32OwnerProcessID == pid {
                let id = e.th32ThreadID;
                let (mut name, mut cpu) = (String::new(), None);
                if let Ok(h) = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, id) {
                    if let Ok(p) = GetThreadDescription(h) {
                        name = p.to_string().unwrap_or_default();
                        let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(p.0 as _)));
                    }
                    let (mut c, mut x, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
                    if GetThreadTimes(h, &mut c, &mut x, &mut k, &mut u).is_ok() {
                        let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e7;
                        cpu = Some(((t(k) + t(u)) * 1000.0).round() / 1000.0);
                    }
                    let _ = CloseHandle(h);
                }
                out.push(json!({"id": id, "name": name, "cpu_s": cpu}));
            }
            ok = Thread32Next(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out.sort_by_key(|t| t["id"].as_u64().unwrap_or(0));
    out
}

/// What this process says about itself (GET /api/perf). `looking`: someone
/// asked (the probe keeps going); a part saying it in its status isn't.
pub fn report(part: Option<&str>, looking: bool) -> Value {
    if looking {
        look();
    }
    let timers_v: Map<String, Value> = all_timers().lock().iter().map(|(g, t)| (g.clone(), t.summary())).collect();
    let mut out = json!({"pid": std::process::id(), "part": part, "time": scc_core::util::now(),
                         "stall": probe().summary(), "timers": timers_v, "frames": frames(part), "threads": threads(),
                         "native": {"version": scc_core::VERSION, "paths": {}}});
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let mut sys = System::new();
    let pid = Pid::from_u32(std::process::id());
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, ProcessRefreshKind::nothing().with_cpu().with_memory());
    if let Some(p) = sys.process(pid) {
        out["cpu_s"] = json!(p.accumulated_cpu_time() as f64 / 1000.0);
        out["rss_mb"] = json!(r1(p.memory() as f64 / 1048576.0));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_numbers() {
        let st = Stats::new(10.0, 4000);
        for (i, ms) in [1.0, 2.0, 3.0, 4.0, 100.0].iter().enumerate() {
            st.add(*ms, Some(100.0 + i as f64));
        }
        let s = st.summary(Some(105.0));
        assert_eq!((s["count"].as_u64(), s["max"].as_f64(), s["p50"].as_f64()), (Some(5), Some(100.0), Some(3.0)));
        assert!((s["avg"].as_f64().unwrap() - 22.0).abs() < 0.01);
        assert_eq!(st.summary(Some(200.0))["count"], 0);
    }

    #[test]
    fn timers_and_report() {
        let t = timers("test.group");
        t.time("a", || std::thread::sleep(std::time::Duration::from_millis(10)));
        t.add("a", 9.0);
        let s = t.summary();
        assert_eq!(s["a"]["count"], 2);
        assert!(s["a"]["max"].as_f64().unwrap() >= 9.0);
        let r = report(None, false);
        assert!(r["timers"].get("test.group").is_some());
        assert!(r.get("rss_mb").is_some());
    }

    #[test]
    fn probe_only_while_looked_at() {
        let p = StallProbe::new();
        assert!(!p.running());
        p.keep_running_for(0.5);
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(p.running());
        assert!(p.summary()["count"].as_u64().unwrap() > 2);
        std::thread::sleep(std::time::Duration::from_millis(600));
        assert!(!p.running());
    }

    #[test]
    fn frame_reports() {
        let r = frame_report("val", &json!({"page": "/scc2027/index.html", "fps": "59.9", "long_frames": 3, "worst_ms": 70}), "10.0.0.9").unwrap();
        assert!(r.get("watch").is_some());
        let mine: Vec<Value> = frames(Some("val")).into_iter().filter(|f| f["client"] == "10.0.0.9").collect();
        assert_eq!(mine[0]["fps"], 59.9);
        assert_eq!(mine[0]["long_frames"], 3);
        assert!(frames(Some("nobody")).is_empty());
        assert!(frame_report("val", &json!(["no"]), "").is_err());
    }
}
