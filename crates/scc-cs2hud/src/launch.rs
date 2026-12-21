//! Starting CS2 ready for the HUD: through Steam (`steam.exe -applaunch 730
//! <options>`), else cs2.exe itself, with `-netconport` (the app's console
//! link) and `+exec scc_observer` (CS2's HUD hidden from the first frame).

use std::path::Path;
use std::process::Command;

/// The launch options: the console port, the observer cfg, then the
/// observer's own options from the settings (e.g. `-novid -fullscreen`).
pub fn options(netcon_port: u16, extra: &str, hlae: bool) -> Vec<String> {
    let mut a = vec!["-netconport".to_string(), netcon_port.to_string()];
    if hlae {
        a.push("-insecure".into());
    }
    for x in extra.split_whitespace() {
        if !a.iter().any(|y| y == x) {
            a.push(x.to_string());
        }
    }
    a.push("+exec".into());
    a.push(crate::cfgfiles::OBSERVER_CFG.into());
    a
}

/// Is CS2 running on this PC?
pub fn running() -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let out = Command::new("tasklist").args(["/FI", "IMAGENAME eq cs2.exe", "/NH", "/FO", "CSV"]).creation_flags(0x0800_0000).output();
        if let Ok(o) = out {
            return String::from_utf8_lossy(&o.stdout).to_lowercase().contains("\"cs2.exe\"");
        }
        false
    }
    #[cfg(not(windows))]
    {
        Command::new("pgrep").args(["-x", "cs2"]).output().map(|o| o.status.success()).unwrap_or(false)
    }
}

/// Starts CS2. Says how it was started.
pub fn launch(steam_exe: Option<&Path>, cs2_exe: Option<&Path>, args: &[String]) -> Result<String, String> {
    if let Some(steam) = steam_exe.filter(|p| p.is_file()) {
        let mut c = Command::new(steam);
        c.arg("-applaunch").arg(crate::steam::CS2_APP_ID).args(args);
        if c.spawn().is_ok() {
            return Ok(format!("Starting CS2 through Steam with {}", args.join(" ")));
        }
    }
    if let Some(exe) = cs2_exe.filter(|p| p.is_file()) {
        let mut c = Command::new(exe);
        c.arg("-steam").args(args);
        if let Some(dir) = exe.parent() {
            c.current_dir(dir);
        }
        return c.spawn().map(|_| format!("Starting cs2.exe with {}", args.join(" "))).map_err(|e| format!("Couldn't start cs2.exe: {}", e));
    }
    Err("CS2 wasn't found on this PC: set its folder under Setup (the one holding the game folder)".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_options() {
        assert_eq!(options(2121, "-novid  -netconport", false), ["-netconport", "2121", "-novid", "+exec", "scc_observer"]);
        assert_eq!(options(2121, "", true), ["-netconport", "2121", "-insecure", "+exec", "scc_observer"]);
        assert!(launch(None, None, &[]).is_err());
    }
}
