// (The whole of tests/test_csvexport.py runs in scc-rlhud, on its GameState:
// crates/scc-rlhud/src/csvexport.rs. These are the pieces.)
use super::*;

#[test]
fn cells_as_pythons_csv_writes_them() {
    let mut r = Row::new();
    r.insert("Match ID".into(), json!("a,b"));
    r.insert("Date".into(), json!("say \"hi\""));
    r.insert("Start time".into(), json!(50.0));
    r.insert("Status".into(), json!(7));
    r.insert("Arena".into(), Value::Null);
    r.insert("Event".into(), json!(true));
    let t = csv_text(&["Match ID", "Date", "Start time", "Status", "Arena", "Event", "Stage"], &[r]);
    assert_eq!(t, "Match ID,Date,Start time,Status,Arena,Event,Stage\r\n\"a,b\",\"say \"\"hi\"\"\",50.0,7,,True,\r\n");
    assert_eq!(first_record("\"a,b\",c\r\nx"), vec!["a,b", "c"]);
    assert_eq!(first_record(""), Vec::<String>::new());
    assert_eq!(safe(&json!("FUEL / X"), 40), "FUEL  X");
    assert_eq!(safe(&json!(" .. "), 40), "Team");
    assert_eq!(clock(&json!(125), true), "+2:05");
    assert_eq!(clock(&json!(-3), false), "0:00");
    assert_eq!(shooting(1, 3), json!(33.3));
    assert_eq!(shooting(0, 0), json!(0));
}
