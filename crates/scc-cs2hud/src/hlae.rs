//! HLAE mode: CS2 started through HLAE (advancedfx, MIT) runs our mirv-script
//! (`scc_hlae.js`), which sends the game's own events (player_death...) and
//! every player's position ~20 times a second to a small WebSocket server here
//! (127.0.0.1:8803). That gives the exact kill feed (weapon, headshot,
//! wallbang, no-scope, through smoke, blind) and a smooth radar.
//! Needs CS2 started with -insecure, which only works on servers with
//! `tv_secure_bypass 1` / CSTV and in demos.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use serde_json::{json, Value};

pub const PORT: u16 = 8803;
pub const SCRIPT_FILE: &str = "scc_hlae.js";
pub const CFG_FILE: &str = "scc_hlae.cfg";
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

// --------------------------------------------------------------------- files

/// The mirv-script CS2 runs. `{URL}` is filled in by [`script`].
const SCRIPT: &str = r#"// SCC CS2 HUD bridge for HLAE (mirv_script). Written by the SCC CS2 HUD:
// changes here are replaced. Sends game events and player positions to the HUD.
(function () {
  var URL = "{URL}";
  var WANT = { player_death: 1, round_start: 1, round_end: 1, round_freeze_end: 1, bomb_planted: 1, bomb_defused: 1,
               bomb_exploded: 1, bomb_beginplant: 1, bomb_begindefuse: 1, player_hurt: 1, weapon_fire: 0,
               player_blind: 1, smokegrenade_detonate: 1, hegrenade_detonate: 1, flashbang_detonate: 1,
               inferno_startburn: 1, round_mvp: 1, begin_new_match: 1, cs_win_panel_match: 1 };
  var S = globalThis.__scc_hud || (globalThis.__scc_hud = { ws: null, connecting: false, busy: false, queue: [], retry: 0, lastPos: 0 });
  function now() { try { return mirv.getCurTime(); } catch (e) { return 0; } }
  function drop() {
    var w = S.ws; S.ws = null; S.busy = false;
    if (w) { try { w.in.drop(); } catch (e) {} try { w.out.drop(); } catch (e) {} }
    S.retry = now() + 3;
  }
  function readLoop(w) {
    w.in.next().then(function (m) { if (m === null || S.ws !== w) { if (S.ws === w) drop(); return; } readLoop(w); }, function () { if (S.ws === w) drop(); });
  }
  function connect() {
    if (S.ws || S.connecting) return;
    S.connecting = true;
    mirv.connect_async(URL).then(function (w) {
      S.connecting = false; S.ws = w; S.queue = [];
      mirv.message("SCC HUD: connected\n");
      readLoop(w);
      push({ type: "hello", version: 1 });
    }, function () { S.connecting = false; S.retry = now() + 3; });
  }
  function push(m) {
    if (!S.ws) return;
    if (S.queue.length > 400) S.queue.shift();
    S.queue.push(m);
    pump();
  }
  function pump() {
    if (!S.ws || S.busy || !S.queue.length) return;
    var w = S.ws, items = S.queue.splice(0, S.queue.length);
    S.busy = true;
    w.out.send(JSON.stringify(items.length === 1 ? items[0] : { type: "batch", items: items })).then(function () { S.busy = false; pump(); }, function () { if (S.ws === w) drop(); });
  }
  function sid(ent) { try { var s = ent.getSteamId(); return s ? String(s) : ""; } catch (e) { return ""; } }
  function controllerOf(v) {
    // A player slot (controller = entity slot + 1) or an entity handle.
    if (typeof v !== "number") return null;
    var e = null;
    try {
      if (v >= 0 && v < 128) e = mirv.getEntityFromIndex(v + 1);
      else if (mirv.isHandleValid(v)) e = mirv.getEntityFromIndex(mirv.getHandleEntryIndex(v));
      if (e && e.isPlayerPawn()) { var h = e.getPlayerControllerHandle(); e = mirv.isHandleValid(h) ? mirv.getEntityFromIndex(mirv.getHandleEntryIndex(h)) : null; }
    } catch (x) { return null; }
    return e && e.isPlayerController() ? e : null;
  }
  mirv.onGameEvent = function (e) {
    if (!WANT[e.name]) return;
    var d = {};
    try { d = JSON.parse(e.data); } catch (x) {}
    var ids = {};
    ["userid", "attacker", "assister", "userid_pawn", "attacker_pawn", "assister_pawn"].forEach(function (k) {
      if (d[k] === undefined) return;
      var c = controllerOf(d[k]);
      if (c) ids[k.replace("_pawn", "")] = { steamid: sid(c), name: c.getPlayerName() || "" };
    });
    push({ type: "event", name: e.name, t: now(), data: d, ids: ids });
  };
  mirv.onClientFrameStageNotify = function (e) {
    if (e.isBefore || e.curStage !== 5) return; // after FRAME_RENDER_START
    var t = now();
    if (!S.ws) { if (t >= S.retry || t < S.retry - 10) connect(); return; }
    if (t - S.lastPos < 0.05 && t >= S.lastPos) return;
    S.lastPos = t;
    var out = [];
    try {
      var hi = Math.min(mirv.getHighestEntityIndex(), 128);
      for (var i = 1; i <= hi; i++) {
        var c = mirv.getEntityFromIndex(i);
        if (!c || !c.isPlayerController()) continue;
        var ph = c.getPlayerPawnHandle();
        if (!mirv.isHandleValid(ph)) continue;
        var p = mirv.getEntityFromIndex(mirv.getHandleEntryIndex(ph));
        if (!p) continue;
        var o = p.getOrigin(), a = p.getRenderEyeAngles();
        out.push({ steamid: sid(c), team: p.getTeam(), hp: p.getHealth(), x: o[0], y: o[1], z: o[2], yaw: a[1], pitch: a[0] });
      }
    } catch (x) {}
    if (out.length) push({ type: "pos", t: t, players: out });
  };
  connect();
  mirv.message("SCC HUD: bridge loaded\n");
})();
"#;

pub fn script(token: &str) -> String {
    SCRIPT.replace("{URL}", &format!("ws://127.0.0.1:{PORT}/hlae?token={token}"))
}

/// The cfg that loads the script (exec'd at launch and on every map).
pub fn cfg(script_path: &Path) -> String {
    format!(
        "// Written by the SCC CS2 HUD (HLAE mode): loads the HUD's HLAE bridge.\nmirv_script_load \"{}\"\necho \"SCC HUD: HLAE bridge ready\"\n",
        script_path.display().to_string().replace('\\', "/")
    )
}

/// HLAE.exe in a folder (the bundled one, or the user's own install).
pub fn exe_in(dir: &Path) -> Option<PathBuf> {
    ["HLAE.exe", "hlae.exe"].iter().map(|n| dir.join(n)).find(|p| p.is_file())
}

pub fn hook_dll(hlae_dir: &Path) -> PathBuf {
    hlae_dir.join("x64").join("AfxHookSource2.dll")
}

/// HLAE.exe's arguments to start CS2 hooked, with `cs2_args` for CS2.
pub fn launch_args(hlae_dir: &Path, cs2_exe: &Path, cs2_args: &[String]) -> Vec<String> {
    let mut cmd = vec!["-steam".to_string()];
    cmd.extend(cs2_args.iter().cloned());
    vec![
        "-customLoader".into(),
        "-noGui".into(),
        "-autoStart".into(),
        "-hookDllPath".into(),
        hook_dll(hlae_dir).display().to_string(),
        "-programPath".into(),
        cs2_exe.display().to_string(),
        "-cmdLine".into(),
        cmd.join(" "),
    ]
}

// --------------------------------------------------------------------- server

#[derive(Default)]
pub struct Stats {
    pub connected: AtomicBool,
    pub messages: AtomicU64,
    pub last: Mutex<f64>,
}

/// The WebSocket server the script connects to. `on_msg` gets each message
/// (a batch is split up). Local connections only.
pub struct Bridge {
    pub stats: Arc<Stats>,
    stop: Arc<AtomicBool>,
}

impl Bridge {
    pub fn start(port: u16, token: Arc<Mutex<String>>, on_msg: Arc<dyn Fn(Value) + Send + Sync>) -> std::io::Result<Bridge> {
        let l = TcpListener::bind(("127.0.0.1", port))?;
        l.set_nonblocking(true)?;
        let stats = Arc::new(Stats::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (st, sp) = (stats.clone(), stop.clone());
        std::thread::Builder::new().name("cs2-hlae".into()).spawn(move || {
            while !sp.load(Ordering::Relaxed) {
                match l.accept() {
                    Ok((s, _)) => {
                        let (st, tok, cb, sp) = (st.clone(), token.clone(), on_msg.clone(), sp.clone());
                        let _ = std::thread::Builder::new().name("cs2-hlae-conn".into()).spawn(move || {
                            let _ = serve(s, &st, &tok.lock().clone(), &*cb, &sp);
                            st.connected.store(false, Ordering::Relaxed);
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        })?;
        Ok(Bridge { stats, stop })
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn accept_key(key: &str) -> String {
    use base64::Engine;
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(key.trim().as_bytes());
    h.update(WS_GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

fn serve(mut s: TcpStream, st: &Stats, token: &str, on_msg: &(dyn Fn(Value) + Send + Sync), stop: &AtomicBool) -> std::io::Result<()> {
    s.set_nonblocking(false)?;
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    // HTTP upgrade request.
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if s.read(&mut b)? == 0 || head.len() > 8192 {
            return Ok(());
        }
        head.push(b[0]);
    }
    let text = String::from_utf8_lossy(&head).into_owned();
    let first = text.lines().next().unwrap_or("");
    let path = first.split_whitespace().nth(1).unwrap_or("");
    let tok = path.split_once("token=").map(|x| x.1.split('&').next().unwrap_or("")).unwrap_or("");
    let key = text.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("sec-websocket-key")).map(|(_, v)| v.trim().to_string()));
    let Some(key) = key else {
        s.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")?;
        return Ok(());
    };
    if !token.is_empty() && tok != token {
        s.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")?;
        return Ok(());
    }
    s.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", accept_key(&key)).as_bytes())?;
    st.connected.store(true, Ordering::Relaxed);
    s.set_read_timeout(Some(Duration::from_secs(1)))?;
    let mut msg: Vec<u8> = Vec::new();
    let mut idle = 0;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut h = [0u8; 2];
        match s.read_exact(&mut h) {
            Ok(()) => idle = 0,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                idle += 1;
                if idle > 30 {
                    // No frames for 30 s: ask if it's still there.
                    s.write_all(&[0x89, 0])?;
                    idle = 0;
                }
                continue;
            }
            Err(e) => return Err(e),
        }
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        let fin = h[0] & 0x80 != 0;
        let op = h[0] & 0x0f;
        let masked = h[1] & 0x80 != 0;
        let mut len = (h[1] & 0x7f) as u64;
        if len == 126 {
            let mut x = [0u8; 2];
            s.read_exact(&mut x)?;
            len = u16::from_be_bytes(x) as u64;
        } else if len == 127 {
            let mut x = [0u8; 8];
            s.read_exact(&mut x)?;
            len = u64::from_be_bytes(x);
        }
        if len > 16 << 20 {
            return Ok(());
        }
        let mut mask = [0u8; 4];
        if masked {
            s.read_exact(&mut mask)?;
        }
        let mut data = vec![0u8; len as usize];
        s.read_exact(&mut data)?;
        if masked {
            for (i, b) in data.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }
        s.set_read_timeout(Some(Duration::from_secs(1)))?;
        match op {
            0x8 => {
                let _ = s.write_all(&[0x88, 0]);
                return Ok(());
            }
            0x9 => {
                let mut f = vec![0x8a, data.len().min(125) as u8];
                f.extend_from_slice(&data[..data.len().min(125)]);
                s.write_all(&f)?;
            }
            0xa => {}
            0x0..=0x2 => {
                msg.extend_from_slice(&data);
                if fin {
                    let m = std::mem::take(&mut msg);
                    if let Ok(v) = serde_json::from_slice::<Value>(&m) {
                        st.messages.fetch_add(1, Ordering::Relaxed);
                        *st.last.lock() = scc_core::util::monotonic();
                        if v["type"] == "batch" {
                            for it in v["items"].as_array().cloned().unwrap_or_default() {
                                on_msg(it);
                            }
                        } else {
                            on_msg(v);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// A kill from HLAE's player_death event, in the kill feed's shape.
pub fn kill_from_event(ev: &Value, side_of: &dyn Fn(&str) -> String) -> Option<Value> {
    if ev["name"] != "player_death" {
        return None;
    }
    let d = &ev["data"];
    let who = |k: &str| -> Value {
        let id = &ev["ids"][k];
        let sid = id["steamid"].as_str().unwrap_or("").to_string();
        if sid.is_empty() || sid == "0" {
            return Value::Null;
        }
        json!({"steamid": sid, "name": id["name"].as_str().unwrap_or(""), "side": side_of(&sid)})
    };
    let victim = who("userid");
    if victim.is_null() {
        return None;
    }
    let mut killer = who("attacker");
    if killer["steamid"] == victim["steamid"] {
        killer = Value::Null; // suicide / fall
    }
    let flag = |k: &str| d[k].as_bool().unwrap_or(false) || d[k].as_i64().unwrap_or(0) > 0;
    let teamkill = !killer.is_null() && killer["side"] == victim["side"] && !s(&killer["side"]).is_empty();
    Some(json!({
        "killer": killer,
        "victim": victim,
        "assister": who("assister"),
        "weapon": s(&d["weapon"]).trim_start_matches("weapon_").to_string(),
        "headshot": flag("headshot"),
        "wallbang": flag("penetrated"),
        "noscope": flag("noscope"),
        "smoke": flag("thrusmoke"),
        "blind": flag("attackerblind"),
        "flash_assist": flag("assistedflash"),
        "inair": flag("attackerinair"),
        "teamkill": teamkill,
        "source": "hlae",
    }))
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_key() {
        // RFC 6455's example.
        assert_eq!(accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn script_and_args() {
        assert!(script("abc").contains("ws://127.0.0.1:8803/hlae?token=abc"));
        let a = launch_args(Path::new("C:/hlae"), Path::new("C:/cs2/game/bin/win64/cs2.exe"), &["-insecure".into(), "+exec".into(), "scc_observer".into()]);
        assert_eq!(a[0], "-customLoader");
        assert!(a[4].ends_with("AfxHookSource2.dll"));
        assert_eq!(a.last().unwrap(), "-steam -insecure +exec scc_observer");
        assert!(cfg(Path::new("C:\\x\\scc_hlae.js")).contains("mirv_script_load \"C:/x/scc_hlae.js\""));
    }

    #[test]
    fn kill_event() {
        let ev = json!({"type": "event", "name": "player_death", "data": {"weapon": "awp", "headshot": true, "penetrated": 1, "noscope": false, "thrusmoke": true},
                         "ids": {"userid": {"steamid": "2", "name": "b"}, "attacker": {"steamid": "1", "name": "a"}}});
        let side = |id: &str| if id == "1" { "ct".to_string() } else { "t".to_string() };
        let k = kill_from_event(&ev, &side).unwrap();
        assert_eq!(k["killer"]["name"], "a");
        assert_eq!(k["weapon"], "awp");
        assert_eq!((k["headshot"].clone(), k["wallbang"].clone(), k["smoke"].clone(), k["teamkill"].clone()), (json!(true), json!(true), json!(true), json!(false)));
        assert!(k["assister"].is_null());
    }

    #[test]
    fn websocket_roundtrip() {
        let got = Arc::new(Mutex::new(Vec::<Value>::new()));
        let g = got.clone();
        let port = 18803 + (std::process::id() % 500) as u16;
        let b = Bridge::start(port, Arc::new(Mutex::new("tok".into())), Arc::new(move |v| g.lock().push(v))).unwrap();
        // Wrong token: refused.
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(b"GET /hlae?token=bad HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").unwrap();
        let mut r = [0u8; 12];
        s.read_exact(&mut r).unwrap();
        assert_eq!(&r, b"HTTP/1.1 403");
        // Right token, one masked text frame (a batch of 2).
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(b"GET /hlae?token=tok HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").unwrap();
        let mut resp = Vec::new();
        let mut c = [0u8; 1];
        while !resp.ends_with(b"\r\n\r\n") {
            s.read_exact(&mut c).unwrap();
            resp.push(c[0]);
        }
        assert!(String::from_utf8_lossy(&resp).contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));
        let payload = br#"{"type":"batch","items":[{"type":"hello"},{"type":"pos","players":[]}]}"#;
        let mask = [1u8, 2, 3, 4];
        let mut f = vec![0x81, 0x80 | 126];
        f.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        f.extend_from_slice(&mask);
        f.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        s.write_all(&f).unwrap();
        for _ in 0..50 {
            if got.lock().len() == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(got.lock().len(), 2);
        assert!(b.stats.connected.load(Ordering::Relaxed));
        assert_eq!(got.lock()[1]["type"], "pos");
        b.stop();
    }
}
