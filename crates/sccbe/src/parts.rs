//! Port of sccbe/parts.py: the parts of SCC Broadcast Engine (the GFX
//! Engine, the game HUDs, HUD Builder and Multistream), each started inside
//! this program (its Rust port's `start`, see registry.rs) on its usual port.
//!
//! A part can be switched on and off while the app runs (Settings). A game
//! HUD can also run as a program of its own (Settings > "Run game HUDs as
//! separate programs", or `own_program`): this same exe with `--part <key>`
//! (child.rs). Then a HUD that crashes can't take the GFX Engine with it,
//! and it's started again by itself (not more than [`RESTARTS`] times in
//! [`RESTART_WINDOW`]). The two talk over the child's stdin/stdout: it says
//! every couple of seconds what port it's on, its version and whether a
//! match is on; it stops when its stdin closes. A "p" down its stdin means
//! Settings > Performance is open.

use crate::log::log;
use crate::registry::{PartDef, PARTS as DEFS};
use parking_lot::Mutex;
use scc_core::part::PartApp;
use scc_core::pyjson;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const STATUS_TAG: &str = "SCCBE-PART ";
/// Crashes within RESTART_WINDOW before it's left stopped.
pub const RESTARTS: usize = 3;
pub const RESTART_WINDOW: f64 = 600.0;

/// `port_taken_text`: a child's log ends with "the port is already in use".
pub fn port_taken_text(text: &str) -> bool {
    ["Errno 98", "Errno 48", "WinError 10048", "WinError 10013", "Address already in use", "address in use", "os error 98", "os error 10048"]
        .iter()
        .any(|s| text.contains(s))
}

struct Proc {
    pid: u32,
    stdin: Option<ChildStdin>,
    child: Arc<Mutex<Child>>,
}

struct Inner {
    status: &'static str,
    error: String,
    app: Option<Arc<dyn PartApp>>,
    port: u16,
    started_at: Option<f64>,
    proc: Option<Proc>,
    /// Its last status line: {"port", "version", "busy", ...}.
    child: Value,
    crashes: Vec<f64>,
    wanted: bool,
    thread: Option<JoinHandle<()>>,
}

pub struct Part {
    pub def: &'static PartDef,
    pub key: &'static str,
    pub title: &'static str,
    pub kind: &'static str,
    inner: Mutex<Inner>,
    /// (tests) crashes allowed before it's left off.
    pub restarts: AtomicUsize,
    /// (tests) start/stop only change the status: nothing actually starts.
    pub fake: AtomicBool,
}

/// `PARTS`: every part, in the Python order.
pub fn all() -> &'static [Part] {
    static P: OnceLock<Vec<Part>> = OnceLock::new();
    P.get_or_init(|| DEFS.iter().map(Part::new).collect())
}

/// The sports parts are for PCs on Nightly only, until owen says they're ready.
/// (SCCBE_SPORTS=1 / 0 decides instead, for tests)
pub fn sports_shown() -> bool {
    match std::env::var("SCCBE_SPORTS").as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => crate::config::app_dir().join("test-channel.txt").is_file(),
    }
}

/// The parts this PC may show and start: `all()`, without the sports on Stable.
pub fn shown() -> impl Iterator<Item = &'static Part> {
    let sports = sports_shown();
    all().iter().filter(move |p| sports || p.kind != "sport")
}

/// `BY_KEY.get(key)`.
pub fn by_key(key: &str) -> Option<&'static Part> {
    all().iter().find(|p| p.key == key)
}

fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].concat().trim_end().to_string()
}

impl Part {
    pub fn new(def: &'static PartDef) -> Part {
        Part {
            def,
            key: def.key,
            title: def.title,
            kind: def.kind,
            inner: Mutex::new(Inner {
                status: "off",
                error: String::new(),
                app: None,
                port: def.port,
                started_at: None,
                proc: None,
                child: json!({}),
                crashes: vec![],
                wanted: false,
                thread: None,
            }),
            restarts: AtomicUsize::new(RESTARTS),
            fake: AtomicBool::new(false),
        }
    }

    /// A game's or a sport's: it can run as a program of its own, and has its own Companion controls.
    pub fn is_hud(&self) -> bool {
        matches!(self.kind, "game" | "sport")
    }
    pub fn status(&self) -> &'static str {
        self.inner.lock().status
    }
    pub fn set_status(&self, s: &'static str) {
        self.inner.lock().status = s;
    }
    pub fn error(&self) -> String {
        self.inner.lock().error.clone()
    }
    pub fn port(&self) -> u16 {
        self.inner.lock().port
    }
    /// The program of its own's pid, when it runs as one.
    pub fn pid(&self) -> Option<u32> {
        self.inner.lock().proc.as_ref().map(|p| p.pid)
    }
    pub fn separate(&self) -> bool {
        self.inner.lock().proc.is_some()
    }
    /// Its last status line (a program of its own).
    pub fn child_status(&self) -> Value {
        self.inner.lock().child.clone()
    }
    pub fn app(&self) -> Option<Arc<dyn PartApp>> {
        self.inner.lock().app.clone()
    }

    // --- info ------------------------------------------------------------------

    pub fn info(&self) -> Value {
        let i = self.inner.lock();
        let mut version = i.child.get("version").filter(|v| pyjson::truthy(v)).map(pyjson::py_str).unwrap_or_default();
        if let Some(app) = &i.app {
            version = app.version();
        }
        json!({"key": self.key, "title": self.title, "kind": self.kind, "status": i.status,
               "error": i.error, "port": i.port, "entry": self.def.entry, "icon": self.def.icon,
               "pages": [], "version": version,
               "separate": i.proc.is_some(), "restarts": i.crashes.len()})
    }

    /// Settings > Performance is open: a program of its own is told.
    pub fn look(&self) {
        let mut i = self.inner.lock();
        if let Some(p) = i.proc.as_mut() {
            if let Some(stdin) = p.stdin.as_mut() {
                let _ = stdin.write_all(b"p");
                let _ = stdin.flush();
            }
        }
    }

    /// Why updating now would interrupt something (a match being read), or None.
    pub fn busy(&self) -> Option<String> {
        let (proc, child, app) = {
            let i = self.inner.lock();
            (i.proc.is_some(), i.child.get("busy").cloned(), i.app.clone())
        };
        if proc {
            return child.filter(pyjson::truthy).map(|v| pyjson::py_str(&v));
        }
        app.and_then(|a| a.busy()).filter(|s| !s.is_empty())
    }

    // --- starting and stopping ---------------------------------------------------

    /// Start in the background (returns at once). separate: as a program of
    /// its own (game HUDs only).
    pub fn start(&'static self, separate: bool) {
        {
            let mut i = self.inner.lock();
            if i.status == "starting" || i.status == "on" {
                return;
            }
            if self.fake.load(Ordering::SeqCst) {
                i.status = "on";
                return;
            }
            i.status = "starting";
            i.error.clear();
            i.wanted = true;
            if separate && self.is_hud() {
                i.crashes.clear();
                let h = std::thread::Builder::new()
                    .name(format!("part-{}", self.key))
                    .spawn(move || self.supervise())
                    .expect("thread");
                i.thread = Some(h);
                return;
            }
        }
        let _ = std::thread::Builder::new().name(format!("start-{}", self.key)).spawn(move || self.start_here());
    }

    /// The command line that runs just this part.
    pub fn command(&self) -> (PathBuf, Vec<String>) {
        // (SCCBE_EXE: the tests' own build of the app, not the test program)
        let exe = std::env::var_os("SCCBE_EXE")
            .map(PathBuf::from)
            .or_else(|| std::env::current_exe().ok())
            .unwrap_or_else(|| PathBuf::from("SCCBroadcastEngine"));
        (exe, vec!["--part".into(), self.key.into()])
    }

    pub fn log_path(&self) -> PathBuf {
        let data = std::env::var("SCCBE_DATA").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| ".".into());
        let folder = PathBuf::from(data).join("shell").join("parts");
        let _ = std::fs::create_dir_all(&folder);
        folder.join(format!("{}.log", self.key))
    }

    pub fn log_tail(&self) -> String {
        match std::fs::read(self.log_path()) {
            Ok(b) => tail_lines(&String::from_utf8_lossy(&b), 15),
            Err(_) => String::new(),
        }
    }

    fn wanted(&self) -> bool {
        self.inner.lock().wanted
    }

    /// Runs the child, and starts it again when it stops by itself.
    fn supervise(&'static self) {
        while self.wanted() {
            let t0 = Instant::now();
            let (child, stdout) = match self.spawn() {
                Ok(x) => x,
                Err(e) => {
                    let mut i = self.inner.lock();
                    i.status = "error";
                    i.error = format!("Couldn't start it as its own program: {}", crate::net::py_oserror(&e));
                    let msg = format!("{}: {}", self.title, i.error);
                    drop(i);
                    log(msg, "error");
                    return;
                }
            };
            let code = self.follow(&child, stdout);
            {
                let mut i = self.inner.lock();
                i.proc = None; // (its stdin closes with it)
            }
            if !self.wanted() {
                break;
            }
            let now = scc_core::util::now();
            let tail = self.log_tail();
            let n = {
                let mut i = self.inner.lock();
                i.crashes.retain(|t| now - t < RESTART_WINDOW);
                i.crashes.push(now);
                i.crashes.len()
            };
            if port_taken_text(&tail) {
                let mut i = self.inner.lock();
                i.status = "error";
                i.error = format!(
                    "Port {} is in use. Is the old {} app still open? Close it (and its icon by the clock), then press Try again.",
                    i.port, self.title
                );
                let msg = format!("{} didn't start: {}", self.title, i.error);
                drop(i);
                log(msg, "error");
                return;
            }
            if n > self.restarts.load(Ordering::SeqCst) {
                let mut i = self.inner.lock();
                i.status = "error";
                i.error = format!(
                    "It stopped {} times in {} minutes, so it's left off. Press Restart to try again (its log: {}).",
                    n,
                    (RESTART_WINDOW / 60.0) as i64,
                    self.log_path().display()
                );
                drop(i);
                log(format!("{} keeps stopping (exit code {}); left off.\n{}", self.title, code, tail), "error");
                return;
            }
            let wait = [2u64, 5, 15][n.min(3) - 1];
            {
                let mut i = self.inner.lock();
                i.status = "starting";
                i.error = format!("It stopped (exit code {}): starting it again", code);
            }
            log(
                format!(
                    "{} stopped by itself after {:.0} s (exit code {}); starting it again in {} s.\n{}",
                    self.title,
                    t0.elapsed().as_secs_f64(),
                    code,
                    wait,
                    tail
                ),
                "error",
            );
            for _ in 0..wait * 10 {
                if !self.wanted() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        let mut i = self.inner.lock();
        i.status = "off";
        i.error.clear();
    }

    fn spawn(&self) -> std::io::Result<(Arc<Mutex<Child>>, std::process::ChildStdout)> {
        let log_file = std::fs::File::create(self.log_path())?;
        let (exe, args) = self.command();
        let mut cmd = Command::new(&exe);
        cmd.args(&args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::from(log_file));
        if crate::config::frozen() {
            if let Some(d) = exe.parent() {
                cmd.current_dir(d);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // (CREATE_NO_WINDOW: no console flashing up)
        }
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("stdout");
        let pid = child.id();
        let child = Arc::new(Mutex::new(child));
        let mut i = self.inner.lock();
        i.proc = Some(Proc { pid, stdin, child: child.clone() });
        i.child = json!({});
        i.started_at = None;
        Ok((child, stdout))
    }

    /// Reads the child's status lines until it stops. Returns its exit code.
    fn follow(&self, child: &Arc<Mutex<Child>>, stdout: std::process::ChildStdout) -> i64 {
        let pid = child.lock().id();
        let mut r = BufReader::new(stdout);
        let mut raw = Vec::new();
        loop {
            raw.clear();
            match r.read_until(b'\n', &mut raw) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim();
            let Some(rest) = line.strip_prefix(STATUS_TAG) else { continue };
            let Ok(status) = pyjson::loads(rest) else { continue };
            if !status.is_object() {
                continue;
            }
            let mut i = self.inner.lock();
            if let Some(p) = status.get("port").and_then(Value::as_u64).filter(|p| *p > 0) {
                i.port = p as u16;
            }
            if status.get("error").map(pyjson::truthy).unwrap_or(false) {
                i.error = pyjson::py_str(&status["error"]);
            } else if status.get("ready").map(pyjson::truthy).unwrap_or(false) && i.status != "on" {
                i.status = "on";
                i.error.clear();
                i.started_at = Some(scc_core::util::now());
                let msg = format!("{} is running on port {} (its own program, pid {})", self.title, i.port, pid);
                i.child = status;
                drop(i);
                log(msg, "info");
                continue;
            }
            i.child = status;
        }
        // (stdout closed: it's ending)
        loop {
            if let Some(mut c) = child.try_lock() {
                match c.try_wait() {
                    Ok(Some(st)) => return st.code().map(i64::from).unwrap_or(-9),
                    Ok(None) => {}
                    Err(_) => return -1,
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn stop_child(&self) {
        let (stdin, child) = {
            let mut i = self.inner.lock();
            match i.proc.as_mut() {
                Some(p) => (p.stdin.take(), Some(p.child.clone())),
                None => (None, None),
            }
        };
        drop(stdin); // (it stops when its stdin closes)
        let Some(child) = child else { return };
        let gone = |secs: f64| -> bool {
            let end = Instant::now() + Duration::from_secs_f64(secs);
            while Instant::now() < end {
                if let Some(mut c) = child.try_lock() {
                    if !matches!(c.try_wait(), Ok(None)) {
                        return true;
                    }
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            false
        };
        if !gone(8.0) {
            if let Some(mut c) = child.try_lock_for(Duration::from_secs(1)) {
                let _ = c.kill();
            }
            gone(5.0);
        }
    }

    fn start_here(&self) {
        let t0 = Instant::now();
        if let Ok(data) = std::env::var("SCCBE_DATA") {
            if !data.is_empty() {
                let _ = std::fs::create_dir_all(PathBuf::from(data).join(self.def.folder));
            }
        }
        let result = match self.def.start {
            Some(start) => start(),
            None => Err(anyhow::anyhow!("{} isn't ported to Rust yet", self.title)),
        };
        match result {
            Ok(app) => {
                let mut i = self.inner.lock();
                if !i.wanted {
                    // (switched off while it started)
                    drop(i);
                    app.stop();
                    return;
                }
                i.port = app.port();
                i.app = Some(app);
                i.status = "on";
                i.started_at = Some(scc_core::util::now());
                let msg = format!("{} is running on port {} ({:.1} s)", self.title, i.port, t0.elapsed().as_secs_f64());
                drop(i);
                log(msg, "info");
            }
            Err(e) => {
                let mut i = self.inner.lock();
                i.app = None;
                i.status = "error";
                i.error = if scc_core::part::port_taken(&e) {
                    format!(
                        "Port {} is in use. Is the old {} app still open? Close it (and its icon by the clock), then press Try again.",
                        i.port, self.title
                    )
                } else if e.downcast_ref::<std::io::Error>().is_some() {
                    format!("OSError: {}", e)
                } else {
                    format!("{}", e)
                };
                let msg = format!("{} didn't start: {}\n{:?}", self.title, i.error, e);
                drop(i);
                log(msg, "error");
            }
        }
    }

    pub fn stop(&self) {
        let (app, thread, had_proc) = {
            let mut i = self.inner.lock();
            if self.fake.load(Ordering::SeqCst) {
                i.status = "off";
                return;
            }
            i.wanted = false;
            let app = i.app.take();
            if i.status == "off" && i.proc.is_none() {
                return;
            }
            i.status = "stopping";
            (app, i.thread.take(), i.proc.is_some())
        };
        let alive = thread.as_ref().map(|t| !t.is_finished()).unwrap_or(false);
        if had_proc || alive {
            self.stop_child();
            if let Some(t) = thread {
                let end = Instant::now() + Duration::from_secs(15);
                while !t.is_finished() && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            log(format!("{} stopped", self.title), "info");
            let mut i = self.inner.lock();
            i.status = "off";
            i.error.clear();
            return;
        }
        if let Some(app) = app {
            if let Err(p) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| app.stop())) {
                log(format!("{} didn't stop cleanly: {:?}", self.title, p.downcast_ref::<String>()), "warn");
            }
            log(format!("{} stopped", self.title), "info");
        } else {
            log(format!("{} stopped", self.title), "info");
        }
        let mut i = self.inner.lock();
        i.status = "off";
        i.error.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_taken_in_a_log() {
        assert!(port_taken_text("OSError: [Errno 98] Address already in use"));
        assert!(port_taken_text("x\n[WinError 10048] Only one usage"));
        assert!(!port_taken_text("all fine"));
    }

    #[test]
    fn usual_ports_and_info() {
        let ports: Vec<(&str, u16)> = all().iter().map(|p| (p.key, p.port())).collect();
        assert_eq!(
            ports,
            [("engine", 8782), ("lol", 8777), ("val", 8778), ("cod", 8780), ("rl", 8781), ("smash", 8784), ("ow", 8785),
             ("r6", 8786), ("eafc", 8789), ("cs2", 8802), ("bball", 8804), ("football", 8805), ("soccer", 8806), ("baseball", 8807), ("volley", 8808), ("hockey", 8809), ("builder", 8800), ("stream", 8775)]
        );
        let i = by_key("val").unwrap().info();
        assert_eq!(i["status"], "off");
        assert_eq!(i["separate"], false);
        assert_eq!(i["restarts"], 0);
        assert_eq!(i["entry"], "/start");
        assert_eq!(tail_lines("a\nb\nc\n", 2), "b\nc");
    }
}
