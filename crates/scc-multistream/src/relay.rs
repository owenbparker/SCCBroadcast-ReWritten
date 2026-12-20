//! Port of apps/multistream/multistream/relay.py: the relay. MediaMTX takes
//! OBS's stream in, and one FFmpeg per platform sends it on.
//!
//! ```text
//!     OBS  --rtmp-->  MediaMTX (port 1935)  --+--> ffmpeg --> YouTube
//!                                             +--> ffmpeg --> Twitch
//!                                             +--> ffmpeg --> ...
//! ```
//!
//! Each FFmpeg copies the stream as it is (no re-encode), except a cropped
//! vertical output, which re-encodes the middle of the picture as 9:16, and a
//! "re-encoded" one, which sends the whole picture at a lower bitrate than
//! OBS's (both on the graphics card when there is one). A watcher checks every
//! second: when OBS starts streaming, every platform that's switched on goes
//! live; one that drops is retried (2 s, 4 s, ... up to 30 s apart) while the
//! others carry on; when OBS stops, they all stop.

use crate::config::{tool, API_PORT, RTMP_PORT};
use crate::log::log;
use crate::procs::{self, Proc};
use crate::settings::{missing, py_int, py_strip, target_url, Settings, CROP, REENCODED, VERTICAL};
use indexmap::IndexMap;
use parking_lot::{Condvar, Mutex};
use scc_core::pyjson::{dumps, py_str, truthy};
use scc_core::util::{monotonic, now};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const VERTICAL_KEY: &str = "vertical";
pub const RETRY_DELAYS: [u64; 5] = [2, 4, 8, 15, 30];
pub const STALL_SECONDS: u64 = 15; // live but nothing sent for this long: restart it
pub const STEADY_SECONDS: f64 = 60.0; // live this long: the next drop retries quickly again
pub const ENCODERS: [&str; 3] = ["h264_nvenc", "h264_amf", "h264_qsv"]; // tried in order, then libx264

/// A Python exception out of the relay: (type name, message).
pub type PyErr = (&'static str, String);

pub fn lan_ip() -> String {
    scc_core::util::lan_ip()
}

/// `port_free(port, host)`
pub fn port_free(port: u16, host: &str) -> bool {
    use socket2::{Domain, Socket, Type};
    let Ok(s) = Socket::new(Domain::IPV4, Type::STREAM, None) else { return false };
    // (a port left in TIME_WAIT by the last run is free (Windows allows that anyway))
    #[cfg(not(windows))]
    let _ = s.set_reuse_address(true);
    let Ok(addr) = format!("{}:{}", host, port).parse::<std::net::SocketAddr>() else { return false };
    s.bind(&addr.into()).is_ok()
}

/// `redact(text, dest)`: the stream key never shown.
pub fn redact(text: &str, dest: &Value) -> String {
    let key = dest.get("key").filter(|k| truthy(k)).map(py_str).unwrap_or_default();
    let key = py_strip(&key);
    if key.chars().count() >= 4 {
        text.replace(key, "••••")
    } else {
        text.to_string()
    }
}

// --- MediaMTX ----------------------------------------------------------------

/// `mediamtx_config(lan, rtmp_port, api_port)`
pub fn mediamtx_config(lan: bool, rtmp_port: u16, api_port: u16) -> String {
    let host = if lan { "" } else { "127.0.0.1" };
    format!(
        "# Written by SCC Multistream each time it starts; edits here are replaced.
logLevel: info
logDestinations: [stdout]
api: yes
apiAddress: 127.0.0.1:{api_port}
metrics: no
pprof: no
playback: no
rtsp: no
hls: no
webrtc: no
srt: no
rtmp: yes
rtmpAddress: {host}:{rtmp_port}
rtmpEncryption: \"no\"
paths:
  all_others:
"
    )
}

pub struct IngestState {
    /// (as saved: the state shows it as it is)
    pub lan: Value,
    pub rtmp_port: u16,
    pub api_port: u16,
    pub data_dir: PathBuf,
    pub proc: Option<Arc<Proc>>,
    pub error: Option<String>,
    /// name -> MediaMTX's info, for the paths OBS is publishing
    pub paths: IndexMap<String, Value>,
    /// name -> kbps
    pub rates: HashMap<String, i64>,
    /// name -> (time, bytesReceived)
    last: HashMap<String, (f64, f64)>,
    restarts: u64,
}

/// `Ingest`: MediaMTX, and what's arriving from OBS.
pub struct Ingest {
    pub st: Mutex<IngestState>,
    /// The tests' FakeIngest: no MediaMTX, always alive, paths set by hand.
    fake: bool,
}

/// `Ingest.source(vertical)` on a set of paths: the path OBS's main (or
/// vertical) output is publishing, or None. Any stream key works for the main
/// one (rtmp://.../live is preferred); the vertical one uses "vertical".
pub fn source_in(paths: &IndexMap<String, Value>, vertical: bool) -> Option<String> {
    let mut names: Vec<&String> = paths.keys().collect();
    names.sort_by(|a, b| (!a.starts_with("live/"), a.as_str()).cmp(&(!b.starts_with("live/"), b.as_str())));
    names
        .into_iter()
        .find(|n| (n.rsplit('/').next().unwrap_or("") == VERTICAL_KEY) == vertical)
        .cloned()
}

impl Ingest {
    pub fn new(lan: Value, rtmp_port: u16, api_port: u16, data_dir: PathBuf) -> Ingest {
        Ingest {
            st: Mutex::new(IngestState {
                lan,
                rtmp_port,
                api_port,
                data_dir,
                proc: None,
                error: None,
                paths: IndexMap::new(),
                rates: HashMap::new(),
                last: HashMap::new(),
                restarts: 0,
            }),
            fake: false,
        }
    }

    /// The tests' FakeIngest.
    pub fn fake() -> Ingest {
        let mut i = Ingest::new(json!(false), RTMP_PORT, API_PORT, PathBuf::from("."));
        i.fake = true;
        i
    }

    /// `start()`: Ok(false) when MediaMTX is missing or a port is taken
    /// (the error says so); Err when it couldn't be started.
    pub fn start(&self) -> io::Result<bool> {
        if self.fake {
            return Ok(true);
        }
        let old = {
            let mut st = self.st.lock();
            st.paths.clear();
            st.proc.take()
        };
        procs::stop(old.as_deref());
        let mut st = self.st.lock();
        let exe = tool("mediamtx");
        if !Path::new(&exe).is_file() {
            let e = format!("MediaMTX is missing ({})", exe);
            log(e.clone(), "error");
            st.error = Some(e);
            return Ok(false);
        }
        let lan = truthy(&st.lan);
        let host = if lan { "0.0.0.0" } else { "127.0.0.1" };
        if !port_free(st.rtmp_port, host) {
            let e = format!(
                "Port {} is in use by another program (another RTMP server, or SCC Multistream already open). Close it, then press Restart.",
                st.rtmp_port
            );
            log(e.clone(), "error");
            st.error = Some(e);
            return Ok(false);
        }
        if !port_free(st.api_port, "127.0.0.1") {
            let e = format!("Port {} is in use by another program. Close it, then press Restart.", st.api_port);
            log(e.clone(), "error");
            st.error = Some(e);
            return Ok(false);
        }
        let conf = st.data_dir.join("mediamtx.yml");
        let conf_s = conf.to_string_lossy().into_owned();
        std::fs::write(&conf, crate::settings::text_mode(&mediamtx_config(lan, st.rtmp_port, st.api_port)))
            .map_err(|e| procs::with_filename(e, &conf_s))?;
        let (proc, pipes) = procs::popen(&[exe, conf_s], procs::Output::Merged, Some(&st.data_dir))?;
        st.proc = Some(proc);
        if let Some(out) = pipes.stdout {
            std::thread::spawn(move || read_log(out));
        }
        st.error = None;
        let where_ = if lan { "this PC and the network" } else { "this PC" };
        log(format!("RTMP server listening on port {} ({})", st.rtmp_port, where_), "info");
        Ok(true)
    }

    pub fn alive(&self) -> bool {
        alive_of(self.fake, &self.st.lock())
    }

    /// `poll()`: refresh what's being published. Restarts MediaMTX if it
    /// died. `wait(seconds)` sleeps, true when the relay is stopping.
    pub fn poll(&self, wait: &dyn Fn(f64) -> bool) -> Result<(), PyErr> {
        if self.fake {
            return Ok(());
        }
        let (proc, api_port) = {
            let st = self.st.lock();
            (st.proc.clone(), st.api_port)
        };
        let Some(proc) = proc else { return Ok(()) };
        if let Some(code) = proc.poll() {
            let n = {
                let mut st = self.st.lock();
                st.restarts += 1;
                st.restarts
            };
            log(format!("RTMP server stopped (exit code {}); restarting", code), "warn");
            if wait(n.min(10) as f64) {
                return Ok(());
            }
            self.start().map_err(|e| (procs::os_error_type(&e), procs::os_error_str(&e)))?;
            return Ok(());
        }
        let url = format!("http://127.0.0.1:{}/v3/paths/list?itemsPerPage=100", api_port);
        let Ok(body) = scc_shared::enginelink::http_get(&url, 2.0) else { return Ok(()) }; // still starting
        let Ok(text) = String::from_utf8(body) else { return Ok(()) };
        let Ok(reply) = scc_core::pyjson::loads(&text) else { return Ok(()) };
        let Some(obj) = reply.as_object() else { return Ok(()) };
        let items = match obj.get("items") {
            Some(Value::Array(a)) => a.clone(),
            _ => vec![],
        };
        let t = monotonic();
        let mut paths = IndexMap::new();
        for p in &items {
            let Some(po) = p.as_object() else { continue };
            if truthy(po.get("ready").unwrap_or(&Value::Null)) {
                let Some(name) = po.get("name") else { return Err(("KeyError", "'name'".into())) };
                paths.insert(py_str(name), p.clone());
            }
        }
        let mut st = self.st.lock();
        st.paths = paths;
        let names: Vec<(String, f64)> = st
            .paths
            .iter()
            .map(|(n, p)| (n.clone(), p.get("bytesReceived").and_then(|b| b.as_f64()).unwrap_or(0.0)))
            .collect();
        for (name, got) in names {
            let (then, before) = st.last.get(&name).copied().unwrap_or((t, got));
            if t - then >= 1.0 {
                let r = ((got - before) * 8.0 / 1000.0 / (t - then)).trunc() as i64;
                st.rates.insert(name.clone(), r);
                st.last.insert(name, (t, got));
            } else {
                st.last.entry(name).or_insert((t, got));
            }
        }
        let gone: Vec<String> = st.last.keys().filter(|n| !st.paths.contains_key(*n)).cloned().collect();
        for name in gone {
            st.last.remove(&name);
            st.rates.remove(&name);
        }
        Ok(())
    }

    pub fn source(&self, vertical: bool) -> Option<String> {
        source_in(&self.st.lock().paths, vertical)
    }

    pub fn url(&self, path: &str) -> String {
        format!("rtmp://127.0.0.1:{}/{}", self.st.lock().rtmp_port, path)
    }

    pub fn stop(&self) {
        let old = {
            let mut st = self.st.lock();
            st.paths.clear();
            st.proc.take()
        };
        procs::stop(old.as_deref());
    }
}

fn alive_of(fake: bool, st: &IngestState) -> bool {
    fake || st.proc.as_ref().map(|p| p.poll().is_none()).unwrap_or(false)
}

/// Lines (as `for raw in proc.stdout`), decoded and stripped.
fn lines(r: impl Read, mut f: impl FnMut(String)) {
    let mut r = BufReader::new(r);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match r.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => f(py_strip(&String::from_utf8_lossy(&buf)).to_string()),
        }
    }
}

/// `Ingest._read_log`: MediaMTX's warnings and OBS connecting, in the log.
fn read_log(out: Box<dyn Read + Send>) {
    lines(out, |line| {
        // "2024/10/20 14:44:01 INF [RTMP] [conn 127.0.0.1:5000] is publishing to path 'live/main', ..."
        let first4: String = line.chars().take(4).collect();
        let body: &str = if !first4.is_empty() && first4.chars().all(|c| c.is_numeric()) {
            line.splitn(3, ' ').last().unwrap_or("")
        } else {
            &line
        };
        if body.starts_with("ERR") || body.starts_with("WAR") {
            log(format!("RTMP server: {}", body.chars().skip(4).collect::<String>()), "warn");
        } else if body.contains("is publishing to path") {
            let what = body.splitn(3, "] ").last().unwrap_or("").split(',').next().unwrap_or("");
            log(format!("OBS connected: {}", what), "info");
        }
    });
}

// --- Encoder for re-encoded outputs (cropped, or at a lower bitrate) --------

/// `find_encoder(ffmpeg)`: the first H.264 encoder that works on this PC:
/// NVIDIA, AMD, Intel, else the CPU.
pub fn find_encoder(ffmpeg: Option<&str>, abort: Option<&AtomicBool>) -> String {
    let ffmpeg = ffmpeg.map(str::to_string).unwrap_or_else(|| tool("ffmpeg"));
    for enc in ENCODERS {
        let args: Vec<String> = [
            ffmpeg.as_str(), "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "color=c=black:s=1280x720:r=30",
            "-frames:v", "5", "-vf", "format=nv12", "-c:v", enc, "-f", "null", "-",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        match procs::run(&args, Duration::from_secs(20), abort) {
            Ok((0, _)) => return enc.to_string(),
            _ => continue,
        }
    }
    "libx264".into()
}

/// `encoder_args(enc, kbps)`
pub fn encoder_args(enc: &str, kbps: i64) -> Vec<String> {
    let rate = [
        "-b:v".to_string(),
        format!("{}k", kbps),
        "-maxrate".into(),
        format!("{}k", kbps),
        "-bufsize".into(),
        format!("{}k", kbps * 2),
    ];
    let head: &[&str] = match enc {
        "h264_nvenc" => &["-c:v", "h264_nvenc", "-preset", "p5", "-rc", "cbr"],
        "h264_amf" => &["-c:v", "h264_amf", "-quality", "balanced", "-rc", "cbr"],
        "h264_qsv" => &["-c:v", "h264_qsv", "-preset", "medium"],
        _ => &["-c:v", "libx264", "-preset", "veryfast"],
    };
    head.iter().map(|s| s.to_string()).chain(rate).collect()
}

/// The middle of a 16:9 picture as 9:16: 1080x1920 from 1440p and up, else 720x1280.
pub const CROP_FILTER: &str =
    "crop=trunc(ih*9/16/2)*2:ih,scale=w='if(gte(ih,1440),1080,720)':h='if(gte(ih,1440),1920,1280)',format=nv12";

/// `ffmpeg_command(dest, source_url, encoder, ffmpeg)`
pub fn ffmpeg_command(dest: &Value, source_url: &str, encoder: &str, ffmpeg: Option<&str>) -> Result<Vec<String>, PyErr> {
    let exe = ffmpeg.map(str::to_string).unwrap_or_else(|| tool("ffmpeg"));
    let mut args: Vec<String> = [
        exe.as_str(), "-hide_banner", "-nostats", "-loglevel", "error", "-progress", "pipe:1", "-rw_timeout", "10000000", "-i",
        source_url,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let video = dest.get("video").and_then(|v| v.as_str());
    if let Some(v) = video.filter(|v| REENCODED.contains(v)) {
        let vf = if v == CROP { CROP_FILTER } else { "format=nv12" };
        let b = dest.get("bitrate").cloned().unwrap_or(Value::Null);
        let kbps = if truthy(&b) { py_int(&b)? } else { 6000 };
        args.extend(["-map", "0:v:0", "-map", "0:a:0?", "-vf", vf].iter().map(|s| s.to_string()));
        args.extend(encoder_args(encoder, kbps));
        args.extend(["-force_key_frames", "expr:gte(t,n_forced*2)", "-c:a", "copy"].iter().map(|s| s.to_string()));
    } else {
        args.extend(["-map", "0", "-c", "copy"].iter().map(|s| s.to_string()));
    }
    args.extend(["-f", "flv", "-flvflags", "no_duration_filesize"].iter().map(|s| s.to_string()));
    args.push(target_url(dest));
    Ok(args)
}

// --- One platform ------------------------------------------------------------

/// `explain(lines, code)`: FFmpeg's last words -> what to do about it.
pub fn explain(lines: &[String], code: i32) -> String {
    let text = lines.join(" ").to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if has(&["connection refused", "failed to resolve", "name or service not known", "no such host", "timed out", "cannot assign"]) {
        return "Couldn't reach the server - check the server address".into();
    }
    if has(&["tls", "handshake", "ssl"]) {
        return "Secure (rtmps) connection failed - check the server address".into();
    }
    if has(&["input/output error", "broken pipe", "connection reset", "end of file"]) {
        return "The platform closed the connection - check the stream key, and that the stream is set up there".into();
    }
    for line in lines.iter().rev() {
        let l = line.to_lowercase();
        if !(l.starts_with("error opening output file") || l.starts_with("conversion failed")) {
            return line.splitn(2, "] ").last().unwrap_or("").to_string();
        }
    }
    match lines.last() {
        Some(l) => l.clone(),
        None => format!("FFmpeg stopped (exit code {})", code),
    }
}

pub struct OutState {
    pub dest: Value,
    pub proc: Option<Arc<Proc>>,
    pub signature: Option<Vec<String>>,
    pub status: String,
    pub message: String,
    pub kbps: i64,
    pub live_since: Option<f64>,
    pub retry_at: f64,
    pub failures: usize,
    pub stderr: Vec<String>,
    /// (total_size, time) at the last rate sample
    bytes: (i64, f64),
    last_growth: f64,
}

/// `Output`: one FFmpeg sending to one platform, with its status (shared
/// with the threads reading its progress and errors).
#[derive(Clone)]
pub struct Output {
    pub st: Arc<Mutex<OutState>>,
}

fn name_of(dest: &Value) -> String {
    py_str(dest.get("name").unwrap_or(&Value::Null))
}

impl Output {
    pub fn new(dest: Value) -> Output {
        Output {
            st: Arc::new(Mutex::new(OutState {
                dest,
                proc: None,
                signature: None,
                status: "off".into(),
                message: String::new(),
                kbps: 0,
                live_since: None,
                retry_at: 0.0,
                failures: 0,
                stderr: vec![],
                bytes: (0, 0.0),
                last_growth: 0.0,
            })),
        }
    }

    pub fn running(&self) -> bool {
        self.st.lock().proc.as_ref().map(|p| p.poll().is_none()).unwrap_or(false)
    }

    /// `start(args)`: FFmpeg, and the threads reading its progress and errors.
    pub fn start(&self, args: &[String]) -> io::Result<()> {
        {
            let mut st = self.st.lock();
            st.stderr.clear();
            st.kbps = 0;
            st.live_since = None;
            let t = monotonic();
            st.bytes = (0, t);
            st.last_growth = t;
            st.status = "starting".into();
            st.message = "Connecting…".into();
        }
        let (proc, pipes) = procs::popen(args, procs::Output::Separate, None)?;
        self.st.lock().proc = Some(proc.clone());
        if let Some(out) = pipes.stdout {
            let me = self.st.clone();
            let p = proc.clone();
            std::thread::spawn(move || read_progress(me, p, out));
        }
        if let Some(err) = pipes.stderr {
            let me = self.st.clone();
            std::thread::spawn(move || read_errors(me, err));
        }
        Ok(())
    }

    pub fn stalled(&self) -> bool {
        let st = self.st.lock();
        st.live_since.is_some() && monotonic() - st.last_growth > STALL_SECONDS as f64
    }

    /// `stop(status, message)`
    pub fn stop(&self, status: &str, message: &str) {
        let proc = self.st.lock().proc.take();
        procs::stop(proc.as_deref());
        let mut st = self.st.lock();
        st.status = status.into();
        st.message = message.into();
        st.kbps = 0;
        st.live_since = None;
    }

    /// `failed(why)`: it stopped on its own (or stalled): try again after a growing delay.
    pub fn failed(&self, why: &str) {
        let delay = {
            let mut st = self.st.lock();
            let steady = st.live_since.map(|t| now() - t > STEADY_SECONDS).unwrap_or(false);
            st.failures = if steady { 1 } else { st.failures + 1 };
            RETRY_DELAYS[st.failures.min(RETRY_DELAYS.len()) - 1]
        };
        self.stop("retrying", why);
        let (name, detail) = {
            let mut st = self.st.lock();
            st.retry_at = monotonic() + delay as f64;
            let detail = match st.stderr.last() {
                Some(l) if !why.contains(l.as_str()) => format!(" [{}]", l),
                _ => String::new(),
            };
            (name_of(&st.dest), detail)
        };
        log(format!("{}: {}{} - retrying in {} s", name, why, detail, delay), "warn");
    }

    pub fn info(&self) -> Value {
        let st = self.st.lock();
        let wait = if st.status == "retrying" { ((st.retry_at - monotonic() + 0.99).trunc() as i64).max(0) } else { 0 };
        json!({"id": st.dest.get("id").cloned().unwrap_or(Value::Null), "status": st.status, "message": st.message,
               "kbps": st.kbps, "live_since": st.live_since, "retry_in": wait})
    }

    pub fn dest(&self) -> Value {
        self.st.lock().dest.clone()
    }
}

/// `Output._read_progress`: FFmpeg's `-progress` lines.
fn read_progress(me: Arc<Mutex<OutState>>, proc: Arc<Proc>, out: Box<dyn Read + Send>) {
    let mut size: i64 = 0;
    lines(out, |line| {
        let (key, value) = line.split_once('=').unwrap_or((line.as_str(), ""));
        if key == "total_size" && !value.is_empty() && value.chars().all(|c| c.is_ascii_digit()) {
            size = value.parse().unwrap_or(i64::MAX);
        } else if key == "progress" {
            let mut st = me.lock();
            if st.proc.as_ref().map(|p| Arc::ptr_eq(p, &proc)).unwrap_or(false) {
                sample(&mut st, size);
            }
        }
    });
}

/// `Output._sample(size)`
fn sample(st: &mut OutState, size: i64) {
    let t = monotonic();
    let (last_size, last_time) = st.bytes;
    if size > last_size {
        st.last_growth = t;
        if st.live_since.is_none() {
            st.live_since = Some(now());
            st.status = "live".into();
            st.message = String::new();
            log(format!("{}: live", name_of(&st.dest)), "info");
        }
    }
    if t - last_time >= 2.0 {
        st.kbps = ((size - last_size) as f64 * 8.0 / 1000.0 / (t - last_time)).trunc() as i64;
        st.bytes = (size, t);
    }
}

/// `Output._read_errors`: FFmpeg's last 8 error lines (keys taken out).
fn read_errors(me: Arc<Mutex<OutState>>, err: Box<dyn Read + Send>) {
    lines(err, |line| {
        let mut st = me.lock();
        let line = redact(&line, &st.dest);
        if !line.is_empty() {
            st.stderr.push(line);
            let n = st.stderr.len();
            if n > 8 {
                st.stderr.drain(..n - 8);
            }
        }
    });
}

// --- The watcher -------------------------------------------------------------

/// Starts an output's FFmpeg (the tests replace it).
pub type StartHook = Box<dyn Fn(&Output, &[String]) -> io::Result<()> + Send + Sync>;

pub struct RelayInner {
    pub outputs: IndexMap<String, Output>,
    /// path -> when OBS started sending it
    pub ingest_since: IndexMap<String, f64>,
}

pub struct Relay {
    pub settings: Arc<Settings>,
    pub ingest: Arc<Ingest>,
    /// (Python's `_lock`)
    pub inner: Mutex<RelayInner>,
    pub encoder: Mutex<Option<String>>,
    stopping: Mutex<bool>,
    wake: Condvar,
    abort: AtomicBool,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    pub start_hook: Option<StartHook>,
}

/// A destination's id as a key (ids are usually text, but any JSON value works).
fn id_key(v: &Value) -> String {
    dumps(v)
}

impl Relay {
    pub fn new(settings: Arc<Settings>, ingest: Option<Arc<Ingest>>) -> Relay {
        let ingest = ingest.unwrap_or_else(|| {
            Arc::new(Ingest::new(settings.get("lan"), RTMP_PORT, API_PORT, crate::config::data_dir()))
        });
        Relay {
            settings,
            ingest,
            inner: Mutex::new(RelayInner { outputs: IndexMap::new(), ingest_since: IndexMap::new() }),
            encoder: Mutex::new(None),
            stopping: Mutex::new(false),
            wake: Condvar::new(),
            abort: AtomicBool::new(false),
            thread: Mutex::new(None),
            start_hook: None,
        }
    }

    /// `start()`: MediaMTX, the watcher, and the search for an encoder.
    pub fn start(self: &Arc<Self>) -> io::Result<()> {
        self.ingest.start()?;
        *self.stopping.lock() = false;
        self.abort.store(false, Ordering::SeqCst);
        let me = self.clone();
        *self.thread.lock() = Some(std::thread::spawn(move || me.watch()));
        let me = self.clone();
        std::thread::spawn(move || me.pick_encoder());
        Ok(())
    }

    fn pick_encoder(&self) {
        let chosen = self.settings.get("encoder");
        let chosen = if truthy(&chosen) { py_str(&chosen) } else { "auto".into() };
        let enc = if chosen == "auto" { find_encoder(None, Some(&self.abort)) } else { chosen };
        if self.abort.load(Ordering::SeqCst) {
            return; // (stopping: its answer doesn't count)
        }
        log(format!("Re-encoded outputs (vertical crop, lower bitrate) use {}", enc), "info");
        *self.encoder.lock() = Some(enc);
    }

    /// `restart(lan)`: restart the RTMP server (e.g. after changing who can stream in).
    pub fn restart(&self, lan: Option<bool>) -> io::Result<()> {
        let inner = self.inner.lock();
        for out in inner.outputs.values() {
            out.stop("off", "");
        }
        if let Some(l) = lan {
            self.ingest.st.lock().lan = json!(l);
        }
        self.ingest.stop();
        self.ingest.start()?;
        Ok(())
    }

    /// `stop()`: the watcher, every FFmpeg and MediaMTX.
    pub fn stop(&self) {
        *self.stopping.lock() = true;
        self.wake.notify_all();
        self.abort.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.lock().take() {
            let _ = t.join();
        }
        let inner = self.inner.lock();
        for out in inner.outputs.values() {
            out.stop("off", "");
        }
        self.ingest.stop();
    }

    /// Sleeps up to `secs`; true when stopping.
    fn wait(&self, secs: f64) -> bool {
        let mut s = self.stopping.lock();
        if !*s {
            self.wake.wait_for(&mut s, Duration::from_secs_f64(secs));
        }
        *s
    }

    /// `poke()`: apply a settings change now rather than on the next second.
    pub fn poke(&self) -> Result<(), PyErr> {
        let mut inner = self.inner.lock();
        self.tick(&mut inner)
    }

    fn watch(&self) {
        while !*self.stopping.lock() {
            if let Err((t, m)) = self.ingest.poll(&|s| self.wait(s)) {
                log(format!("Relay error: {}: {}", t, m), "error");
            }
            {
                let mut inner = self.inner.lock();
                if let Err((t, m)) = self.tick(&mut inner) {
                    // never let the watcher die
                    log(format!("Relay error: {}: {}", t, m), "error");
                }
            }
            if self.wait(1.0) {
                break;
            }
        }
    }

    /// `tick()`: bring each platform's FFmpeg in line with the settings and
    /// with what OBS is sending. Called every second.
    pub fn tick(&self, inner: &mut RelayInner) -> Result<(), PyErr> {
        let t = monotonic();
        let paths: Vec<String> = self.ingest.st.lock().paths.keys().cloned().collect();
        let gone: Vec<String> = inner.ingest_since.keys().filter(|p| !paths.contains(p)).cloned().collect();
        for path in gone {
            log(format!("OBS stopped sending {}", path), "info");
            inner.ingest_since.shift_remove(&path);
        }
        for path in paths {
            inner.ingest_since.entry(path).or_insert_with(now);
        }

        let mut dests: IndexMap<String, Value> = IndexMap::new();
        for d in self.settings.destinations() {
            let k = id_key(d.get("id").unwrap_or(&Value::Null));
            dests.insert(k, d);
        }
        let gone: Vec<String> = inner.outputs.keys().filter(|k| !dests.contains_key(*k)).cloned().collect();
        for k in gone {
            if let Some(out) = inner.outputs.shift_remove(&k) {
                out.stop("off", "");
            }
        }
        for (k, dest) in dests {
            let out = inner.outputs.entry(k).or_insert_with(|| Output::new(dest.clone())).clone();
            out.st.lock().dest = dest;
            self.tick_output(&out, t)?;
        }
        Ok(())
    }

    fn tick_output(&self, out: &Output, t: f64) -> Result<(), PyErr> {
        let dest = out.dest();
        let name = name_of(&dest);
        if !truthy(dest.get("enabled").unwrap_or(&Value::Null)) {
            let running = out.running();
            if running || out.st.lock().status != "off" {
                if running {
                    log(format!("{}: stopped", name), "info");
                }
                out.stop("off", "");
                out.st.lock().failures = 0;
            }
            return Ok(());
        }
        let need = missing(&dest);
        if !need.is_empty() {
            out.stop("setup", need);
            return Ok(());
        }
        let vertical = dest.get("video").and_then(|v| v.as_str()) == Some(VERTICAL);
        let Some(source) = self.ingest.source(vertical) else {
            if out.running() {
                log(format!("{}: stopped (OBS isn't streaming)", name), "info");
            }
            let waiting =
                if vertical { "Waiting for OBS's vertical output (stream key \"vertical\")" } else { "Waiting for OBS" };
            out.stop("waiting", waiting);
            out.st.lock().failures = 0;
            return Ok(());
        };
        let encoder = self.encoder.lock().clone();
        let reencoded = dest.get("video").and_then(|v| v.as_str()).map(|v| REENCODED.contains(&v)).unwrap_or(false);
        if reencoded && encoder.is_none() {
            out.stop("starting", "Finding the best encoder…");
            return Ok(());
        }
        let args = ffmpeg_command(&dest, &self.ingest.url(&source), encoder.as_deref().unwrap_or("libx264"), None)?;
        if out.running() {
            if out.st.lock().signature.as_ref() != Some(&args) {
                // settings changed while live
                log(format!("{}: settings changed, reconnecting", name), "info");
                out.stop("off", "");
            } else if out.stalled() {
                out.failed(&format!("No data sent for {} s", STALL_SECONDS));
                return Ok(());
            } else {
                return Ok(());
            }
        } else {
            let ended = out.st.lock().proc.clone();
            if let Some(p) = ended {
                // FFmpeg ended on its own
                let code = p.returncode().unwrap_or(-1);
                let why = explain(&out.st.lock().stderr.clone(), code);
                out.failed(&why);
                return Ok(());
            }
        }
        {
            let st = out.st.lock();
            if st.status == "retrying" && t < st.retry_at {
                return Ok(());
            }
        }
        let started = match &self.start_hook {
            Some(h) => h(out, &args),
            None => out.start(&args),
        };
        match started {
            Ok(()) => {
                out.st.lock().signature = Some(args);
                log(format!("{}: connecting", name), "info");
            }
            Err(e) => {
                out.st.lock().proc = None;
                out.failed(&format!("Couldn't start FFmpeg ({})", procs::os_error_str(&e)));
            }
        }
        Ok(())
    }

    /// `state()`: what the panel shows.
    pub fn state(&self) -> Value {
        let inner = self.inner.lock();
        let outputs: Vec<Value> = inner.outputs.values().map(|o| o.info()).collect();
        let encoder = self.encoder.lock().clone();
        let st = self.ingest.st.lock();
        let main = source_in(&st.paths, false);
        let vert = source_in(&st.paths, true);
        let status = if st.error.is_some() {
            "error"
        } else if !alive_of(self.ingest.fake, &st) {
            "starting"
        } else if main.is_some() {
            "live"
        } else {
            "waiting"
        };
        let lan = truthy(&st.lan);
        let host = if lan { lan_ip() } else { "127.0.0.1".into() };
        let rate = |p: &Option<String>| p.as_ref().and_then(|p| st.rates.get(p)).copied().unwrap_or(0);
        let tracks = main
            .as_ref()
            .and_then(|m| st.paths.get(m))
            .filter(|p| truthy(p))
            .and_then(|p| p.get("tracks"))
            .filter(|t| truthy(t))
            .cloned()
            .unwrap_or_else(|| json!([]));
        let since = main.as_ref().and_then(|m| inner.ingest_since.get(m)).copied();
        let upload: i64 = outputs.iter().map(|o| o["kbps"].as_i64().unwrap_or(0)).sum();
        json!({
            "ingest": {"status": status, "error": st.error, "path": main, "kbps": rate(&main),
                       "tracks": tracks,
                       "since": since,
                       "server": format!("rtmp://127.0.0.1:{}/live", st.rtmp_port),
                       "lan_server": if lan { json!(format!("rtmp://{}:{}/live", host, st.rtmp_port)) } else { Value::Null },
                       "key": "main", "vertical_key": VERTICAL_KEY, "lan": st.lan,
                       "vertical": if vert.is_some() { json!({"path": vert, "kbps": rate(&vert)}) } else { Value::Null }},
            "outputs": outputs,
            "encoder": encoder,
            "upload_kbps": upload,
        })
    }
}
