//! Port of apps/gfxengine/gfxengine/media.py: video files (what they are:
//! length, see-through or not) and turning them into video the outputs can
//! play, with FFmpeg (a child process, as the Python ran it).
//!
//! FFmpeg is found as: ffmpeg(.exe) next to the app, then on PATH, then
//! imageio-ffmpeg's copy (the desktop build's `_internal/imageio_ffmpeg`, or
//! the Python's site-packages in development; `IMAGEIO_FFMPEG_EXE` first).

use crate::error::{val, R};
use crate::py::{self, g};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

pub const PLAYABLE_CODECS: [&str; 4] = ["h264", "vp8", "vp9", "av1"];
pub const VIDEO_EXTS: [&str; 12] = [".mp4", ".webm", ".m4v", ".mov", ".avi", ".mkv", ".mxf", ".gif", ".wmv", ".flv", ".mpg", ".mpeg"];
pub const AUDIO_EXTS: [&str; 6] = [".mp3", ".wav", ".ogg", ".m4a", ".aac", ".flac"];

#[cfg(windows)]
const NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const BELOW_NORMAL: u32 = 0x0000_4000;

/// A Command that opens no console window on Windows.
pub fn command(exe: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(NO_WINDOW);
    }
    c
}

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

/// `shutil.which(name)`.
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) && !name.contains('.') {
        std::env::var("PATHEXT").unwrap_or(".COM;.EXE;.BAT;.CMD".into()).split(';').map(|e| e.to_lowercase()).collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        for e in &exts {
            let p = dir.join(format!("{}{}", name, e));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn imageio_binary(dir: &Path) -> Option<PathBuf> {
    let mut names: Vec<String> = crate::util::listdir(dir);
    names.retain(|n| n.starts_with("ffmpeg") && (!cfg!(windows) || n.to_lowercase().ends_with(".exe")));
    names.sort();
    names.last().map(|n| dir.join(n)).filter(|p| p.is_file())
}

fn find_ffmpeg() -> Option<PathBuf> {
    let app = scc_core::paths::app_dir();
    let beside = app.join(exe_name());
    if beside.is_file() {
        return Some(beside);
    }
    if let Some(p) = which("ffmpeg") {
        return Some(p);
    }
    if let Some(p) = std::env::var_os("IMAGEIO_FFMPEG_EXE").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    let mut dirs = vec![app.join("_internal").join("imageio_ffmpeg").join("binaries")];
    // (in development: the Python's own imageio-ffmpeg)
    let res = scc_core::paths::resource_root();
    for root in [res.join(".venv"), PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("pyenv")] {
        for lib in ["lib", "Lib"] {
            let l = root.join(lib);
            for py in crate::util::listdir(&l) {
                dirs.push(l.join(py).join("site-packages").join("imageio_ffmpeg").join("binaries"));
            }
            dirs.push(l.join("site-packages").join("imageio_ffmpeg").join("binaries"));
        }
    }
    dirs.iter().find_map(|d| imageio_binary(d))
}

/// `ffmpeg_path()` (looked for again each minute: one installed meanwhile is found).
pub fn ffmpeg_path() -> Option<PathBuf> {
    static CACHE: Mutex<Option<(std::time::Instant, Option<PathBuf>)>> = Mutex::new(None);
    let mut c = CACHE.lock();
    if let Some((at, p)) = c.as_ref() {
        if at.elapsed().as_secs() < 60 {
            return p.clone();
        }
    }
    let p = find_ffmpeg();
    *c = Some((std::time::Instant::now(), p.clone()));
    p
}

fn run_stderr(args: &[&std::ffi::OsStr], timeout_s: u64) -> String {
    let Some(exe) = ffmpeg_path() else { return String::new() };
    let Ok(mut child) = command(&exe).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn() else {
        return String::new();
    };
    let mut err = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut buf = vec![];
        let _ = std::io::Read::read_to_end(&mut err, &mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed().as_secs() >= timeout_s => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(_) => break,
        }
    }
    reader.join().unwrap_or_default()
}

/// {"duration" (s), "width", "height", "fps", "codec", "alpha", "audio"}
/// for a video, read from FFmpeg's description of it.
pub fn probe(path: &Path) -> Value {
    let mut info = json!({"duration": 0.0, "width": 0, "height": 0, "fps": 30.0, "codec": "", "alpha": false, "audio": false});
    if ffmpeg_path().is_none() {
        return info;
    }
    let err = run_stderr(&["-hide_banner".as_ref(), "-i".as_ref(), path.as_os_str()], 30);
    probe_text(&err, &mut info);
    info
}

/// Reads FFmpeg's description of a file into `info`.
pub fn probe_text(err: &str, info: &mut Value) {
    let dur = regex::Regex::new(r"Duration: (\d+):(\d+):(\d+(?:\.\d+)?)").unwrap();
    if let Some(m) = dur.captures(err) {
        let h: f64 = m[1].parse().unwrap_or(0.0);
        let mi: f64 = m[2].parse().unwrap_or(0.0);
        let s: f64 = m[3].parse().unwrap_or(0.0);
        info["duration"] = json!(h * 3600.0 + mi * 60.0 + s);
    }
    let codec_re = regex::Regex::new(r"Video: (\w+)").unwrap();
    let size_re = regex::Regex::new(r", (\d{2,5})x(\d{2,5})").unwrap();
    let fps_re = regex::Regex::new(r"([\d.]+) fps").unwrap();
    let tbr_re = regex::Regex::new(r"([\d.]+) tbr").unwrap();
    let alpha_re = regex::Regex::new(r"\b(yuva\w*|argb|rgba|bgra|abgr|ya8|ya16\w*|rgba64\w*|gbrap\w*|pal8)\b").unwrap();
    let alpha_mode = regex::Regex::new(r"alpha_mode\s*:\s*1").unwrap();
    for line in crate::data::splitlines(err) {
        if line.contains("Video:") && info["codec"] == "" {
            let codec = codec_re.captures(&line).map(|m| m[1].to_string()).unwrap_or_default();
            info["codec"] = json!(codec);
            if let Some(m) = size_re.captures(&line) {
                info["width"] = json!(m[1].parse::<i64>().unwrap_or(0));
                info["height"] = json!(m[2].parse::<i64>().unwrap_or(0));
            }
            if let Some(m) = fps_re.captures(&line).or_else(|| tbr_re.captures(&line)) {
                if let Some(f) = py::parse_float(&m[1]) {
                    info["fps"] = json!(f);
                }
            }
            // (line.split(codec, 1)[-1]: an empty codec splits nothing off in Rust, as Python raises... the whole line)
            let fmt = if codec.is_empty() { line.as_str() } else { line.split_once(codec.as_str()).map(|x| x.1).unwrap_or(&line) };
            info["alpha"] = json!(alpha_re.is_match(fmt));
        }
        if line.contains("Audio:") {
            info["audio"] = json!(true);
        }
        if alpha_mode.is_match(&line) {
            info["alpha"] = json!(true);
        }
    }
}

pub fn playable(path: &Path, info: Option<&Value>) -> bool {
    let owned;
    let info = match info {
        Some(i) => i,
        None => {
            owned = probe(path);
            &owned
        }
    };
    let low = path.to_string_lossy().to_lowercase();
    (low.ends_with(".mp4") || low.ends_with(".webm") || low.ends_with(".m4v"))
        && PLAYABLE_CODECS.contains(&g(info, "codec").as_str().unwrap_or(""))
}

/// When a stinger covers the whole picture (ms), or None.
pub fn stinger_cut(path: &Path) -> Option<i64> {
    let info = probe(path);
    if !py::truthy(g(&info, "alpha")) {
        return Some((py::f64_of(g(&info, "duration")) * 500.0) as i64);
    }
    let codec = g(&info, "codec").as_str().unwrap_or("");
    let os = |s: &'static str| -> &'static std::ffi::OsStr { std::ffi::OsStr::new(s) };
    let mut args: Vec<&std::ffi::OsStr> = vec![os("-hide_banner")];
    if codec == "vp9" {
        args.extend([os("-c:v"), os("libvpx-vp9")]);
    } else if codec == "vp8" {
        args.extend([os("-c:v"), os("libvpx")]);
    }
    let rest: [&std::ffi::OsStr; 8] = [
        "-i".as_ref(),
        path.as_os_str(),
        "-vf".as_ref(),
        "alphaextract,scale=96:54,signalstats,metadata=print:key=lavfi.signalstats.YMIN".as_ref(),
        "-an".as_ref(),
        "-f".as_ref(),
        "null".as_ref(),
        "-".as_ref(),
    ];
    args.extend(rest);
    let out = run_stderr(&args, 300);
    let times: Vec<f64> = regex::Regex::new(r"pts_time:([\d.]+)")
        .unwrap()
        .captures_iter(&out)
        .map(|m| py::parse_float(&m[1]).unwrap_or(0.0))
        .collect();
    let mins: Vec<i64> = regex::Regex::new(r"YMIN=(\d+)").unwrap().captures_iter(&out).map(|m| m[1].parse().unwrap_or(0)).collect();
    for (t, v) in times.iter().zip(mins) {
        if v >= 250 {
            return Some((t * 1000.0) as i64 + 20);
        }
    }
    None
}

// --- background jobs ---------------------------------------------------------------

pub type Progress<'a> = &'a (dyn Fn(f64) + Sync);
pub type JobFn = Box<dyn FnOnce(Progress) -> R<Value> + Send>;
type Listener = Arc<dyn Fn() + Send + Sync>;

/// Conversions running in the background, for the Assets page to show.
#[derive(Default)]
pub struct Jobs {
    jobs: Mutex<Vec<(String, Value)>>,
    listeners: Mutex<Vec<Listener>>,
}

impl Jobs {
    pub fn new() -> Arc<Jobs> {
        Arc::new(Jobs::default())
    }

    pub fn on_change(&self, f: impl Fn() + Send + Sync + 'static) {
        self.listeners.lock().push(Arc::new(f));
    }

    pub fn list(&self) -> Vec<Value> {
        self.jobs.lock().iter().map(|(_, j)| j.clone()).collect()
    }

    fn set(&self, jid: &str, changes: &[(&str, Value)]) {
        {
            let mut j = self.jobs.lock();
            if let Some((_, job)) = j.iter_mut().find(|(k, _)| k == jid) {
                for (k, v) in changes {
                    job[*k] = v.clone();
                }
            }
        }
        let ls: Vec<Listener> = self.listeners.lock().clone();
        for f in ls {
            f();
        }
    }

    pub fn start(self: &Arc<Self>, name: &str, f: JobFn) -> String {
        let jid = {
            let mut j = self.jobs.lock();
            let jid = format!("j{}", j.len() + 1);
            j.push((jid.clone(), json!({"id": jid, "name": name, "status": "running", "progress": 0, "error": null, "result": null})));
            jid
        };
        let me = self.clone();
        let id = jid.clone();
        let name = name.to_string();
        std::thread::Builder::new()
            .name("gfx-job".into())
            .spawn(move || {
                let progress = |p: f64| me.set(&id, &[("progress", json!(p as i64))]);
                match f(&progress) {
                    Ok(result) => me.set(&id, &[("status", json!("done")), ("progress", json!(100)), ("result", result)]),
                    Err(e) => {
                        crate::log().error(format!("{}: {}", name, e.message()));
                        me.set(&id, &[("status", json!("error")), ("error", json!(e.message()))]);
                    }
                }
            })
            .ok();
        jid
    }
}

/// Converts src to dest_base + ".webm" (see-through) or ".mp4". src may be a
/// PNG sequence pattern with sequence=true. Returns the file written.
pub fn convert(src: &Path, dest_base: &Path, alpha: Option<bool>, fps: Option<f64>, progress: Progress, sequence: bool) -> R<PathBuf> {
    let Some(exe) = ffmpeg_path() else {
        return Err(val("FFmpeg isn't available, so this video can't be converted. Use MP4 (H.264) or WebM, or install FFmpeg."));
    };
    let (duration, info_alpha, inputs): (f64, bool, Vec<std::ffi::OsString>) = if sequence {
        // (str(fps or 30): a float given is "25.0", none is "30")
        let fs = match fps.filter(|f| *f != 0.0) {
            Some(f) => scc_core::pyjson::py_float(f),
            None => "30".to_string(),
        };
        (0.0, alpha.unwrap_or(true), vec!["-framerate".into(), fs.into(), "-i".into(), src.as_os_str().to_owned()])
    } else {
        let info = probe(src);
        (py::f64_of(g(&info, "duration")), py::truthy(g(&info, "alpha")), vec!["-i".into(), src.as_os_str().to_owned()])
    };
    let see_through = alpha.unwrap_or(info_alpha);
    let base = dest_base.to_string_lossy().into_owned();
    let dest = PathBuf::from(format!("{}{}", base, if see_through { ".webm" } else { ".mp4" }));
    let codec: &[&str] = if see_through {
        &["-c:v", "libvpx-vp9", "-pix_fmt", "yuva420p", "-auto-alt-ref", "0", "-crf", "30", "-b:v", "0", "-row-mt", "1", "-deadline", "good", "-cpu-used", "4", "-c:a", "libopus", "-b:a", "160k"]
    } else {
        &["-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "18", "-preset", "medium", "-movflags", "+faststart", "-c:a", "aac", "-b:a", "192k"]
    };
    let part = PathBuf::from(format!("{}.part", dest.to_string_lossy()));
    let mut cmd = command(&exe);
    cmd.arg("-hide_banner").arg("-y").args(&inputs).args(codec).args(["-progress", "pipe:1", "-nostats"]);
    cmd.args(["-f", if see_through { "webm" } else { "mp4" }]).arg(&part);
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(crate::error::Error::from)?;
    let mut err = child.stderr.take().unwrap();
    let err_reader = std::thread::spawn(move || {
        let mut buf = vec![];
        let _ = std::io::Read::read_to_end(&mut err, &mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });
    let out = child.stdout.take().unwrap();
    let re = regex::Regex::new(r"^out_time_us=(\d+)").unwrap();
    for line in std::io::BufRead::lines(std::io::BufReader::new(out)).map_while(Result::ok) {
        if let Some(m) = re.captures(&line) {
            if duration > 0.0 {
                let us: f64 = m[1].parse().unwrap_or(0.0);
                progress((us / 1e6 / duration * 100.0).min(99.0));
            }
        }
    }
    let status = child.wait().map_err(crate::error::Error::from)?;
    let err_text = err_reader.join().unwrap_or_default();
    if !status.success() {
        let _ = std::fs::remove_file(&part);
        let lines: Vec<&str> = err_text.split_inclusive('\n').collect();
        let last: String = lines[lines.len().saturating_sub(3)..].concat();
        return Err(val(format!("FFmpeg couldn't convert it: {}", last.trim())));
    }
    std::fs::rename(&part, &dest).map_err(crate::error::Error::from)?;
    Ok(dest)
}

pub fn meta_path(assets_dir: &Path) -> PathBuf {
    assets_dir.join(".meta.json")
}

pub fn load_meta(assets_dir: &Path) -> Map<String, Value> {
    std::fs::read_to_string(meta_path(assets_dir))
        .ok()
        .and_then(|t| scc_core::pyjson::loads(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

pub fn save_meta(assets_dir: &Path, meta: &Map<String, Value>) {
    let _ = scc_core::safefile::write_json(&meta_path(assets_dir), &Value::Object(meta.clone()), false, Some(1));
}

// --- the background loop, coloured once ---------------------------------------

pub const GREY: [f64; 3] = [0.2126, 0.7152, 0.0722];

pub fn parse_colour(colour: &str) -> Option<[u8; 3]> {
    let re = regex::Regex::new(r"^#?([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$").unwrap();
    let m = re.captures(colour.trim())?;
    let h: String = if m[1].len() == 6 { m[1].to_string() } else { m[1].chars().flat_map(|c| [c, c]).collect() };
    Some([0, 2, 4].map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()))
}

/// The filter that makes the loop one colour (grayscale(1) brightness(b), the colour multiplied).
pub fn tint_filter(rgb: [u8; 3], brightness: f64) -> String {
    let mut grey = vec![];
    for c in ["r", "g", "b"] {
        for (k, w) in ["r", "g", "b"].iter().zip(GREY) {
            grey.push(format!("{}{}={:.5}", c, k, w * brightness));
        }
    }
    let [r, g, b] = rgb.map(|v| v as f64 / 255.0);
    format!(
        "scale=in_color_matrix=bt709:in_range=tv,format=gbrp,colorchannelmixer={},colorchannelmixer=rr={:.5}:gg={:.5}:bb={:.5},scale=out_color_matrix=bt709:out_range=tv,format=yuv420p",
        grey.join(":"),
        r,
        g,
        b
    )
}

/// Writes src in one colour to dest (MP4, H.264).
pub fn tint_loop(src: &Path, dest: &Path, colour: &str, brightness: f64, threads: u32) -> R<PathBuf> {
    let Some(exe) = ffmpeg_path() else { return Err(val("FFmpeg isn't available")) };
    let Some(rgb) = parse_colour(colour) else { return Err(val(format!("Not a colour: {}", colour))) };
    let vf = tint_filter(rgb, brightness);
    let part = PathBuf::from(format!("{}.part", dest.to_string_lossy()));
    // (below normal priority: the outputs come first)
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new(&exe);
        c.creation_flags(NO_WINDOW | BELOW_NORMAL);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = match which("nice") {
        Some(nice) => {
            let mut c = Command::new(nice);
            c.args(["-n", "10"]).arg(&exe);
            c
        }
        None => Command::new(&exe),
    };
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-i"]).arg(src);
    cmd.args(["-map", "0:v:0", "-vf", &vf, "-c:v", "libx264", "-preset", "veryfast", "-crf", "16", "-g", "60", "-threads", &threads.to_string()]);
    cmd.args(["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-movflags", "+faststart", "-an", "-f", "mp4"]);
    cmd.arg(&part);
    let child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(crate::error::Error::from)?;
    let pid = child.id();
    let folder = dest.parent().map(Path::to_path_buf).unwrap_or_default();
    BAKES.lock().push((pid, folder));
    let out = child.wait_with_output();
    BAKES.lock().retain(|(p, _)| *p != pid);
    let out = out.map_err(crate::error::Error::from)?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&part);
        let e = String::from_utf8_lossy(&out.stderr);
        let e = e.trim();
        let tail: String = e.chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
        return Err(val(format!("FFmpeg couldn't colour the loop: {}", tail)));
    }
    std::fs::rename(&part, dest).map_err(crate::error::Error::from)?;
    Ok(dest.to_path_buf())
}

/// The loop bakes running now: (process ID, the loops folder).
static BAKES: Mutex<Vec<(u32, PathBuf)>> = Mutex::new(Vec::new());

/// Stops the loop bakes still running into `folder` (the engine is closing:
/// an FFmpeg left behind would go on using the CPU for minutes; the Python
/// engine leaves them). An unfinished bake is started again next time.
pub fn stop_bakes(folder: &Path) {
    let pids: Vec<u32> = {
        let mut b = BAKES.lock();
        let (gone, keep): (Vec<_>, Vec<_>) = b.drain(..).partition(|(_, f)| f == folder);
        *b = keep;
        gone.into_iter().map(|(p, _)| p).collect()
    };
    for pid in pids {
        kill_pid(pid);
    }
}

fn kill_pid(pid: u32) {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                let _ = TerminateProcess(h, 1);
                let _ = CloseHandle(h);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill").arg(pid.to_string()).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

struct BakerState {
    queue: Vec<(String, PathBuf, String, f64)>,
    failed: std::collections::HashMap<String, String>,
    busy: Option<String>,
}

/// Coloured copies of background loops, made in the background, one at a
/// time, kept in a folder (the newest KEEP).
pub struct LoopBaker {
    pub folder: PathBuf,
    on_done: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    state: Mutex<BakerState>,
}

impl LoopBaker {
    pub const KEEP: usize = 24;

    pub fn new(folder: PathBuf) -> Arc<LoopBaker> {
        Arc::new(LoopBaker {
            folder,
            on_done: Mutex::new(None),
            state: Mutex::new(BakerState { queue: vec![], failed: Default::default(), busy: None }),
        })
    }

    pub fn set_on_done(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.on_done.lock() = Some(Arc::new(f));
    }

    pub fn key(path: &Path, colour: &str, brightness: f64) -> String {
        use sha1::Digest;
        let meta = std::fs::metadata(path).ok();
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let mtime = crate::util::mtime(path) as i64;
        let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let raw = format!("{}|{}|{}|{}|{:.3}|1", abs.to_string_lossy(), size, mtime, colour.to_lowercase(), brightness);
        let h = sha1::Sha1::digest(raw.as_bytes());
        hex::encode(h)[..20].to_string()
    }

    /// The file for "<key>.mp4" (None if it isn't made).
    pub fn file(&self, name: &str) -> Option<PathBuf> {
        let re = regex::Regex::new(r"^[0-9a-f]{20}\.mp4$").unwrap();
        if !re.is_match(name) {
            return None;
        }
        let p = self.folder.join(name);
        p.is_file().then_some(p)
    }

    /// {"file": "<key>.mp4"} when the copy is made; else started (or queued)
    /// and {"pending": true}, or {"error": why}.
    pub fn get(self: &Arc<Self>, path: Option<&Path>, colour: &str, brightness: f64) -> Value {
        let Some(path) = path.filter(|p| p.is_file()) else { return json!({"error": "No such video"}) };
        if parse_colour(colour).is_none() {
            return json!({"error": "Not a colour"});
        }
        let brightness = brightness.clamp(0.0, 10.0);
        let key = LoopBaker::key(path, colour, brightness);
        if self.folder.join(format!("{}.mp4", key)).is_file() {
            return json!({"file": format!("{}.mp4", key)});
        }
        let mut st = self.state.lock();
        if let Some(e) = st.failed.get(&key) {
            return json!({"error": e});
        }
        if st.busy.as_deref() != Some(&key) && st.queue.iter().all(|q| q.0 != key) {
            st.queue.push((key, path.to_path_buf(), colour.to_string(), brightness));
            if st.busy.is_none() {
                st.busy = Some("starting".into());
                let me = self.clone();
                std::thread::Builder::new().name("gfx-loop-baker".into()).spawn(move || me.run()).ok();
            }
        }
        json!({"pending": true})
    }

    fn run(&self) {
        loop {
            let (key, path, colour, brightness) = {
                let mut st = self.state.lock();
                if st.queue.is_empty() {
                    st.busy = None;
                    return;
                }
                let q = st.queue.remove(0);
                st.busy = Some(q.0.clone());
                q
            };
            let _ = std::fs::create_dir_all(&self.folder);
            match tint_loop(&path, &self.folder.join(format!("{}.mp4", key)), &colour, brightness, 2) {
                Ok(_) => {
                    crate::log().info(format!(
                        "Coloured the background loop {} {} for the outputs",
                        path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                        colour
                    ));
                    self.trim();
                    let f = self.on_done.lock().clone();
                    if let Some(f) = f {
                        f();
                    }
                }
                Err(e) => {
                    crate::log().error(format!("Couldn't colour the background loop: {}", e.message()));
                    self.state.lock().failed.insert(key, e.message());
                }
            }
        }
    }

    fn trim(&self) {
        let mut files: Vec<PathBuf> = crate::util::listdir(&self.folder)
            .into_iter()
            .filter(|f| f.ends_with(".mp4"))
            .map(|f| self.folder.join(f))
            .collect();
        files.sort_by(|a, b| crate::util::mtime(b).partial_cmp(&crate::util::mtime(a)).unwrap_or(std::cmp::Ordering::Equal));
        for old in files.iter().skip(Self::KEEP) {
            let _ = std::fs::remove_file(old);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn probe_reads_ffmpeg() {
        let mut info = json!({"duration": 0.0, "width": 0, "height": 0, "fps": 30.0, "codec": "", "alpha": false, "audio": false});
        let text = "  Duration: 00:00:04.50, start: 0.000000, bitrate: 1 kb/s\n    Stream #0:0: Video: vp9 (Profile 0), yuv420p(tv), 1920x1080, SAR 1:1 DAR 16:9, 60 fps, 60 tbr, 1k tbn\n      Metadata:\n        alpha_mode      : 1\n    Stream #0:1: Audio: opus, 48000 Hz\n";
        probe_text(text, &mut info);
        assert_eq!(info["duration"], json!(4.5));
        assert_eq!(info["codec"], "vp9");
        assert_eq!(info["width"], 1920);
        assert_eq!(info["fps"], json!(60.0));
        assert_eq!(info["alpha"], true);
        assert_eq!(info["audio"], true);
        assert_eq!(parse_colour("#abc"), Some([0xaa, 0xbb, 0xcc]));
        assert_eq!(parse_colour("zz"), None);
        assert!(tint_filter([255, 0, 0], 1.6).contains("rr=0.34016:rg=1.14432"));
    }
}
