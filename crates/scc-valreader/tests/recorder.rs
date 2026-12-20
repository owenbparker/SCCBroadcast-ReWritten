//! Ported from apps/valhud/tests/test_replay.py's RecorderTests (the match
//! recorder). The answer key, replay report and rerun tests are replay.py /
//! answerkey.py's (not the screen reader); the recording's readings are
//! checked here straight off events.jsonl instead of replay.load_readings.
use scc_valreader::pil::Image;
use scc_valreader::recorder::MatchRecorder;
use serde_json::{json, Value};

#[test]
fn records_a_match_and_keeps_the_answer_key() {
    let tmp = tempfile::tempdir().unwrap();
    let rec = MatchRecorder::new(tmp.path().join("recordings"), Box::new(|| true), "v1");
    rec.set_frame_every(0.0);
    let black = Image::new_rgb(64, 36, [0, 0, 0]);
    rec.frame(&black); // nothing running: not kept
    rec.seen("select", "");
    let folder = rec.current().expect("a recording");
    rec.attach("riot-core-game.json", &json!({"MatchID": "m1"}), None);
    rec.seen("match", "Lotus");
    for _ in 0..3 {
        rec.frame(&black);
    }
    rec.event("reading", &json!({"source": "screen", "match": {"score": {"left": 1, "right": 0}}}));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while rec.frames() < 3 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(rec.frames(), 3);
    rec.stop("test");
    rec.attach("match-details.json", &json!({"matchInfo": {"matchId": "m1"}}), Some("m1")); // (arrives after the match)
    assert!(folder.join("match-details.json").is_file());
    assert_eq!(std::fs::read_dir(folder.join("frames")).unwrap().count(), 3);
    let info: Value = serde_json::from_str(&std::fs::read_to_string(folder.join("info.json")).unwrap()).unwrap();
    assert_eq!((info["map"].as_str(), info["match_id"].as_str()), (Some("Lotus"), Some("m1")));
    let events = std::fs::read_to_string(folder.join("events.jsonl")).unwrap();
    let readings: Vec<Value> =
        events.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).filter(|e| e["kind"] == "reading").collect();
    assert_eq!(readings.len(), 1);
}

#[test]
fn off_records_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let rec = MatchRecorder::new(tmp.path().join("r"), Box::new(|| false), "");
    rec.seen("select", "");
    assert_eq!(rec.current(), None);
}

#[test]
fn old_recordings_deleted() {
    let tmp = tempfile::tempdir().unwrap();
    let rec = MatchRecorder::new(tmp.path().to_path_buf(), Box::new(|| true), "");
    let old = tmp.path().join("20200101-000000");
    std::fs::create_dir_all(&old).unwrap();
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        // A folder opens on Windows only with FILE_FLAG_BACKUP_SEMANTICS, and
        // setting its time needs write access.
        use std::os::windows::fs::OpenOptionsExt;
        opts.write(true).custom_flags(0x0200_0000);
    }
    let f = opts.open(&old).unwrap();
    f.set_modified(std::time::UNIX_EPOCH).unwrap();
    std::fs::create_dir_all(tmp.path().join("29990101-000000")).unwrap();
    rec.prune();
    let left: Vec<String> = std::fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(left, vec!["29990101-000000".to_string()]);
}
