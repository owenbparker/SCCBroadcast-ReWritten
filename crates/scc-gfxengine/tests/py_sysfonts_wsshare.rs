//! Port of apps/gfxengine/tests/test_sysfonts.py and test_wsshare.py.
//! (test_textink.py and test_whitelogo.py check web files and the HUD link's
//! sponsors: not this crate's Rust code. test_safefile.py is scc-core's
//! safefile, tested there; test_figimport.py is scc-gfximport's.)

mod common;

use common::root;
use parking_lot::Mutex;
use scc_gfxengine::engine::{Engine, Paths};
use scc_gfxengine::error::Error;
use scc_gfxengine::sysfonts::{self, SystemFonts};
use scc_gfxengine::wsshare;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

// --- test_sysfonts.py ------------------------------------------------------------

fn a_ttf() -> Option<PathBuf> {
    for d in sysfonts::font_dirs() {
        let mut files = scc_gfxengine::util::walk_files(&d, &|_| false);
        files.sort();
        if let Some(f) = files.into_iter().find(|f| {
            let l = f.to_string_lossy().to_lowercase();
            l.ends_with(".ttf") || l.ends_with(".otf")
        }) {
            return Some(f);
        }
    }
    None
}

fn font_setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let fonts_dir = tmp.path().join("Fonts");
    let lib = tmp.path().join("library");
    std::fs::create_dir_all(&fonts_dir).unwrap();
    std::fs::create_dir_all(&lib).unwrap();
    (tmp, fonts_dir, lib)
}

#[test]
fn installed_fonts_are_listed_by_every_name_and_served() {
    let Some(src) = a_ttf() else {
        eprintln!("no TrueType font on this machine to install");
        return;
    };
    let (_tmp, fonts_dir, lib) = font_setup();
    std::fs::copy(&src, fonts_dir.join("My Font.ttf")).unwrap();
    std::fs::write(fonts_dir.join("notes.txt"), "not a font").unwrap();
    let sf = SystemFonts::with_dirs(Some(lib.clone()), vec![fonts_dir.clone()]);
    let fonts = sf.fonts();
    assert_eq!(fonts.len(), 1, "{:?}", fonts);
    let f = &fonts[0];
    assert_eq!(f["system"], true);
    assert!(scc_gfxengine::py::truthy(&f["family"]) && scc_gfxengine::py::truthy(&f["postscript"]));
    assert!(f["aliases"].as_array().unwrap().contains(&f["postscript"]));
    assert!(f["local"].as_array().unwrap().contains(&f["postscript"]));
    let w = f["weight"].as_i64().unwrap();
    assert!((100..1000).step_by(100).any(|x| x == w), "{}", w);
    assert_eq!(f["path"], "sysfonts/0/My Font.ttf");
    assert_eq!(sf.file("sysfonts/0/My Font.ttf"), Some(fonts_dir.join("My Font.ttf")));
    // Only the listed files: not other names, numbers or paths out of the folder.
    for bad in ["sysfonts/0/other.ttf", "sysfonts/1/My Font.ttf", "sysfonts/../../etc/passwd", "sysfonts/x/My Font.ttf", "assets/My Font.ttf"] {
        assert!(sf.file(bad).is_none(), "{}", bad);
    }
    let names = sysfonts::known_names(&fonts);
    assert!(names.contains(&f["family"].as_str().unwrap().to_lowercase()));
    assert!(names.contains(&f["postscript"].as_str().unwrap().to_lowercase()));
    // Read once: the names are kept in the library, by size and time (a
    // changed name in the cache shows it isn't read again).
    let cache_path = lib.join(sysfonts::CACHE_FILE);
    assert!(cache_path.is_file());
    assert_eq!(*SystemFonts::with_dirs(Some(lib.clone()), vec![fonts_dir.clone()]).fonts(), *fonts);
    let text = std::fs::read_to_string(&cache_path).unwrap();
    let ps = f["postscript"].as_str().unwrap();
    std::fs::write(&cache_path, text.replace(ps, "FromTheCache-Bold")).unwrap();
    let again = SystemFonts::with_dirs(Some(lib), vec![fonts_dir]).fonts();
    assert_eq!(again[0]["postscript"], "FromTheCache-Bold");
}

#[test]
fn a_font_installed_later_is_found() {
    let Some(src) = a_ttf() else { return };
    let (_tmp, fonts_dir, lib) = font_setup();
    let sf = SystemFonts::with_dirs(Some(lib), vec![fonts_dir.clone()]);
    assert!(sf.fonts().is_empty());
    std::fs::copy(&src, fonts_dir.join("New.ttf")).unwrap();
    // (the folder's time changes when a font is installed)
    // (Windows can't open a folder as a file; its time changes by itself there)
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.write(true).custom_flags(0x0200_0000); // FILE_FLAG_BACKUP_SEMANTICS: a folder
    }
    if let Ok(f) = opts.open(&fonts_dir) {
    f.set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1)).set_accessed(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1))).ok();
    }
    assert_eq!(sf.fonts().len(), 1);
}

#[test]
fn broken_font_files_are_skipped() {
    let (_tmp, fonts_dir, lib) = font_setup();
    std::fs::write(fonts_dir.join("broken.ttf"), b"\x00\x01\x00\x00garbage").unwrap();
    assert!(SystemFonts::with_dirs(Some(lib), vec![fonts_dir]).fonts().is_empty());
}

// --- test_wsshare.py ---------------------------------------------------------------

/// The extras are one list for the process (Python's wsshare.EXTRAS): one test at a time.
static ONE: Mutex<()> = Mutex::new(());

struct Eng {
    e: Arc<Engine>,
    _tmp: tempfile::TempDir,
}

impl Drop for Eng {
    fn drop(&mut self) {
        self.e.stop();
    }
}

fn eng(name: &str) -> Eng {
    let tmp = tempfile::tempdir().unwrap();
    let e = Engine::new(Paths {
        settings: tmp.path().join("settings.json"),
        data_dir: tmp.path().to_path_buf(),
        workspaces_dir: tmp.path().join("workspaces"),
        starter: None,
        library_dir: tmp.path().join("library"),
        legacy_dir: Some(tmp.path().join("none")),
    })
    .unwrap();
    e.rename_workspace(&e.workspace_id(), &json!(name)).unwrap();
    Eng { e, _tmp: tmp }
}

fn png(c: [u8; 4]) -> Vec<u8> {
    let im = image::RgbaImage::from_pixel(4, 4, image::Rgba(c));
    let mut out = std::io::Cursor::new(vec![]);
    im.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn add(e: &Engine, name: &str, blob: &[u8]) -> Value {
    e.upload(name, blob, blob.len(), None, false, None).unwrap()
}

struct Sakura {
    a: Eng,
    wid: String,
    logo: String,
    font: String,
    team_logo: String,
}

/// PC A: the Sakura Fest workspace (open), with files, a font, a team, a tournament.
fn sakura() -> Sakura {
    let a = eng("Other show");
    let e = &a.e;
    let wid = e.create_workspace("Sakura Fest 2027", "empty", true).unwrap();
    let logo = add(e, "logo.png", &png([255, 0, 0, 255]))["assets"][0].as_str().unwrap().to_string();
    let font = add(e, "Anton-Regular.ttf", &std::fs::read(root().join("web").join("fonts").join("Anton-Regular.ttf")).unwrap())["assets"][0]
        .as_str()
        .unwrap()
        .to_string();
    let ps = e.cur().assets.fonts().into_iter().find(|x| x["path"] == json!(font)).unwrap()["postscript"].clone();
    let ws = e.ws();
    ws.add_comp(Some(json!({"name": "Caster card", "layers": [
        {"id": "l1", "type": "image", "src": logo, "x": 0, "y": 0, "w": 4, "h": 4},
        {"id": "l2", "type": "text", "text": "Hi", "font": ps, "x": 0, "y": 0, "w": 9, "h": 9}]})), None);
    ws.add_comp(Some(json!({"name": "Scorebug", "layers": []})), None);
    let team_logo = e.save_team_logo("Sakura Saints", "saints.png", &png([0, 255, 0, 255]), "VALORANT").unwrap();
    e.new_tournament("Spring cup", false).unwrap();
    e.set_workspace_picture(&wid, "cover.png", &png([0, 0, 255, 255])).unwrap();
    Sakura { a, wid, logo, font, team_logo }
}

fn import(e: &Engine, path: &Path) -> Value {
    let blob = std::fs::read(path).unwrap();
    e.import_workspace("x.sccws", &blob, blob.len()).unwrap()
}

fn zip_names(path: &Path) -> std::collections::HashSet<String> {
    zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap().file_names().map(String::from).collect()
}

fn path_of(e: &Engine, rel: &str) -> PathBuf {
    e.cur().assets.path_of(rel).unwrap()
}

#[test]
fn wsshare_round_trip_adds_a_new_workspace_and_changes_nothing_here() {
    let _one = ONE.lock();
    wsshare::clear_extras();
    let s = sakura();
    let (path, name) = s.a.e.export_workspace(&s.wid).unwrap();
    assert_eq!(name, "Sakura Fest 2027");
    let names = zip_names(&path);
    for n in ["workspace/project.json".to_string(), format!("workspace/{}", s.logo), "workspace/cover.png".into(), s.font.clone(), s.team_logo.clone()] {
        assert!(names.contains(&n), "{} {:?}", n, names);
    }
    let b = eng("Tonight");
    let before_id = b.e.workspace_id();
    let before = b.e.ws().get();
    let r = import(&b.e, &path);
    assert_eq!(r["name"], "Sakura Fest 2027");
    assert_eq!(r["graphics"], 2);
    assert_eq!(r["teams"], json!(["Sakura Saints"]));
    // Not opened, and the open workspace is as it was.
    assert_eq!(b.e.workspace_id(), before_id);
    assert_eq!(b.e.settings.get()["workspace"], json!(before_id));
    assert_eq!(b.e.ws().get()["compositions"], before["compositions"]);
    let listed = b.e.workspaces.list();
    let w = listed.iter().find(|w| w["id"] == r["id"]).unwrap();
    assert!(scc_gfxengine::py::truthy(&w["picture"]));
    // Everything there when it's opened.
    b.e.open(r["id"].as_str().unwrap()).unwrap();
    let p = b.e.ws().get();
    let cn: Vec<&Value> = p["compositions"].as_array().unwrap().iter().map(|c| &c["name"]).collect();
    assert_eq!(cn, vec!["Caster card", "Scorebug"]);
    assert!(b.e.ws().asset_path(&s.logo).unwrap().is_file());
    assert!(b.e.tournaments_info()["tournaments"].as_array().unwrap().iter().any(|t| t["name"] == "Spring cup"));
    assert!(path_of(&b.e, &s.font).is_file());
    let t = b.e.teams.find("Sakura Saints", "VALORANT").unwrap();
    assert!(path_of(&b.e, t["logo"].as_str().unwrap()).is_file());
    // Again: a second copy, "Sakura Fest 2027 2"; the team isn't doubled.
    let r2 = import(&b.e, &path);
    assert_eq!(r2["name"], "Sakura Fest 2027 2");
    assert_ne!(r2["id"], r["id"]);
    assert_eq!(r2["teams"], json!([]));
    assert_eq!(b.e.teams.list().iter().filter(|x| x["name"] == "Sakura Saints").count(), 1);
    let _ = std::fs::remove_file(path);
}

#[test]
fn wsshare_teams_and_shared_files_here_are_never_replaced() {
    let _one = ONE.lock();
    wsshare::clear_extras();
    let s = sakura();
    let (path, _) = s.a.e.export_workspace(&s.wid).unwrap();
    let b = eng("Tonight");
    // B has its own Sakura Saints with a different logo of the same file name.
    let mine = b.e.save_team_logo("Sakura Saints", "saints.png", &png([9, 9, 9, 255]), "VALORANT").unwrap();
    assert_eq!(mine, s.team_logo);
    let my_bytes = std::fs::read(path_of(&b.e, &mine)).unwrap();
    // And a different file where the font goes.
    let fp = path_of(&b.e, &s.font);
    std::fs::create_dir_all(fp.parent().unwrap()).unwrap();
    std::fs::write(&fp, b"not the same font").unwrap();
    let r = import(&b.e, &path);
    assert_eq!(std::fs::read(path_of(&b.e, &mine)).unwrap(), my_bytes);
    assert_eq!(b.e.teams.find("Sakura Saints", "VALORANT").unwrap()["logo"], json!(mine));
    assert_eq!(r["teams"], json!([]));
    assert_eq!(std::fs::read(&fp).unwrap(), b"not the same font");
    // The font comes in under a new file name (text finds fonts by name).
    let new_font = format!("{}-2{}", &s.font[..s.font.len() - 4], &s.font[s.font.len() - 4..]);
    assert!(r["files"].as_array().unwrap().contains(&json!(new_font)), "{}", r);
    assert!(path_of(&b.e, &new_font).is_file());
    // A second import reuses that file.
    let r2 = import(&b.e, &path);
    assert_eq!(r2["files"], json!([]));
    let _ = std::fs::remove_file(path);
}

#[test]
fn wsshare_a_workspace_that_is_not_open_exports_too() {
    let _one = ONE.lock();
    wsshare::clear_extras();
    let s = sakura();
    let other = s.a.e.workspaces.list().into_iter().find(|w| w["id"] != json!(s.wid)).unwrap()["id"].as_str().unwrap().to_string();
    let (path, name) = s.a.e.export_workspace(&other).unwrap();
    assert_eq!(name, "Other show");
    let b = eng("Tonight");
    assert_eq!(import(&b.e, &path)["name"], "Other show");
    let _ = std::fs::remove_file(path);
}

#[test]
fn wsshare_extras_go_along() {
    let _one = ONE.lock();
    wsshare::clear_extras();
    let got: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let g2 = got.clone();
    wsshare::register_extra(
        "run_of_show",
        Arc::new(|| Ok(json!({"templates": [{"name": "VAL night"}]}))),
        Arc::new(move |data: &Value| {
            g2.lock().push(data.clone());
            Ok(json!({"added": ["VAL night"]}))
        }),
    );
    let s = sakura();
    let (path, _) = s.a.e.export_workspace(&s.wid).unwrap();
    let b = eng("Tonight");
    let r = import(&b.e, &path);
    assert_eq!(*got.lock(), vec![json!({"templates": [{"name": "VAL night"}]})]);
    assert_eq!(r["extras"]["run_of_show"], json!({"added": ["VAL night"]}));
    wsshare::clear_extras();
    let _ = std::fs::remove_file(path);
}

fn zip_of(members: &[(&str, &str)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    for (k, v) in members {
        z.start_file(*k, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(v.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

#[test]
fn wsshare_bad_files_are_refused_and_leave_nothing() {
    let b = eng("Tonight");
    let n = b.e.workspaces.list().len();
    for blob in [b"not a zip".to_vec(), zip_of(&[("scc-gfx.json", "{}")]), zip_of(&[("scc-ws.json", r#"{"format": "scc-ws", "version": 1}"#)])] {
        assert!(matches!(b.e.import_workspace("x.sccws", &blob, blob.len()), Err(Error::Value(_))));
    }
    assert_eq!(b.e.workspaces.list().len(), n);
    let left: Vec<String> = scc_gfxengine::util::listdir(&b.e.workspaces.root).into_iter().filter(|x| x.starts_with(".import")).collect();
    assert!(left.is_empty(), "{:?}", left);
}

#[test]
fn wsshare_paths_out_of_the_folder_are_skipped() {
    let b = eng("Tonight");
    let blob = zip_of(&[
        ("scc-ws.json", r#"{"format": "scc-ws", "version": 1, "library": ["library/../../evil.txt"]}"#),
        ("workspace/project.json", r#"{"name": "Evil", "compositions": []}"#),
        ("workspace/../../evil.txt", "x"),
        ("library/../../evil.txt", "x"),
    ]);
    let r = b.e.import_workspace("x.sccws", &blob, blob.len()).unwrap();
    assert_eq!(r["name"], "Evil");
    let rootd = b.e.workspaces.root.parent().unwrap().to_path_buf();
    assert!(!rootd.join("evil.txt").exists());
    assert!(!rootd.parent().unwrap().join("evil.txt").exists());
}

#[test]
fn wsshare_send_to_another_engine_over_http() {
    let _one = ONE.lock();
    wsshare::clear_extras();
    let s = sakura();
    let b = eng("Tonight");
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let server = scc_gfxengine::server::Server::new(&b.e, port, "127.0.0.1").unwrap();
    let url = format!("http://127.0.0.1:{}", port);
    let got = s.a.e.send_workspace(&s.wid, &url, "").unwrap();
    assert_eq!(got["name"], "Sakura Fest 2027");
    assert!(b.e.workspaces.list().iter().any(|w| w["id"] == got["id"]));
    // And the download.
    let mut r = scc_shared::enginelink::agent().get(format!("{}/api/workspaces/export?id={}", url, got["id"].as_str().unwrap())).call().unwrap();
    assert!(r.headers().get("Content-Disposition").unwrap().to_str().unwrap().contains("Sakura Fest 2027.sccws"));
    let body = r.body_mut().with_config().limit(u64::MAX).read_to_vec().unwrap();
    assert!(!zip::ZipArchive::new(std::io::Cursor::new(body)).unwrap().is_empty());
    server.stop();
}
