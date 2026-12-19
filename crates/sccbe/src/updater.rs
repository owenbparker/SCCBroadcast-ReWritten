//! Port of sccbe/updater.py: self-update from GitHub releases of THIS
//! repository (owenbparker/SCCBroadcast-ReWritten, v3.0.N: never confused
//! with the Python app's v2.x releases).
//!
//! On launch the app asks GitHub for the latest release. If it's newer than
//! the running copy, Settings > Updates offers it. Installing downloads the
//! release zip (checking its SHA-256 when GitHub gives one), unpacks it next
//! to the app, then hands over to a small script that waits for the app to
//! close, keeps the running version in `_previous` (for "Go back"), copies
//! the new files in (leaving `data/` alone) and starts the new version.
//!
//! Channels: Stable = normal releases (`releases/latest`, from the default
//! branch); Nightly = the newest build, pre-releases (test builds from other
//! branches) included. `test-channel.txt` next to the app picks Nightly.
//! Updating and going back wait while a part says a match is on.

use crate::log::log;
use parking_lot::Mutex;
use scc_core::pyjson;
use serde_json::{json, Value};
use sha2::Digest;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const REPO: &str = "owenbparker/SCCBroadcast-ReWritten";
pub const ASSET_NAME: &str = "SCCBroadcastEngine-windows.zip";
pub const EXE_NAME: &str = "SCCBroadcastEngine.exe";
pub const PREVIOUS_MARK: &str = "scc-previous-version.txt";
pub const CHANNELS: [&str; 2] = ["stable", "nightly"];

pub fn latest_url() -> String {
    format!("https://api.github.com/repos/{}/releases/latest", REPO)
}
pub fn releases_url() -> String {
    format!("https://api.github.com/repos/{}/releases", REPO)
}

/// `parse_version`: "v1.0.12" -> [1, 0, 12]; anything unnumbered (a dev build) -> [0].
pub fn parse_version(text: &str) -> Vec<u64> {
    let starts = {
        let t = text.strip_prefix('v').unwrap_or(text);
        t.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
    };
    let nums: Vec<u64> = text
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<u64>().unwrap_or(u64::MAX))
        .collect();
    if nums.is_empty() || !starts {
        vec![0]
    } else {
        nums
    }
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    parse_version(latest) > parse_version(current)
}

/// Where the updater keeps things (next to the app).
#[derive(Clone)]
pub struct Paths {
    pub app_dir: PathBuf,
    pub update_dir: PathBuf,
    pub previous_dir: PathBuf,
    pub test_channel_file: PathBuf,
}

impl Paths {
    pub fn for_app(app_dir: &Path) -> Paths {
        Paths {
            app_dir: app_dir.to_path_buf(),
            update_dir: app_dir.join("_update"),
            previous_dir: app_dir.join("_previous"),
            test_channel_file: app_dir.join("test-channel.txt"),
        }
    }
}

/// GET url as JSON (GitHub's API). Tests put their own in.
pub type Getter = Arc<dyn Fn(&str) -> Result<Value, crate::net::Error> + Send + Sync>;
pub type Busy = Arc<dyn Fn() -> Result<Option<String>, String> + Send + Sync>;

pub struct State {
    pub current: String,
    pub latest: Option<String>,
    pub notes: String,
    pub asset: Option<Value>,
    pub latest_channel: Option<String>,
    pub current_nightly: Option<bool>,
    pub status: &'static str,
    pub check_error: Option<String>,
    pub progress: i64,
    pub error: Option<String>,
    pub can_install: bool,
    pub work_dir: PathBuf,
}

pub struct Updater {
    pub paths: Paths,
    pub st: Mutex<State>,
    get: Mutex<Getter>,
    busy: Mutex<Option<Busy>>,
    on_exit: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    install_lock: Mutex<()>,
}

fn default_get(current: String) -> Getter {
    Arc::new(move |url: &str| {
        let ua = format!("SCC-Broadcast-Engine/{}", current);
        let r = crate::net::open(
            crate::net::web(),
            "GET",
            url,
            crate::net::Send::None,
            &[("Accept", "application/vnd.github+json"), ("User-Agent", &ua)],
            10.0,
        )?;
        crate::net::json_of(&r.bytes(16 << 20)?)
    })
}

impl Updater {
    pub fn new(paths: Paths) -> Updater {
        let current = crate::version::VERSION.to_string();
        Updater {
            st: Mutex::new(State {
                current: current.clone(),
                latest: None,
                notes: String::new(),
                asset: None,
                latest_channel: None,
                current_nightly: None,
                status: "idle",
                check_error: None,
                progress: 0,
                error: None,
                // Only the packaged app can replace itself.
                can_install: crate::config::frozen() && cfg!(windows),
                work_dir: paths.update_dir.clone(),
            }),
            paths,
            get: Mutex::new(default_get(current)),
            busy: Mutex::new(None),
            on_exit: Mutex::new(None),
            install_lock: Mutex::new(()),
        }
    }

    pub fn set_getter(&self, g: Getter) {
        *self.get.lock() = g;
    }
    /// Says why now is a bad time to restart (a match on), or None.
    pub fn set_busy(&self, b: Busy) {
        *self.busy.lock() = Some(b);
    }
    /// Closes the app for the restart (the window sets it).
    pub fn set_on_exit(&self, f: Arc<dyn Fn() + Send + Sync>) {
        *self.on_exit.lock() = Some(f);
    }
    fn exit(&self) {
        let f = self.on_exit.lock().clone();
        match f {
            Some(f) => f(),
            None => std::process::exit(0),
        }
    }

    // --- the channel -------------------------------------------------------

    /// The version kept by the last update (what "Go back" restores), or None.
    pub fn previous_version(&self) -> Option<String> {
        let v = std::fs::read_to_string(self.paths.previous_dir.join(PREVIOUS_MARK)).ok()?.trim().to_string();
        if !v.is_empty() && self.paths.previous_dir.join("_internal").is_dir() {
            Some(v)
        } else {
            None
        }
    }

    pub fn test_channel(&self) -> bool {
        self.paths.test_channel_file.is_file()
    }

    pub fn channel(&self) -> &'static str {
        if self.test_channel() {
            "nightly"
        } else {
            "stable"
        }
    }

    /// Pick the update channel (kept next to the app, so it survives updates).
    pub fn write_channel(&self, name: &str) -> Result<(), String> {
        if !CHANNELS.contains(&name) {
            return Err(format!("No update channel called {}: pick stable or nightly", pyjson_repr(name)));
        }
        if name == "nightly" {
            std::fs::write(
                &self.paths.test_channel_file,
                "Nightly: this PC updates to the newest build, test builds included. Delete this file (or pick Stable in Settings > Updates) for normal releases only.\n",
            )
            .map_err(|e| crate::net::py_oserror(&e))?;
        } else if self.paths.test_channel_file.is_file() {
            std::fs::remove_file(&self.paths.test_channel_file).map_err(|e| crate::net::py_oserror(&e))?;
        }
        log(format!("Update channel: {}", name), "info");
        Ok(())
    }

    pub fn set_channel(&self, name: &str) -> Result<(), String> {
        self.write_channel(name)?;
        {
            let mut s = self.st.lock();
            s.latest = None;
            s.asset = None;
            s.notes.clear();
            s.latest_channel = None;
        }
        self.check();
        Ok(())
    }

    fn busy_now(&self) -> Option<String> {
        let b = self.busy.lock().clone();
        match b.map(|f| f()) {
            None | Some(Ok(None)) => None,
            Some(Ok(Some(s))) => Some(s).filter(|s| !s.is_empty()),
            Some(Err(e)) => {
                log(format!("Couldn't tell whether a match is on: {}", e), "warn");
                None
            }
        }
    }

    fn switch_of(&self, s: &State) -> bool {
        match (&s.latest, &s.asset) {
            (Some(latest), Some(_)) => {
                self.channel() == "stable"
                    && s.latest_channel.as_deref() == Some("stable")
                    && s.current_nightly == Some(true)
                    && *latest != s.current
                    && !is_newer(latest, &s.current)
            }
            _ => false,
        }
    }

    fn available_of(&self, s: &State) -> bool {
        let (Some(latest), Some(_)) = (&s.latest, &s.asset) else { return false };
        if let Some(lc) = &s.latest_channel {
            if lc != self.channel() {
                return false; // (found on the other channel)
            }
        }
        is_newer(latest, &s.current) || self.switch_of(s)
    }

    pub fn available(&self) -> bool {
        let s = self.st.lock();
        self.available_of(&s)
    }

    pub fn info(&self) -> Value {
        let previous = self.previous_version();
        let busy = self.busy_now();
        let s = self.st.lock();
        json!({"current": s.current, "latest": s.latest, "notes": s.notes,
               "available": self.available_of(&s), "switch": self.switch_of(&s),
               "can_install": s.can_install, "status": s.status,
               "progress": s.progress, "error": s.error, "check_error": s.check_error,
               "previous": previous.filter(|p| *p != s.current),
               "channel": self.channel(), "current_nightly": s.current_nightly, "busy": busy})
    }

    // --- checking ------------------------------------------------------------

    pub fn check_in_background(self: &Arc<Self>) {
        if std::env::var_os("SCC_NO_UPDATE_CHECK").is_some() {
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || me.check());
    }

    pub fn check(&self) {
        let current = {
            let mut s = self.st.lock();
            s.status = "checking";
            s.error = None;
            s.check_error = None;
            s.current.clone()
        };
        let which = self.channel();
        let get = self.get.lock().clone();
        let url = if which == "stable" { latest_url() } else { format!("{}?per_page=1", releases_url()) };
        let mut release = match get(&url) {
            Ok(r) => r,
            Err(crate::net::Error::Http { code, .. }) => {
                let mut s = self.st.lock();
                s.status = "idle";
                if code == 404 {
                    drop(s);
                    log("No releases published on GitHub yet", "info");
                } else {
                    s.check_error = Some(format!("GitHub said {}", code));
                    drop(s);
                    log(format!("Couldn't check for updates (GitHub said {})", code), "warn");
                }
                return;
            }
            Err(e) => {
                let msg = e.to_string();
                let mut s = self.st.lock();
                s.status = "idle";
                s.check_error = Some(msg.clone());
                drop(s);
                log(format!("Couldn't check for updates ({})", msg), "warn");
                return;
            }
        };
        if let Value::Array(a) = &release {
            // (Nightly: the newest build, test or not)
            release = a.first().cloned().unwrap_or(json!({}));
        }
        let need_nightly = which == "stable" && self.st.lock().current_nightly.is_none() && parse_version(&current) != vec![0];
        if need_nightly {
            // (is the running version a test build? then Stable offers the latest release even
            // when its number is lower: test builds and releases count up together)
            match get(&format!("{}/tags/{}", releases_url(), current)) {
                Ok(mine) => self.st.lock().current_nightly = Some(mine.get("prerelease").map(pyjson::truthy).unwrap_or(false)),
                Err(crate::net::Error::Http { code: 404, .. }) => self.st.lock().current_nightly = Some(false),
                Err(_) => {}
            }
        }
        let available = {
            let mut s = self.st.lock();
            s.latest = release.get("tag_name").and_then(Value::as_str).map(str::to_string);
            s.latest_channel = Some(which.to_string());
            s.notes = release.get("body").filter(|v| pyjson::truthy(v)).map(pyjson::py_str).unwrap_or_default().trim().to_string();
            s.asset = release
                .get("assets")
                .and_then(Value::as_array)
                .and_then(|a| a.iter().find(|x| x.get("name").and_then(Value::as_str) == Some(ASSET_NAME)).cloned());
            s.status = "idle";
            self.available_of(&s)
        };
        let s = self.st.lock();
        let msg = if available {
            format!("Update available: {} (you have {})", s.latest.clone().unwrap_or_default(), s.current)
        } else {
            format!("SCC Broadcast Engine {} is up to date", s.current)
        };
        drop(s);
        log(msg, "info");
    }

    // --- installing ------------------------------------------------------------

    pub fn install_in_background(self: &Arc<Self>) -> Result<(), String> {
        if !self.st.lock().can_install {
            return Err("Updates can only be installed in the desktop app".into());
        }
        if !self.available() {
            return Err("No update available".into());
        }
        if let Some(b) = self.busy_now() {
            return Err(format!("{}. Update once it's over (updating restarts the app).", b));
        }
        {
            let _g = self.install_lock.lock();
            let mut s = self.st.lock();
            if s.status == "downloading" || s.status == "installing" {
                return Ok(());
            }
            s.status = "downloading";
            s.progress = 0;
            s.error = None;
        }
        let me = self.clone();
        std::thread::spawn(move || me.install());
        Ok(())
    }

    fn install(&self) {
        let r = (|| -> Result<(), String> {
            let zip_path = self.download()?;
            self.st.lock().status = "installing";
            let new_dir = self.unpack(&zip_path)?;
            let script = self.write_script(&new_dir).map_err(|e| crate::net::py_oserror(&e))?;
            log(format!("Installing {} - SCC Broadcast Engine will restart", self.st.lock().latest.clone().unwrap_or_default()), "info");
            run_script(&script)?;
            Ok(())
        })();
        match r {
            Ok(()) => self.exit(),
            Err(e) => {
                let mut s = self.st.lock();
                s.status = "error";
                s.error = Some(e.clone());
                drop(s);
                log(format!("Update failed: {}", e), "error");
            }
        }
    }

    fn download(&self) -> Result<PathBuf, String> {
        // A fresh folder per attempt: a previous update's files can still be in use.
        let ud = &self.paths.update_dir;
        std::fs::create_dir_all(ud).map_err(|e| format!("OSError: {}", crate::net::py_oserror(&e)))?;
        if let Ok(rd) = std::fs::read_dir(ud) {
            for e in rd.flatten() {
                let _ = std::fs::remove_dir_all(e.path());
                let _ = std::fs::remove_file(e.path());
            }
        }
        let (latest, asset, current) = {
            let s = self.st.lock();
            (s.latest.clone().unwrap_or_default(), s.asset.clone().unwrap_or(json!({})), s.current.clone())
        };
        let work = ud.join(format!("{}-{}", latest, scc_core::util::now() as i64));
        std::fs::create_dir_all(&work).map_err(|e| crate::net::py_oserror(&e))?;
        self.st.lock().work_dir = work.clone();
        let path = work.join(ASSET_NAME);
        let total = asset.get("size").and_then(Value::as_u64).unwrap_or(0);
        let url = asset.get("browser_download_url").and_then(Value::as_str).unwrap_or("").to_string();
        let ua = format!("SCC-Broadcast-Engine/{}", current);
        let reply = crate::net::open(crate::net::web(), "GET", &url, crate::net::Send::None, &[("User-Agent", &ua)], 600.0)
            .map_err(|e| format!("URLError: {}", e))?;
        let mut reader = reply.body.into_reader();
        let mut f = std::fs::File::create(&path).map_err(|e| crate::net::py_oserror(&e))?;
        let mut digest = sha2::Sha256::new();
        let mut done = 0u64;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = reader.read(&mut buf).map_err(|e| crate::net::py_oserror(&e))?;
            if n == 0 {
                break;
            }
            std::io::Write::write_all(&mut f, &buf[..n]).map_err(|e| crate::net::py_oserror(&e))?;
            digest.update(&buf[..n]);
            done += n as u64;
            if let Some(pct) = (done * 100).checked_div(total) {
                self.st.lock().progress = pct.min(99) as i64;
            }
        }
        let expected = asset.get("digest").and_then(Value::as_str).unwrap_or("");
        let expected = expected.strip_prefix("sha256:").unwrap_or(expected);
        let got: String = digest.finalize().iter().map(|b| format!("{:02x}", b)).collect();
        if !expected.is_empty() && got != expected {
            return Err("ValueError: Download didn't match GitHub's checksum; try again".into());
        }
        self.st.lock().progress = 100;
        Ok(path)
    }

    fn unpack(&self, zip_path: &Path) -> Result<PathBuf, String> {
        let new_dir = self.st.lock().work_dir.join("new");
        let f = std::fs::File::open(zip_path).map_err(|e| crate::net::py_oserror(&e))?;
        let mut z = zip::ZipArchive::new(f).map_err(|e| format!("BadZipFile: {}", e))?;
        for i in 0..z.len() {
            let entry = z.by_index(i).map_err(|e| e.to_string())?;
            // refuse paths that climb out of the folder
            if entry.enclosed_name().is_none() {
                return Err(format!("ValueError: Unexpected file in update: {}", entry.name()));
            }
        }
        z.extract(&new_dir).map_err(|e| e.to_string())?;
        if !new_dir.join(EXE_NAME).is_file() {
            return Err(format!("ValueError: The update doesn't contain {}", EXE_NAME));
        }
        Ok(new_dir)
    }

    /// The script that waits for this app to close, keeps it in `_previous`,
    /// copies the new version in and starts it.
    pub fn write_script(&self, new_dir: &Path) -> std::io::Result<PathBuf> {
        let app_dir = self.paths.app_dir.display().to_string();
        let prev = self.paths.previous_dir.display().to_string();
        let new = new_dir.display().to_string();
        let (work, current) = {
            let s = self.st.lock();
            (s.work_dir.clone(), s.current.clone())
        };
        let script = work.join("apply-update.bat");
        let mut names: Vec<String> = match std::fs::read_dir(new_dir) {
            Ok(rd) => rd.flatten().filter(|e| e.path().is_file()).map(|e| e.file_name().to_string_lossy().into_owned()).collect(),
            Err(_) => vec![],
        };
        names.sort();
        let keep: String = names.iter().map(|n| format!("copy /y \"{app_dir}\\{n}\" \"{prev}\\{n}\" >nul\n")).collect();
        let pid = std::process::id();
        let text = format!(
            "@echo off\r\n\
rem SCC Broadcast Engine updater: waits for the app to close, copies in the\r\n\
rem new version (the data folder is left alone), then restarts it.\r\n\
:wait\r\n\
tasklist /FI \"PID eq {pid}\" 2>nul | find \"{pid}\" >nul && (ping -n 2 127.0.0.1 >nul & goto wait)\r\n\
rem Keep the running version, so the app can go back to it (\"Go back to ...\")\r\n\
if exist \"{prev}\" rmdir /s /q \"{prev}\"\r\n\
robocopy \"{app_dir}\\_internal\" \"{prev}\\_internal\" /MIR /R:3 /W:1 /NFL /NDL /NJH /NJS /NP >nul\r\n\
{keep}echo {current}> \"{prev}\\{PREVIOUS_MARK}\"\r\n\
robocopy \"{new}\\_internal\" \"{app_dir}\\_internal\" /MIR /R:3 /W:1 /NFL /NDL /NJH /NJS /NP >nul\r\n\
robocopy \"{new}\" \"{app_dir}\" /XD _internal data _update /R:3 /W:1 /NFL /NDL /NJH /NJS /NP >nul\r\n\
start \"\" \"{app_dir}\\{EXE_NAME}\"\r\n",
            keep = keep.replace('\n', "\r\n")
        );
        std::fs::create_dir_all(&work)?;
        std::fs::write(&script, text)?;
        Ok(script)
    }

    // --- going back --------------------------------------------------------------

    /// Put back the version the last update replaced (kept in `_previous`)
    /// and restart into it.
    pub fn rollback_in_background(self: &Arc<Self>) -> Result<(), String> {
        if !self.st.lock().can_install {
            return Err("Going back only works in the desktop app".into());
        }
        let previous = self.previous_version();
        let current = self.st.lock().current.clone();
        let Some(previous) = previous.filter(|p| *p != current) else {
            return Err("There's no earlier version kept to go back to".into());
        };
        if let Some(b) = self.busy_now() {
            return Err(format!("{}. Go back once it's over (it restarts the app).", b));
        }
        {
            let _g = self.install_lock.lock();
            let mut s = self.st.lock();
            if s.status == "downloading" || s.status == "installing" {
                return Ok(());
            }
            s.status = "installing";
            s.error = None;
        }
        let r = (|| -> Result<(), String> {
            std::fs::create_dir_all(&self.paths.update_dir).map_err(|e| crate::net::py_oserror(&e))?;
            let work = self.paths.update_dir.join(format!("go-back-{}", scc_core::util::now() as i64));
            std::fs::create_dir_all(&work).map_err(|e| crate::net::py_oserror(&e))?;
            self.st.lock().work_dir = work;
            let script = self.write_rollback_script().map_err(|e| crate::net::py_oserror(&e))?;
            log(format!("Going back to {} - the app will restart", previous), "info");
            run_script(&script)
        })();
        if let Err(e) = r {
            let mut s = self.st.lock();
            s.status = "error";
            s.error = Some(e.clone());
            drop(s);
            log(format!("Going back failed: {}", e), "error");
            return Err(e);
        }
        let me = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            me.exit();
        });
        Ok(())
    }

    pub fn write_rollback_script(&self) -> std::io::Result<PathBuf> {
        let app_dir = self.paths.app_dir.display().to_string();
        let prev = self.paths.previous_dir.display().to_string();
        let work = self.st.lock().work_dir.clone();
        let script = work.join("go-back.bat");
        let pid = std::process::id();
        let text = format!(
            "@echo off\r\n\
rem Goes back to the version the last update replaced: waits for the app to\r\n\
rem close, copies the kept version in (settings and data are left alone),\r\n\
rem then restarts it.\r\n\
:wait\r\n\
tasklist /FI \"PID eq {pid}\" 2>nul | find \"{pid}\" >nul && (ping -n 2 127.0.0.1 >nul & goto wait)\r\n\
robocopy \"{prev}\\_internal\" \"{app_dir}\\_internal\" /MIR /R:3 /W:1 /NFL /NDL /NJH /NJS /NP >nul\r\n\
robocopy \"{prev}\" \"{app_dir}\" /XD _internal /XF {PREVIOUS_MARK} /R:3 /W:1 /NFL /NDL /NJH /NJS /NP >nul\r\n\
start \"\" \"{app_dir}\\{EXE_NAME}\"\r\n"
        );
        std::fs::create_dir_all(&work)?;
        std::fs::write(&script, text)?;
        Ok(script)
    }

    /// Remove the previous update's download once the new version is
    /// running (after 30 s: the script that installed us may still be finishing).
    pub fn clean_up_old_update(&self) {
        let ud = self.paths.update_dir.clone();
        if crate::config::frozen() && ud.is_dir() {
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(30));
                let _ = std::fs::remove_dir_all(&ud);
            });
        }
    }
}

fn pyjson_repr(s: &str) -> String {
    if s.contains('\'') && !s.contains('"') {
        format!("\"{}\"", s)
    } else {
        format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

/// Runs the script hidden, in its own process group so it outlives the app.
fn run_script(script: &Path) -> Result<(), String> {
    let mut cmd = std::process::Command::new("cmd");
    cmd.arg("/c").arg(script);
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        cmd.current_dir(d);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000 | 0x0000_0200);
    }
    cmd.spawn().map(|_| ()).map_err(|e| format!("OSError: {}", crate::net::py_oserror(&e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn fresh() -> (tempfile::TempDir, Arc<Updater>) {
        let d = tempfile::tempdir().unwrap();
        let u = Arc::new(Updater::new(Paths::for_app(d.path())));
        (d, u)
    }

    fn keep(u: &Updater, version: &str) {
        std::fs::create_dir_all(u.paths.previous_dir.join("_internal")).unwrap();
        std::fs::write(u.paths.previous_dir.join(PREVIOUS_MARK), version).unwrap();
    }

    fn replies(u: &Updater, answers: Vec<(&'static str, Result<&'static str, u16>)>) -> Arc<Mutex<Vec<String>>> {
        let seen = Arc::new(Mutex::new(vec![]));
        let s2 = seen.clone();
        let map: Vec<(String, Result<String, u16>)> = answers.into_iter().map(|(k, v)| (k.to_string(), v.map(str::to_string))).collect();
        u.set_getter(Arc::new(move |url: &str| {
            s2.lock().push(url.to_string());
            for (suffix, a) in &map {
                if url.ends_with(suffix.as_str()) {
                    return match a {
                        Ok(t) => Ok(pyjson::loads(t).unwrap()),
                        Err(code) => Err(crate::net::Error::Http { code: *code, body: vec![] }),
                    };
                }
            }
            panic!("{}", url)
        }));
        seen
    }

    const ZIP: &str = r#"[{"name": "SCCBroadcastEngine-windows.zip", "browser_download_url": "x"}]"#;

    #[test]
    fn versions() {
        assert_eq!(parse_version("v1.0.12"), vec![1, 0, 12]);
        assert_eq!(parse_version("dev"), vec![0]);
        assert!(is_newer("v3.0.10", "v3.0.9"));
        assert!(!is_newer("v2.0.99", "v3.0.1"));
        assert!(is_newer("v3.0.1", "dev"));
    }

    #[test]
    fn no_previous_version_at_first() {
        let (_d, u) = fresh();
        assert!(u.info()["previous"].is_null());
        assert_eq!(u.info()["channel"], "stable");
    }

    #[test]
    fn previous_version_offered() {
        let (_d, u) = fresh();
        keep(&u, "v1.0.80");
        u.st.lock().current = "v1.0.91".into();
        assert_eq!(u.info()["previous"], "v1.0.80");
        u.st.lock().current = "v1.0.80".into();
        assert!(u.info()["previous"].is_null());
    }

    #[test]
    fn update_script_keeps_the_running_version() {
        let (d, u) = fresh();
        let new = d.path().join("new");
        std::fs::create_dir_all(new.join("_internal")).unwrap();
        std::fs::write(new.join(EXE_NAME), "").unwrap();
        {
            let mut s = u.st.lock();
            s.current = "v1.0.90".into();
            s.work_dir = d.path().to_path_buf();
        }
        let text = std::fs::read_to_string(u.write_script(&new).unwrap()).unwrap();
        let keep = text.find("rmdir").unwrap();
        let newcopy = text.find(&format!("robocopy \"{}", new.display())).unwrap();
        assert!(keep < newcopy);
        assert!(text[keep..newcopy].contains(EXE_NAME));
        assert!(text.contains("echo v1.0.90>"));
    }

    #[test]
    fn go_back_script() {
        let (d, u) = fresh();
        keep(&u, "v1.0.80");
        u.st.lock().work_dir = d.path().to_path_buf();
        let text = std::fs::read_to_string(u.write_rollback_script().unwrap()).unwrap();
        assert!(text.contains(&format!("{}\\_internal", u.paths.previous_dir.display())));
        assert!(text.contains(EXE_NAME));
    }

    #[test]
    fn busy_blocks_install_and_go_back() {
        let (_d, u) = fresh();
        keep(&u, "v1.0.80");
        {
            let mut s = u.st.lock();
            s.current = "v1.0.90".into();
            s.latest = Some("v1.0.91".into());
            s.asset = Some(json!({"name": "x"}));
            s.can_install = true;
        }
        u.set_busy(Arc::new(|| Ok(Some("A match is being read off the screen".into()))));
        assert!(u.install_in_background().unwrap_err().contains("match"));
        assert!(u.rollback_in_background().unwrap_err().contains("match"));
        assert_eq!(u.info()["busy"], "A match is being read off the screen");
    }

    #[test]
    fn broken_busy_check_does_not_block() {
        let (_d, u) = fresh();
        u.set_busy(Arc::new(|| Err("ZeroDivisionError".into())));
        assert!(u.info()["busy"].is_null());
    }

    #[test]
    fn test_channel_reads_the_newest_build() {
        let (_d, u) = fresh();
        std::fs::write(&u.paths.test_channel_file, "").unwrap();
        assert_eq!(u.info()["channel"], "nightly");
        let seen = replies(&u, vec![("/releases?per_page=1", Ok(r#"[{"tag_name": "v1.0.95", "body": "test", "assets": []}]"#))]);
        u.check();
        assert!(seen.lock()[0].ends_with("/releases?per_page=1"));
        assert!(seen.lock()[0].contains("owenbparker/SCCBroadcast-ReWritten"));
        assert_eq!(u.st.lock().latest.as_deref(), Some("v1.0.95"));
    }

    #[test]
    fn channel_switch_writes_and_removes_the_file() {
        let (_d, u) = fresh();
        assert_eq!(u.channel(), "stable");
        u.write_channel("nightly").unwrap();
        assert!(u.paths.test_channel_file.is_file());
        assert_eq!(u.channel(), "nightly");
        u.write_channel("stable").unwrap();
        assert!(!u.paths.test_channel_file.is_file());
        assert_eq!(u.write_channel("beta").unwrap_err(), "No update channel called 'beta': pick stable or nightly");
    }

    #[test]
    fn stable_on_a_test_build_offers_the_latest_release() {
        let (_d, u) = fresh();
        u.st.lock().current = "v2.0.45".into();
        let latest: &'static str = Box::leak(format!(r#"{{"tag_name": "v2.0.38", "body": "", "assets": {}}}"#, ZIP).into_boxed_str());
        replies(&u, vec![("/releases/latest", Ok(latest)), ("/releases/tags/v2.0.45", Ok(r#"{"tag_name": "v2.0.45", "prerelease": true}"#))]);
        u.check();
        let info = u.info();
        assert_eq!(info["channel"], "stable");
        assert_eq!(info["current_nightly"], true);
        assert_eq!(info["switch"], true);
        assert_eq!(info["available"], true);
    }

    #[test]
    fn stable_on_a_release_never_offers_an_older_one() {
        let (_d, u) = fresh();
        u.st.lock().current = "v2.0.40".into();
        let latest: &'static str = Box::leak(format!(r#"{{"tag_name": "v2.0.38", "body": "", "assets": {}}}"#, ZIP).into_boxed_str());
        replies(&u, vec![("/releases/latest", Ok(latest)), ("/releases/tags/v2.0.40", Ok(r#"{"tag_name": "v2.0.40", "prerelease": false}"#))]);
        u.check();
        assert_eq!(u.info()["available"], false);
        assert_eq!(u.info()["switch"], false);
    }

    #[test]
    fn nightly_offers_the_newest_build() {
        let (_d, u) = fresh();
        u.write_channel("nightly").unwrap();
        u.st.lock().current = "v2.0.38".into();
        let nightly: &'static str =
            Box::leak(format!(r#"[{{"tag_name": "v2.0.45", "body": "", "prerelease": true, "assets": {}}}]"#, ZIP).into_boxed_str());
        replies(&u, vec![("/releases?per_page=1", Ok(nightly))]);
        u.check();
        assert_eq!(u.info()["available"], true);
        assert_eq!(u.info()["switch"], false);
    }

    #[test]
    fn switching_channel_forgets_the_other_channels_answer() {
        let (_d, u) = fresh();
        u.st.lock().current = "v2.0.38".into();
        let nightly: &'static str =
            Box::leak(format!(r#"[{{"tag_name": "v2.0.45", "body": "", "prerelease": true, "assets": {}}}]"#, ZIP).into_boxed_str());
        let latest: &'static str = Box::leak(format!(r#"{{"tag_name": "v2.0.38", "body": "", "assets": {}}}"#, ZIP).into_boxed_str());
        replies(
            &u,
            vec![("/releases?per_page=1", Ok(nightly)), ("/releases/latest", Ok(latest)), ("/releases/tags/v2.0.38", Ok(r#"{"tag_name": "v2.0.38", "prerelease": false}"#))],
        );
        u.set_channel("nightly").unwrap();
        assert_eq!(u.info()["available"], true);
        u.set_channel("stable").unwrap();
        assert_eq!(u.info()["available"], false);
        assert_eq!(u.st.lock().latest.as_deref(), Some("v2.0.38"));
        let _ = HashMap::<u8, u8>::new();
    }
}
