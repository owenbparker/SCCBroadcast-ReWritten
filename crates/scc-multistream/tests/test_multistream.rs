//! Port of apps/multistream/tests/test_multistream.py (SettingsTest,
//! CommandTest, WatcherTest, StreamKeyTest, AppTest; the EndToEndTest is in
//! end_to_end.rs, on the fake MediaMTX / FFmpeg).

use parking_lot::Mutex;
use scc_multistream::app::{self, StreamApp};
use scc_multistream::relay::{explain, ffmpeg_command, mediamtx_config, redact, Ingest, Relay, CROP_FILTER};
use scc_multistream::settings::{
    clean_destination, missing, new_destination, target_url, Settings, CROP, ENCODE, VERTICAL,
};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn find(dests: &[Value], id: &str) -> Value {
    dests.iter().find(|d| d["id"] == id).cloned().unwrap()
}

fn tmp() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.json");
    (d, p)
}

// --- SettingsTest --------------------------------------------------------------

#[test]
fn defaults_have_every_platform_off() {
    let (_d, path) = tmp();
    let s = Settings::new(&path).unwrap();
    let ids: Vec<Value> = s.destinations().iter().map(|d| d["id"].clone()).collect();
    assert_eq!(ids, vec![json!("youtube"), json!("twitch"), json!("x"), json!("tiktok"), json!("facebook")]);
    assert!(!s.destinations().iter().any(|d| d["enabled"] == true));
    assert_eq!(find(&s.destinations(), "tiktok")["video"], CROP);
}

#[test]
fn saves_and_loads() {
    let (_d, path) = tmp();
    let s = Settings::new(&path).unwrap();
    s.update_destination(&obj(json!({"id": "twitch", "key": " live_123 ", "enabled": true}))).unwrap();
    s.update_destination(&obj(json!({"platform": "custom", "name": "Kick", "server": "rtmps://kick.example/app"}))).unwrap();
    let again = Settings::new(&path).unwrap();
    let twitch = find(&again.destinations(), "twitch");
    assert_eq!((twitch["key"].clone(), twitch["enabled"].clone()), (json!("live_123"), json!(true)));
    let last = again.destinations().last().unwrap().clone();
    assert_eq!(last["name"], "Kick");
    assert!(last["id"].as_str().unwrap().starts_with("rtmp-"));
    again.remove_destination(&last["id"]).unwrap();
    assert_eq!(Settings::new(&path).unwrap().destinations().len(), 5);
}

#[test]
fn rejects_bad_values() {
    assert!(clean_destination(&obj(json!({"platform": "custom", "server": "http://example.com"})), None).is_err());
    assert!(clean_destination(&obj(json!({"platform": "custom", "video": "sideways"})), None).is_err());
    assert_eq!(clean_destination(&obj(json!({"platform": "custom", "bitrate": 99999})), None).unwrap()["bitrate"], 20000);
}

#[test]
fn broken_file_falls_back_to_defaults() {
    let (_d, path) = tmp();
    std::fs::write(&path, "{nope").unwrap();
    assert_eq!(Settings::new(&path).unwrap().destinations().len(), 5);
}

#[test]
fn test_target_url() {
    assert_eq!(target_url(&json!({"server": "rtmp://a.rtmp.youtube.com/live2/", "key": "abc"})), "rtmp://a.rtmp.youtube.com/live2/abc");
    assert_eq!(
        target_url(&json!({"server": "rtmps://live-api-s.facebook.com:443/rtmp/", "key": "FB-1"})),
        "rtmps://live-api-s.facebook.com:443/rtmp/FB-1"
    );
    assert_eq!(target_url(&json!({"server": "rtmp://x/full/url", "key": ""})), "rtmp://x/full/url");
}

// --- CommandTest ---------------------------------------------------------------

fn after<'a>(args: &'a [String], flag: &str) -> &'a str {
    &args[args.iter().position(|a| a == flag).unwrap() + 1]
}

#[test]
fn copy_does_not_reencode() {
    let d = new_destination("twitch", json!({"key": "k"}));
    let args = ffmpeg_command(&d, "rtmp://127.0.0.1:1935/live/main", "libx264", Some("ffmpeg")).unwrap();
    assert!(args.iter().any(|a| a == "copy"));
    assert!(!args.iter().any(|a| a == "-vf"));
    assert_eq!(args.last().unwrap(), "rtmp://live.twitch.tv/app/k");
    assert_eq!(after(&args, "-i"), "rtmp://127.0.0.1:1935/live/main");
}

#[test]
fn crop_reencodes_with_the_chosen_encoder() {
    let d = new_destination("tiktok", json!({"server": "rtmp://push.example/game", "key": "k", "bitrate": 4000}));
    let args = ffmpeg_command(&d, "rtmp://127.0.0.1:1935/live/main", "h264_nvenc", Some("ffmpeg")).unwrap();
    assert_eq!(after(&args, "-vf"), CROP_FILTER);
    assert_eq!(after(&args, "-c:v"), "h264_nvenc");
    assert_eq!(after(&args, "-b:v"), "4000k");
}

#[test]
fn encode_reencodes_the_whole_picture_at_its_bitrate() {
    let d = new_destination("twitch", json!({"key": "k", "video": ENCODE, "bitrate": 8000}));
    let args = ffmpeg_command(&d, "rtmp://127.0.0.1:1935/live/main", "h264_nvenc", Some("ffmpeg")).unwrap();
    assert_eq!(after(&args, "-vf"), "format=nv12");
    assert_eq!(after(&args, "-c:v"), "h264_nvenc");
    assert_eq!(after(&args, "-b:v"), "8000k");
    assert!(args.iter().any(|a| a == "-force_key_frames"));
    assert_eq!(clean_destination(&obj(json!({"video": ENCODE})), Some(&d)).unwrap()["video"], ENCODE);
}

#[test]
fn whole_command_lines() {
    // (the exact lines the Python builds)
    let d = new_destination("twitch", json!({"key": "k"}));
    assert_eq!(
        ffmpeg_command(&d, "rtmp://127.0.0.1:1935/live/main", "libx264", Some("ffmpeg")).unwrap().join(" "),
        "ffmpeg -hide_banner -nostats -loglevel error -progress pipe:1 -rw_timeout 10000000 -i rtmp://127.0.0.1:1935/live/main \
         -map 0 -c copy -f flv -flvflags no_duration_filesize rtmp://live.twitch.tv/app/k"
    );
    let d = new_destination("custom", json!({"server": "rtmp://s/app", "key": "k", "video": "encode", "bitrate": 0}));
    assert_eq!(
        ffmpeg_command(&d, "rtmp://127.0.0.1:1935/live/main", "h264_qsv", Some("ffmpeg")).unwrap().join(" "),
        "ffmpeg -hide_banner -nostats -loglevel error -progress pipe:1 -rw_timeout 10000000 -i rtmp://127.0.0.1:1935/live/main \
         -map 0:v:0 -map 0:a:0? -vf format=nv12 -c:v h264_qsv -preset medium -b:v 6000k -maxrate 6000k -bufsize 12000k \
         -force_key_frames expr:gte(t,n_forced*2) -c:a copy -f flv -flvflags no_duration_filesize rtmp://s/app/k"
    );
    let bad = new_destination("custom", json!({"server": "rtmp://s/app", "video": "crop", "bitrate": "abc"}));
    let e = ffmpeg_command(&bad, "x", "libx264", Some("ffmpeg")).unwrap_err();
    assert_eq!(e, ("ValueError", "invalid literal for int() with base 10: 'abc'".to_string()));
}

#[test]
fn test_mediamtx_config() {
    assert!(mediamtx_config(false, 1935, 9987).contains("rtmpAddress: 127.0.0.1:1935"));
    assert!(mediamtx_config(true, 1935, 9987).contains("rtmpAddress: :1935"));
    assert!(mediamtx_config(true, 1935, 9987).contains("apiAddress: 127.0.0.1:"));
}

#[test]
fn keys_kept_out_of_messages() {
    assert_eq!(redact("rtmp://x/app/live_abc123: I/O error", &json!({"key": "live_abc123"})), "rtmp://x/app/••••: I/O error");
    assert_eq!(redact("abc: x", &json!({"key": "abc"})), "abc: x");
}

#[test]
fn test_explain() {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert!(explain(&s(&["[tcp @ 0] Connection to tcp://x:1935 failed: Connection refused"]), 1).contains("server address"));
    assert!(explain(&s(&["rtmp://x/app/••••: Input/output error", "Error opening output files: Input/output error"]), 1)
        .contains("stream key"));
    assert_eq!(explain(&[], 3), "FFmpeg stopped (exit code 3)");
    assert_eq!(explain(&s(&["[flv @ 0x1] Something odd", "Conversion failed!"]), 1), "Something odd");
    assert_eq!(explain(&s(&["Conversion failed!"]), 1), "Conversion failed!");
}

// --- WatcherTest: the watcher's decisions, without starting any programs ------

struct Watcher {
    _dir: tempfile::TempDir,
    settings: Arc<Settings>,
    relay: Arc<Relay>,
    started: Arc<Mutex<Vec<String>>>,
}

fn watcher() -> Watcher {
    let (dir, path) = tmp();
    let settings = Arc::new(Settings::new(&path).unwrap());
    let mut relay = Relay::new(settings.clone(), Some(Arc::new(Ingest::fake())));
    *relay.encoder.lock() = Some("libx264".into());
    let started = Arc::new(Mutex::new(Vec::new()));
    let s2 = started.clone();
    relay.start_hook = Some(Box::new(move |out, _args| {
        s2.lock().push(out.dest()["id"].as_str().unwrap().to_string());
        out.st.lock().status = "starting".into();
        Ok(())
    }));
    Watcher { _dir: dir, settings, relay: Arc::new(relay), started }
}

impl Watcher {
    fn tick(&self) {
        self.relay.poke().unwrap();
    }
    fn status(&self) -> HashMap<String, String> {
        self.relay.state()["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| (o["id"].as_str().unwrap().to_string(), o["status"].as_str().unwrap().to_string()))
            .collect()
    }
    fn set_paths(&self, names: &[&str]) {
        let mut st = self.relay.ingest.st.lock();
        st.paths.clear();
        for n in names {
            st.paths.insert(n.to_string(), json!({"ready": true}));
        }
    }
}

#[test]
fn waits_for_obs_then_starts_what_is_on() {
    let w = watcher();
    w.settings.update_destination(&obj(json!({"id": "youtube", "key": "k", "enabled": true}))).unwrap();
    w.settings.update_destination(&obj(json!({"id": "x", "enabled": true}))).unwrap(); // no server yet
    w.tick();
    assert_eq!(w.status()["youtube"], "waiting");
    assert_eq!(w.status()["x"], "setup");
    assert_eq!(w.status()["twitch"], "off");
    w.set_paths(&["live/main"]);
    w.tick();
    assert_eq!(*w.started.lock(), vec!["youtube".to_string()]);
}

#[test]
fn vertical_needs_the_vertical_feed() {
    let w = watcher();
    w.settings
        .update_destination(&obj(json!({"id": "tiktok", "server": "rtmp://t/game", "key": "k", "enabled": true, "video": VERTICAL})))
        .unwrap();
    w.set_paths(&["live/main"]);
    w.tick();
    assert_eq!(w.status()["tiktok"], "waiting");
    w.set_paths(&["live/main", "live/vertical"]);
    w.tick();
    assert_eq!(*w.started.lock(), vec!["tiktok".to_string()]);
    assert_eq!(w.relay.ingest.source(false).as_deref(), Some("live/main"));
    assert_eq!(w.relay.ingest.source(true).as_deref(), Some("live/vertical"));
}

#[test]
fn source_prefers_live_paths() {
    let w = watcher();
    w.set_paths(&["zz/main", "other/vertical", "live/x", "a/b"]);
    assert_eq!(w.relay.ingest.source(false).as_deref(), Some("live/x"));
    assert_eq!(w.relay.ingest.source(true).as_deref(), Some("other/vertical"));
    w.set_paths(&["zz/main", "a/b"]);
    assert_eq!(w.relay.ingest.source(false).as_deref(), Some("a/b"));
    assert_eq!(w.relay.ingest.source(true), None);
}

// --- StreamKeyTest: Multistream works off stream keys alone --------------------

#[test]
fn a_key_is_all_youtube_twitch_and_facebook_need() {
    let (_d, path) = tmp();
    let s = Settings::new(&path).unwrap();
    for d in s.destinations() {
        assert!(!missing(&d).is_empty());
    }
    s.update_destination(&obj(json!({"id": "twitch", "key": "live_123"}))).unwrap();
    let tw = find(&s.destinations(), "twitch");
    assert_eq!(missing(&tw), "");
    assert_eq!(target_url(&tw), "rtmp://live.twitch.tv/app/live_123");
    // (an old version's edited server doesn't matter: the platform's own is used)
    s.update_destination(&obj(json!({"id": "twitch", "server": "rtmp://wrong.example/app"}))).unwrap();
    assert_eq!(target_url(&find(&s.destinations(), "twitch")), "rtmp://live.twitch.tv/app/live_123");
    let mut x = find(&s.destinations(), "x");
    x["key"] = json!("abc");
    assert_eq!(missing(&x), "Paste the server URL and stream key");
}

#[test]
fn pasted_keys_are_cleaned() {
    let d = clean_destination(&obj(json!({"key": " abcd-efgh\n-ijkl\u{200b} "})), Some(&new_destination("youtube", Value::Null))).unwrap();
    assert_eq!(d["key"], "abcd-efgh-ijkl");
    // the whole address pasted as the key
    let d = clean_destination(&obj(json!({"key": "rtmp://live.twitch.tv/app/live_9_x"})), Some(&new_destination("twitch", Value::Null))).unwrap();
    assert_eq!(d["key"], "live_9_x");
    let d = clean_destination(
        &obj(json!({"key": "rtmps://fa1.global-contribute.live-video.net:443/app/sk_us-east_abc"})),
        Some(&new_destination("custom", json!({"name": "Kick", "id": "k"}))),
    )
    .unwrap();
    assert_eq!(
        (d["server"].clone(), d["key"].clone()),
        (json!("rtmps://fa1.global-contribute.live-video.net:443/app"), json!("sk_us-east_abc"))
    );
    let d = clean_destination(&obj(json!({"key": "FB-1234-0-Abc?s_bl=1&s_ps=1"})), Some(&new_destination("facebook", Value::Null))).unwrap();
    assert_eq!(target_url(&d), "rtmps://live-api-s.facebook.com:443/rtmp/FB-1234-0-Abc?s_bl=1&s_ps=1");
    // the server pasted into the key box
    assert!(clean_destination(&obj(json!({"key": "rtmp://a.rtmp.youtube.com/"})), Some(&new_destination("youtube", Value::Null))).is_err());
}

#[test]
fn old_settings_are_kept() {
    // Logins, profiles and stream info from older versions stay in the file.
    let (_d, path) = tmp();
    let old = json!({"destinations": [new_destination("twitch", json!({"enabled": true, "key": "k", "account": "SCC", "chat": "scc"}))],
                     "tokens": {"twitch": "refresh"}, "profiles": [{"name": "Main", "platforms": ["twitch"], "info": {"title": "T"}}],
                     "profile": "Main", "lan": true});
    std::fs::write(&path, serde_json::to_string(&old).unwrap()).unwrap();
    let s = Settings::new(&path).unwrap();
    s.update_destination(&obj(json!({"id": "twitch", "key": "k2"}))).unwrap();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    for k in ["tokens", "profiles", "profile"] {
        assert_eq!(saved[k], old[k]);
    }
    assert_eq!(saved["lan"], true);
    let tw = &saved["destinations"][0];
    assert_eq!((tw["key"].clone(), tw["account"].clone(), tw["chat"].clone(), tw["enabled"].clone()),
               (json!("k2"), json!("SCC"), json!("scc"), json!(true)));
}

#[test]
fn saved_as_python_writes_it() {
    let (_d, path) = tmp();
    let s = Settings::new(&path).unwrap();
    s.update_destination(&obj(json!({"id": "youtube", "name": "Tést"}))).unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    // Python's text mode writes CRLF on Windows.
    assert_eq!(raw.contains("\r\n"), cfg!(windows));
    let text = raw.replace("\r\n", "\n");
    assert!(text.starts_with("{\n  \"destinations\": [\n    {\n      \"id\": \"youtube\","));
    assert!(text.contains("\"name\": \"T\\u00e9st\""));
    assert!(!Path::new(&format!("{}.tmp", path.display())).exists());
}

#[test]
fn switched_on_without_a_key_says_so() {
    let (_d, path) = tmp();
    let s = Arc::new(Settings::new(&path).unwrap());
    s.update_destination(&obj(json!({"id": "youtube", "enabled": true}))).unwrap();
    let relay = Relay::new(s, Some(Arc::new(Ingest::fake())));
    relay.ingest.st.lock().paths.insert("live/main".into(), json!({}));
    relay.poke().unwrap();
    let out = relay.inner.lock().outputs.values().next().unwrap().clone();
    let st = out.st.lock();
    assert_eq!((st.status.as_str(), st.message.as_str()), ("setup", "Paste the stream key"));
}

// --- AppTest: the panel's API: every change applies at once (no Save) ----------

fn http(port: u16, method: &str, path: &str, body: &str, headers: &str) -> (u16, String) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        s,
        "{} {} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n{}",
        method,
        path,
        body.len(),
        headers,
        body
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let status: u16 = out.split(' ').nth(1).unwrap().parse().unwrap();
    let body = out.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    (status, body)
}

#[test]
fn api() {
    let (_d, path) = tmp();
    let settings = Arc::new(Settings::new(&path).unwrap());
    let relay = Arc::new(Relay::new(settings.clone(), Some(Arc::new(Ingest::fake()))));
    let mut a = StreamApp::new(settings, Some(relay));
    a.no_relay = true; // (relay.start = relay.stop = lambda: None)
    let a = Arc::new(a);
    let port = app::start(&a, 0).unwrap();
    let post = |p: &str, body: Value| {
        let (code, text) = http(port, "POST", p, &body.to_string(), "");
        (code, serde_json::from_str::<Value>(&text).unwrap())
    };
    let (_, st) = post("/api/destination", json!({"id": "youtube", "key": "yt-key"}));
    let yt = find(st["destinations"].as_array().unwrap(), "youtube");
    assert_eq!((yt["key"].clone(), yt["missing"].clone(), yt["fixed"].clone()), (json!("yt-key"), json!(""), json!(true)));
    let (_, st) = post("/api/destination", json!({"id": "youtube", "enabled": true}));
    assert_eq!(find(st["destinations"].as_array().unwrap(), "youtube")["enabled"], true);
    assert_eq!(Settings::new(&path).unwrap().destinations()[0]["enabled"], true); // saved
    let (_, st) = post("/api/destination", json!({"platform": "custom", "name": "Kick", "server": "rtmps://k.example/app", "key": "s"}));
    assert_eq!(st["destinations"].as_array().unwrap().last().unwrap()["name"], "Kick");
    for gone in ["/api/save", "/api/login", "/api/profile/select"] {
        assert_eq!(post(gone, json!({})).0, 404);
    }
    // (pages on other sites can't drive it; this PC's pages can)
    let (code, _) = http(port, "POST", "/api/restart", "{}", "Origin: https://evil.example\r\n");
    assert_eq!(code, 403);
    let (code, _) = http(port, "POST", "/api/nothing", "{}", "Origin: http://localhost:8775\r\n");
    assert_eq!(code, 404);
    let (code, text) = http(port, "POST", "/api/destination", "{nope", "");
    assert_eq!((code, text.as_str()), (400, "{\"error\": \"Expecting property name enclosed in double quotes: line 1 column 2 (char 1)\"}"));
    let (code, text) = http(port, "GET", "/api/nothing", "", "");
    assert_eq!((code, text.as_str()), (404, "{\"error\": \"not found\"}"));
    let (code, text) = http(port, "GET", "/api/log?after=999999", "", "");
    assert_eq!((code, text.as_str()), (200, "{\"lines\": []}"));
    assert_eq!(http(port, "PUT", "/api/state", "", "").0, 501);
    app::stop(&a);
}
