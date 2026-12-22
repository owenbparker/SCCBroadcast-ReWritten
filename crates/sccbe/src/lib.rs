//! SCC Broadcast Engine (Rust): the app. Port of the Python `sccbe/`
//! package; the binary (main.rs) is SCCBroadcastEngine.py.

pub mod app;
pub mod backup;
pub mod child;
pub mod companion;
pub mod config;
pub mod eyedrop;
pub mod gui;
pub mod log;
pub mod migrate;
pub mod net;
pub mod network;
pub mod parts;
pub mod perfmon;
pub mod registry;
pub mod ros;
pub mod rosnet;
pub mod teams;
pub mod updater;
pub mod version;
pub mod smoke;
pub mod winframe;

use std::path::PathBuf;
use std::sync::Arc;

/// The command line (gui.py's argparse).
#[derive(Debug, Default, PartialEq)]
pub struct Args {
    pub port: Option<u16>,
    pub debug: bool,
    pub no_window: bool,
    pub smoke_test: bool,
    pub part: Option<String>,
    /// `--overlay-test DIR`: the build's check of the HUD window (see
    /// [`gui::overlay_self_test`]); writes DIR/overlay-test.txt.
    pub overlay_test: Option<String>,
}

pub fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut a = Args::default();
    let mut i = 0;
    while i < argv.len() {
        let (name, inline) = match argv[i].split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n.to_string(), Some(v.to_string())),
            _ => (argv[i].clone(), None),
        };
        let mut value = || -> Result<String, String> {
            if let Some(v) = &inline {
                return Ok(v.clone());
            }
            i += 1;
            argv.get(i).cloned().ok_or_else(|| format!("argument {}: expected one argument", name))
        };
        match name.as_str() {
            "--port" => {
                let v = value()?;
                a.port = Some(v.parse().map_err(|_| format!("argument --port: invalid int value: '{}'", v))?);
            }
            "--part" => a.part = Some(value()?),
            "--debug" => a.debug = true,
            "--no-window" => a.no_window = true,
            "--smoke-test" => a.smoke_test = true,
            "--overlay-test" => a.overlay_test = Some(value()?),
            "-h" | "--help" => {
                return Err(format!(
                    "usage: SCCBroadcastEngine [--port PORT] [--debug] [--no-window]\n\n{} desktop app",
                    gui::TITLE
                ))
            }
            other => return Err(format!("unrecognized arguments: {}", other)),
        }
        i += 1;
    }
    Ok(a)
}

/// Ctrl+C (or the process being asked to stop) ends a run without a window.
fn wait_for_ctrl_c() {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let tx = parking_lot::Mutex::new(Some(tx));
    let _ = ctrlc::set_handler(move || {
        if let Some(t) = tx.lock().take() {
            let _ = t.send(());
        }
    });
    let _ = rx.recv();
}

/// gui.py `main`: returns the exit code.
pub fn run(argv: Vec<String>) -> i32 {
    let args = match parse_args(&argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{}", e);
            return 2;
        }
    };
    if let Some(dir) = &args.overlay_test {
        let dir = std::path::PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&dir);
        let r = gui::overlay_self_test(&dir);
        let text = match &r {
            Ok(t) => format!("PASSED: {t}"),
            Err(e) => format!("FAILED: {e}"),
        };
        let _ = std::fs::write(dir.join("overlay-test.txt"), &text);
        println!("{text}");
        return if r.is_ok() { 0 } else { 1 };
    }
    if args.smoke_test {
        // Its own data folder, so the test leaves nothing in the download.
        let dir = std::env::temp_dir().join(format!("sccbe-smoke-{}", std::process::id()));
        std::env::set_var("SCCBE_DATA", &dir);
    }
    if std::env::var_os("SCCBE_DATA").map(|v| v.is_empty()).unwrap_or(true) {
        std::env::set_var("SCCBE_DATA", config::app_dir().join("data"));
    }
    let data = PathBuf::from(std::env::var_os("SCCBE_DATA").unwrap());
    let _ = std::fs::create_dir_all(&data);
    // Every crash is written down (the windowed app has no console), and a
    // broken settings file is never replaced without a word.
    scc_core::guard::record_panics(data.join("shell").join("crashes.txt"));
    scc_core::safefile::on_broken(|m| {
        log::log(m, "error");
        #[cfg(windows)]
        {
            let m = m.to_string();
            std::thread::spawn(move || gui::message_box(&m, gui::TITLE, true));
        }
    });
    if let Some(key) = &args.part {
        return child::run(key);
    }
    log::open_file(&data.join("shell"));
    let settings_path = data.join("shell").join("settings.json");
    if !args.smoke_test {
        let want = args.port.unwrap_or_else(|| config::Settings::open(&settings_path).key("http_port").as_u64().unwrap_or(8770) as u16);
        if !gui::already_running(want) {
            if version::VERSION != "dev" {
                // Before the parts start (and upgrade their files): a copy of the data as it was.
                if let Err(e) = backup::on_start(&data, version::VERSION) {
                    log::log(format!("Couldn't back up the data folder: {}", net::py_oserror(&e)), "error");
                }
            }
            // The old GFX Engine / HUDs' data (teams, workspaces, ...), before any part starts.
            migrate::run(&data, &[], false);
        }
    }
    let shell = app::Shell::new(config::Settings::open(&settings_path));
    set_builder_parts();
    let port = args.port.unwrap_or_else(|| shell.settings.key("http_port").as_u64().unwrap_or(8770) as u16);
    let mut own = true;
    if let Err(e) = app::start(&shell, Some(port)) {
        if gui::already_running(port) {
            own = false; // already open: just open another window onto it
        } else {
            gui::message_box(
                &format!("Couldn't start on port {}:\n{}\n\nAnother program may be using that port.", port, net::py_oserror(&e)),
                gui::TITLE,
                true,
            );
            return 1;
        }
    }

    if args.smoke_test {
        let ok = smoke::run(&shell, port, &config::app_dir());
        shell.stop();
        let _ = std::fs::remove_dir_all(&data);
        return if ok { 0 } else { 1 };
    }

    let url = format!("http://127.0.0.1:{}/", port);
    if args.no_window || !gui::window_loop_available() {
        if !own {
            eprintln!("{} is already running at {}", gui::TITLE, url);
            return 0;
        }
        shell.start_parts();
        log::log(format!("Running without a window: {}  (Ctrl+C stops)", url), "info");
        wait_for_ctrl_c();
        shell.stop();
        return 0;
    }
    run_window(&shell, &args, &url, own);
    if own {
        shell.stop();
    }
    0
}

#[cfg(windows)]
fn run_window(shell: &Arc<app::Shell>, args: &Args, url: &str, own: bool) {
    let title = format!("{} {}", gui::TITLE, shell.updater.st.lock().current.clone());
    let sh = shell.clone();
    let r = gui::run_main(&title, url, args.debug, move || {
        if own {
            sh.updater.set_on_exit(Arc::new(gui::quit));
            sh.start_parts();
        }
    });
    if let Err(e) = r {
        // No WebView2 (very old Windows 10): use the browser.
        log::log(format!("Couldn't open the app window ({}); using the web browser instead", e), "warn");
        if own {
            shell.start_parts();
        }
        gui::open_browser(url);
        if own {
            gui::message_box(&format!("{} has opened in your web browser.\n\nIt keeps running until you close this box.", gui::TITLE), gui::TITLE, false);
        }
    }
}

#[cfg(not(windows))]
fn run_window(_shell: &Arc<app::Shell>, _args: &Args, _url: &str, _own: bool) {}

/// HUD Builder's game data lists the HUDs of the parts running here: each
/// part's real port and status (`sccbe.parts.BY_KEY`).
pub fn set_builder_parts() {
    scc_hudbuilder::hudedit::set_parts(Box::new(|key: &str| parts::by_key(key).map(|p| (p.port(), p.status().to_string()))));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn args() {
        assert_eq!(parse_args(&v(&["--part", "eafc"])).unwrap().part.as_deref(), Some("eafc"));
        let a = parse_args(&v(&["--no-window", "--port=9000", "--debug"])).unwrap();
        assert_eq!((a.no_window, a.port, a.debug), (true, Some(9000), true));
        assert!(parse_args(&v(&["--port", "x"])).is_err());
        assert!(parse_args(&v(&["--bogus"])).is_err());
    }
}
