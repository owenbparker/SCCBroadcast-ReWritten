//! The Windows release build gives SCCBroadcastEngine.exe its icon (and
//! version info), as the Python app's PyInstaller build did: only when
//! SCCBE_ICON names the .ico (the release workflow sets it, with the Windows
//! SDK's resource compiler at hand). Other builds (tests, the Linux
//! type-check of the Windows code) skip it.

fn main() {
    println!("cargo:rerun-if-env-changed=SCCBE_ICON");
    println!("cargo:rerun-if-env-changed=SCCBE_VERSION");
    let Ok(icon) = std::env::var("SCCBE_ICON") else { return };
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") || icon.is_empty() {
        return;
    }
    println!("cargo:rerun-if-changed={}", icon);
    let version = std::env::var("SCCBE_VERSION").unwrap_or_default();
    let mut res = winresource::WindowsResource::new();
    // (ordinal 1: the window takes it too, see gui.rs)
    res.set_icon_with_id(&icon, "1");
    res.set("ProductName", "SCC Broadcast Engine");
    res.set("FileDescription", "SCC Broadcast Engine");
    res.set("CompanyName", "St. Clair Saints");
    if !version.is_empty() {
        res.set("ProductVersion", version.trim_start_matches('v'));
    }
    res.compile().expect("the Windows resources (icon) didn't compile");
}
