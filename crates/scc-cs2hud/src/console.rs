//! CS2's console over the network port CS2 opens when launched with
//! `-netconport <port>` (on this PC only): the app types commands into it
//! (`exec scc_observer`, `connect`, `playcast`, `playdemo`) so the observer
//! never opens the console, and keeps the last lines CS2 printed.

use parking_lot::Mutex;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const KEEP_LINES: usize = 300;

pub struct Console {
    stream: Mutex<Option<TcpStream>>,
    lines: Arc<Mutex<VecDeque<String>>>,
    up: Arc<AtomicBool>,
}

impl Default for Console {
    fn default() -> Self {
        Console::new()
    }
}

/// A command made safe to type: one line, no control characters, at most 1000 characters.
pub fn clean(cmd: &str) -> Result<String, String> {
    let c: String = cmd.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(1000).collect();
    if c.is_empty() {
        return Err("Type a console command".into());
    }
    Ok(c)
}

impl Console {
    pub fn new() -> Console {
        Console { stream: Mutex::new(None), lines: Arc::new(Mutex::new(VecDeque::new())), up: Arc::new(AtomicBool::new(false)) }
    }

    pub fn connected(&self) -> bool {
        self.up.load(Ordering::SeqCst)
    }

    fn connect(&self, port: u16) -> Result<TcpStream, String> {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let s = TcpStream::connect_timeout(&addr, Duration::from_millis(800)).map_err(|_| {
            format!("CS2's console isn't reachable on port {} (start CS2 with the Launch CS2 button, which adds -netconport {})", port, port)
        })?;
        let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
        let _ = s.set_nodelay(true);
        if let Ok(r) = s.try_clone() {
            let lines = self.lines.clone();
            let up = self.up.clone();
            up.store(true, Ordering::SeqCst);
            std::thread::Builder::new()
                .name("cs2-console".into())
                .spawn(move || {
                    let mut rd = BufReader::new(r);
                    let mut buf = Vec::new();
                    loop {
                        buf.clear();
                        match rd.read_until(b'\n', &mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                let line = String::from_utf8_lossy(&buf).trim_end().to_string();
                                if line.is_empty() {
                                    continue;
                                }
                                let mut l = lines.lock();
                                l.push_back(line);
                                while l.len() > KEEP_LINES {
                                    l.pop_front();
                                }
                            }
                        }
                    }
                    up.store(false, Ordering::SeqCst);
                })
                .map_err(|e| e.to_string())?;
        }
        Ok(s)
    }

    /// Connects when it isn't yet (nothing is typed).
    pub fn open(&self, port: u16) -> Result<(), String> {
        let mut slot = self.stream.lock();
        if slot.is_none() || !self.connected() {
            *slot = Some(self.connect(port)?);
        }
        Ok(())
    }

    /// Types `cmd` into CS2's console (connecting first, and once more if the
    /// old connection broke).
    pub fn send(&self, port: u16, cmd: &str) -> Result<(), String> {
        let cmd = clean(cmd)?;
        let mut slot = self.stream.lock();
        for attempt in 0..2 {
            if slot.is_none() || !self.connected() {
                *slot = Some(self.connect(port)?);
            }
            let ok = slot.as_mut().map(|s| s.write_all(format!("{}\n", cmd).as_bytes()).and_then(|_| s.flush()).is_ok()).unwrap_or(false);
            if ok {
                return Ok(());
            }
            *slot = None;
            self.up.store(false, Ordering::SeqCst);
            if attempt == 1 {
                break;
            }
        }
        Err("CS2's console stopped answering".into())
    }

    /// The last lines CS2 printed (newest last).
    pub fn lines(&self, n: usize) -> Vec<String> {
        let l = self.lines.lock();
        l.iter().skip(l.len().saturating_sub(n)).cloned().collect()
    }

    pub fn close(&self) {
        if let Some(s) = self.stream.lock().take() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        self.up.store(false, Ordering::SeqCst);
    }
}

/// What to type for what the observer pasted in the Join box:
///
/// * a console command (`connect ...`, `playcast ...`, `playdemo ...`,
///   `password ...`, as FACEIT and server admins hand them out): as it is;
/// * `steam://connect/<ip:port>[/<password>]`;
/// * a Playcast/CSTV+ URL (`http(s)://...`): `playcast "<url>"`;
/// * a demo file (`....dem`): `playdemo "<file>"`;
/// * `ip[:port]` with `password` (a separate box): `password "<pw>"` then `connect <ip:port>`.
pub fn join_commands(text: &str, password: &str) -> Result<Vec<String>, String> {
    let t = clean(text).map_err(|_| "Paste a server address, a CSTV / FACEIT Playcast link or a demo file".to_string())?;
    let lower = t.to_lowercase();
    let pw = password.trim().replace('"', "");
    let first = lower.split_whitespace().next().unwrap_or("");
    if ["connect", "playcast", "playdemo", "password", "tv_relay", "tv_listen"].contains(&first) {
        return Ok(vec![t]);
    }
    if let Some(rest) = lower.strip_prefix("steam://connect/") {
        let rest = &t[t.len() - rest.len()..];
        let mut parts = rest.trim_end_matches('/').splitn(2, '/');
        let addr = parts.next().unwrap_or("").to_string();
        let p = parts.next().map(str::to_string).unwrap_or(pw);
        return Ok(connect(&addr, &p));
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(vec![format!("playcast \"{}\"", t.replace('"', ""))]);
    }
    if lower.ends_with(".dem") {
        return Ok(vec![format!("playdemo \"{}\"", t.trim_matches('"'))]);
    }
    let addr = t.split_whitespace().next().unwrap_or("");
    if addr.chars().all(|c| c.is_ascii_alphanumeric() || ".:-[]".contains(c)) && addr.contains(['.', ':']) {
        return Ok(connect(addr, &pw));
    }
    Err("That doesn't look like a server address, a CSTV / FACEIT Playcast link, a console command or a demo file".into())
}

fn connect(addr: &str, pw: &str) -> Vec<String> {
    let mut out = Vec::new();
    if !pw.is_empty() {
        out.push(format!("password \"{}\"", pw));
    }
    out.push(format!("connect {}", addr));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn join_box() {
        assert_eq!(join_commands("connect 1.2.3.4:27020; password abc", "").unwrap(), ["connect 1.2.3.4:27020; password abc"]);
        assert_eq!(join_commands("1.2.3.4:27020", "pw").unwrap(), ["password \"pw\"", "connect 1.2.3.4:27020"]);
        assert_eq!(join_commands("steam://connect/1.2.3.4:27015/secret", "").unwrap(), ["password \"secret\"", "connect 1.2.3.4:27015"]);
        assert_eq!(join_commands("https://relay.example/cs2/abc", "").unwrap(), ["playcast \"https://relay.example/cs2/abc\""]);
        assert_eq!(join_commands(r"C:\demos\final.dem", "").unwrap(), [r#"playdemo "C:\demos\final.dem""#]);
        assert!(join_commands("hello world", "").is_err());
        assert!(join_commands("  ", "").is_err());
    }

    #[test]
    fn types_into_a_console() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let got = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            s.write_all(b"Map: de_inferno\n").unwrap();
            let mut buf = [0u8; 64];
            let n = s.read(&mut buf).unwrap();
            String::from_utf8_lossy(&buf[..n]).to_string()
        });
        let c = Console::new();
        c.send(port, "exec scc_observer\r\n").unwrap();
        assert_eq!(got.join().unwrap(), "exec scc_observer\n");
        for _ in 0..50 {
            if !c.lines(5).is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(c.lines(5), ["Map: de_inferno"]);
        assert!(Console::new().send(1, "x").is_err());
    }
}
