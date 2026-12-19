//! Port of apps/gfxengine/tests/test_gfx.py: AfterEffectsTests (.mov from
//! After Effects, Lottie and .aep projects: added as files, and as graphics
//! of their own, Composer's Import). Needs FFmpeg.

use scc_gfxengine::assets::Assets;
use scc_gfxengine::media::{self, Jobs};
use scc_gfxengine::project::Workspace;
use scc_gfxengine::{aerender, error::Error};
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Setup {
    tmp: tempfile::TempDir,
    ws: Arc<Workspace>,
    jobs: Arc<Jobs>,
    assets: Arc<Assets>,
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.ws.close();
    }
}

fn setup() -> Setup {
    let tmp = tempfile::tempdir().unwrap();
    let ws = Workspace::open(&tmp.path().join("ws"), Some(Path::new("")));
    let jobs = Jobs::new();
    let assets = Assets::new(ws.clone(), jobs.clone(), None);
    Setup { tmp, ws, jobs, assets }
}

impl Setup {
    fn wait(&self, jid: &Value) -> Value {
        let deadline = Instant::now() + Duration::from_secs(120);
        while Instant::now() < deadline {
            let j = self.jobs.list().into_iter().find(|j| &j["id"] == jid).unwrap();
            if j["status"] != "running" {
                assert_eq!(j["status"], "done", "{}", j["error"]);
                return j["result"].clone();
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("job didn't finish");
    }

    fn comp_ids(&self) -> Vec<Value> {
        self.ws.with(|d| d["compositions"].as_array().unwrap().iter().map(|c| c["id"].clone()).collect())
    }
}

fn prores(path: &Path, alpha: bool, secs: u32) {
    let src = if alpha {
        format!("color=c=red@0.5:s=600x150:d={},format=yuva444p", secs)
    } else {
        format!("testsrc=s=1920x1080:d={}", secs)
    };
    let mut args: Vec<String> = vec!["-y".into(), "-loglevel".into(), "error".into(), "-f".into(), "lavfi".into(), "-i".into(), src];
    if alpha {
        args.extend(["-c:v", "prores_ks", "-profile:v", "4444", "-pix_fmt", "yuva444p10le"].map(String::from));
    } else {
        args.extend(["-c:v", "prores_ks", "-profile:v", "3"].map(String::from));
    }
    args.push(path.to_string_lossy().into_owned());
    let st = std::process::Command::new(media::ffmpeg_path().unwrap()).args(&args).status().unwrap();
    assert!(st.success());
}

fn riff(cid: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = cid.to_vec();
    out.extend((body.len() as u32).to_be_bytes());
    out.extend(body);
    if body.len() & 1 == 1 {
        out.push(0);
    }
    out
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// An .aep shaped like After Effects writes them (`_fake_aep`).
fn fake_aep(path: &Path, comps: &[&str]) {
    let mut entries: Vec<(u16, String)> = vec![(1, "Solids".into())];
    entries.extend(comps.iter().map(|c| (4u16, c.to_string())));
    entries.push((7, "footage.png".into()));
    let mut items = vec![];
    for (kind, name) in entries {
        let mut idta = kind.to_be_bytes().to_vec();
        idta.extend([0u8; 14]);
        items.extend(riff(
            b"LIST",
            &cat(&[b"Item", &riff(b"idta", &idta), &riff(b"Utf8", name.as_bytes()), &riff(b"LIST", &cat(&[b"Layr", &riff(b"Utf8", b"a layer")]))]),
        ));
    }
    let mut root_idta = vec![0u8, 1];
    root_idta.extend([0u8; 14]);
    let fold = riff(b"LIST", &cat(&[b"Fold", &riff(b"LIST", &cat(&[b"Item", &riff(b"idta", &root_idta), &riff(b"Utf8", b"Root"), &items]))]));
    let body = cat(&[b"Egg!", &riff(b"head", &[0u8; 20]), &fold]);
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(b"RIFX").unwrap();
    f.write_all(&(body.len() as u32).to_be_bytes()).unwrap();
    f.write_all(&body).unwrap();
}

fn have_ffmpeg() -> bool {
    if media::ffmpeg_path().is_none() {
        eprintln!("needs FFmpeg: skipped");
        return false;
    }
    true
}

#[test]
fn mov_with_alpha_imports_as_a_graphic() {
    if !have_ffmpeg() {
        return;
    }
    let s = setup();
    let src = s.tmp.path().join("up.mov");
    prores(&src, true, 1);
    let r = s.assets.add("Lower Third.mov", &src, None, true, None, None).unwrap();
    assert!(!r["job"].is_null());
    let done = s.wait(&r["job"]);
    assert_eq!(done["assets"], json!(["assets/Lower Third.webm"]));
    let p = s.ws.asset_path("assets/Lower Third.webm").unwrap();
    let info = media::probe(&p);
    assert!(info["alpha"] == true && media::playable(&p, Some(&info)), "{}", info);
    let layer = &done["comps"][0]["layers"][0];
    assert_eq!((&layer["type"], &layer["src"], &layer["loop"]), (&json!("video"), &json!("assets/Lower Third.webm"), &json!(false)));
    assert_eq!((&layer["x"], &layer["y"], &layer["w"], &layer["h"]), (&json!(660), &json!(465), &json!(600), &json!(150)));
    assert_eq!(done["comps"][0]["kind"], "overlay");
    assert!(s.comp_ids().contains(&done["comps"][0]["id"]));
}

#[test]
fn mov_without_alpha_and_plain_add() {
    if !have_ffmpeg() {
        return;
    }
    let s = setup();
    let src = s.tmp.path().join("up.mov");
    prores(&src, false, 1);
    let r = s.assets.add("Background.mov", &src, None, false, None, None).unwrap();
    let done = s.wait(&r["job"]);
    assert_eq!((&done["assets"], &done["comps"]), (&json!(["assets/Background.mp4"]), &json!([])));
    assert!(s.comp_ids().is_empty());
}

#[test]
fn lottie_json_and_dotlottie() {
    let s = setup();
    let anim = json!({"v": "5.7.4", "fr": 30, "ip": 0, "op": 60, "w": 800, "h": 200, "layers": [],
                      "assets": [{"id": "image_0", "w": 10, "h": 10, "u": "/images/", "p": "img_0.png", "e": 0}]});
    let src = s.tmp.path().join("up.json");
    std::fs::write(&src, scc_core::pyjson::dumps(&anim)).unwrap();
    let r = s.assets.add("Bug.json", &src, None, true, None, None).unwrap();
    let layer = &r["comps"][0]["layers"][0];
    assert_eq!(
        (&layer["type"], &layer["src"], &layer["w"], &layer["h"], &layer["y"]),
        (&json!("lottie"), &json!("assets/Bug.json"), &json!(800), &json!(200), &json!(440))
    );
    let src = s.tmp.path().join("up.lottie");
    {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&src).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        z.start_file("manifest.json", o).unwrap();
        z.write_all(br#"{"animations": [{"id": "intro"}]}"#).unwrap();
        z.start_file("animations/intro.json", o).unwrap();
        z.write_all(scc_core::pyjson::dumps(&anim).as_bytes()).unwrap();
        z.start_file("images/img_0.png", o).unwrap();
        z.write_all(b"png").unwrap();
        z.finish().unwrap();
    }
    let r = s.assets.add("Intro.lottie", &src, None, false, None, None).unwrap();
    assert_eq!(r["assets"], json!(["assets/Intro/intro.json"]));
    let j: Value = serde_json::from_str(&std::fs::read_to_string(s.ws.asset_path("assets/Intro/intro.json").unwrap()).unwrap()).unwrap();
    assert_eq!(j["assets"][0]["u"], "images/");
    assert!(s.ws.asset_path("assets/Intro/images/img_0.png").unwrap().is_file());
    assert!(!s.ws.asset_path("assets/Intro/manifest.json").unwrap().exists());
}

#[cfg(unix)]
#[test]
fn after_effects_project() {
    use std::os::unix::fs::PermissionsExt;
    if !have_ffmpeg() {
        return;
    }
    let s = setup();
    let aep = s.tmp.path().join("up.aep");
    fake_aep(&aep, &["Main Comp", "Lower Third"]);
    assert_eq!(aerender::comps(&aep), vec!["Main Comp", "Lower Third"]);
    // Without After Effects: says how to export instead.
    std::env::set_var("GFX_AERENDER", s.tmp.path().join("none"));
    if aerender::aerender_path().is_none() {
        match s.assets.add("Intro.aep", &aep, None, false, None, None) {
            Err(Error::Value(m)) => assert!(m.contains("Lottie"), "{}", m),
            other => panic!("{:?}", other),
        }
        fake_aep(&aep, &["Main Comp", "Lower Third"]);
    }
    // A stand-in aerender: writes ProRes 4444 where -output says, and logs progress.
    let fake = s.tmp.path().join("aerender.sh");
    let log = s.tmp.path().join("aerender.log");
    let ff = media::ffmpeg_path().unwrap();
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\nprintf \"%s\\n\" \"$*\" >> '{log}'\nout=''\nprev=''\nfor a in \"$@\"; do [ \"$prev\" = '-output' ] && out=\"$a\"; prev=\"$a\"; done\n\
             echo 'PROGRESS:  Duration: 0:00:01:00'\necho 'PROGRESS:  Frame Rate: 30.00 (comp)'\necho 'PROGRESS:  0:00:00:15 (16): 0 Seconds'\n\
             '{ff}' -y -loglevel error -f lavfi -i color=c=blue@0.5:s=1920x1080:d=1,format=yuva444p -c:v prores_ks -profile:v 4444 -pix_fmt yuva444p10le \"$out\"\n",
            log = log.display(),
            ff = ff.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("GFX_AERENDER", &fake);
    let r = s.assets.add("Intro.aep", &aep, None, true, None, None).unwrap();
    assert_eq!((&r["job"], &r["aep"]["comps"]), (&Value::Null, &json!(["Main Comp", "Lower Third"])));
    let r = s.assets.render_aep(r["aep"]["file"].as_str().unwrap(), Some("Lower Third"), true).unwrap();
    let done = s.wait(&r["job"]);
    assert_eq!(done["assets"], json!(["assets/Lower Third.webm"]));
    assert_eq!(media::probe(&s.ws.asset_path("assets/Lower Third.webm").unwrap())["alpha"], true);
    let layer = &done["comps"][0]["layers"][0];
    assert_eq!((&layer["type"], &layer["w"], &layer["h"], &layer["loop"]), (&json!("video"), &json!(1920), &json!(1080), &json!(false)));
    let args = std::fs::read_to_string(&log).unwrap();
    assert!(args.contains("-comp Lower Third"), "{}", args);
    assert!(args.contains("High Quality with Alpha"), "{}", args);
    // One composition: rendered straight away.
    fake_aep(&aep, &["Only"]);
    let r = s.assets.add("One.aep", &aep, None, false, None, None).unwrap();
    assert_eq!(s.wait(&r["job"])["assets"], json!(["assets/Only.webm"]));
    std::env::remove_var("GFX_AERENDER");
}
