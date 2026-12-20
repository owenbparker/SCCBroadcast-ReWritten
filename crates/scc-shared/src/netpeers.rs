//! Port of scc_shared/netpeers.py: other networks and PCs, for finding SCC
//! Broadcast Engine PCs on other VLANs.
//!
//! By itself each part only looks for other PCs on this PC's own network (its
//! /24) and hears engines' UDP broadcasts, which routers never pass on.
//! Settings > Network keeps a list of other networks and PCs (the shell's
//! settings `"other_networks"` in `data/shell/settings.json`):
//!
//! ```text
//! "10.230.2.0/24"   a whole network (VLAN), looked through like this PC's own
//! "10.230.2.15"     one PC
//! "HUD-PC-3"        one PC by its name
//! ```
//!
//! Every scan ([`crate::enginelink::scan`], ...) looks through these as well
//! ([`candidates`]).

use parking_lot::{Mutex, RwLock};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Bigger networks than this are refused: a /22 is 1,022 PCs.
pub const MAX_PREFIX: u32 = 22;
pub const SETTINGS_KEY: &str = "other_networks";

struct Cache {
    path: PathBuf,
    mtime: Option<(u128, u64)>,
    entries: Vec<String>,
}

fn cache() -> &'static Mutex<Cache> {
    static C: std::sync::OnceLock<Mutex<Cache>> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(Cache { path: PathBuf::new(), mtime: None, entries: vec![] }))
}

fn override_slot() -> &'static RwLock<Option<Vec<String>>> {
    static O: std::sync::OnceLock<RwLock<Option<Vec<String>>>> = std::sync::OnceLock::new();
    O.get_or_init(|| RwLock::new(None))
}

/// `data/shell/settings.json` (None outside SCC Broadcast Engine: no SCCBE_DATA).
pub fn settings_path() -> Option<PathBuf> {
    match std::env::var("SCCBE_DATA") {
        Ok(d) if !d.is_empty() => Some(PathBuf::from(d).join("shell").join("settings.json")),
        _ => None,
    }
}

/// (tests) Use these entries instead of the shell's settings; None goes back.
pub fn use_entries(entries: Option<&[&str]>) -> Result<(), String> {
    let v = match entries {
        None => None,
        Some(list) => Some(list.iter().map(|e| parse(e)).collect::<Result<Vec<_>, _>>()?),
    };
    *override_slot().write() = v;
    Ok(())
}

/// Python's `ipaddress` `is_private` for IPv4 (Python 3.13's table).
pub fn is_private_v4(ip: Ipv4Addr) -> bool {
    let n = u32::from(ip);
    if n == u32::from(Ipv4Addr::new(192, 0, 0, 9)) || n == u32::from(Ipv4Addr::new(192, 0, 0, 10)) {
        return false;
    }
    const NETS: &[([u8; 4], u32)] = &[
        ([0, 0, 0, 0], 8),
        ([10, 0, 0, 0], 8),
        ([127, 0, 0, 0], 8),
        ([169, 254, 0, 0], 16),
        ([172, 16, 0, 0], 12),
        ([192, 0, 0, 0], 29),
        ([192, 0, 0, 170], 31),
        ([192, 0, 2, 0], 24),
        ([192, 168, 0, 0], 16),
        ([198, 18, 0, 0], 15),
        ([198, 51, 100, 0], 24),
        ([203, 0, 113, 0], 24),
        ([240, 0, 0, 0], 4),
        ([255, 255, 255, 255], 32),
    ];
    NETS.iter().any(|(a, p)| {
        let base = u32::from(Ipv4Addr::from(*a));
        let mask = if *p == 0 { 0 } else { u32::MAX << (32 - p) };
        n & mask == base & mask
    })
}

/// This PC's host name (`socket.gethostname()`).
pub fn hostname() -> String {
    gethostname::gethostname().to_string_lossy().into_owned()
}

/// This PC's IPv4 addresses on private networks (sorted as text).
pub fn own_addresses() -> Vec<String> {
    let mut found: Vec<Ipv4Addr> = Vec::new();
    if let Ok(addrs) = (hostname().as_str(), 0).to_socket_addrs() {
        for a in addrs {
            if let IpAddr::V4(v4) = a.ip() {
                found.push(v4);
            }
        }
    }
    if let Ok(IpAddr::V4(v4)) = scc_core::util::lan_ip().parse::<IpAddr>() {
        found.push(v4);
    }
    let mut out: Vec<String> = found
        .into_iter()
        .filter(|ip| is_private_v4(*ip) && !ip.is_loopback() && !ip.is_link_local())
        .map(|ip| ip.to_string())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// An IPv4 network "a.b.c.d/n" (strict=False): (network address, prefix).
pub fn parse_network(t: &str) -> Option<(Ipv4Addr, u32)> {
    let (a, p) = t.split_once('/')?;
    let ip: Ipv4Addr = a.parse().ok()?;
    if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let prefix: u32 = p.parse().ok()?;
    if prefix > 32 {
        return None;
    }
    let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
    Some((Ipv4Addr::from(u32::from(ip) & mask), prefix))
}

/// The hosts of a network (`IPv4Network.hosts()`): all but the network and
/// broadcast addresses (/31 and /32: every address).
pub fn hosts(net: Ipv4Addr, prefix: u32) -> Vec<Ipv4Addr> {
    let base = u32::from(net);
    let size: u64 = 1u64 << (32 - prefix);
    if prefix >= 31 {
        return (0..size).map(|i| Ipv4Addr::from(base + i as u32)).collect();
    }
    (1..size - 1).map(|i| Ipv4Addr::from(base + i as u32)).collect()
}

/// One typed entry -> its tidy form, or what's wrong with it.
///
/// "10.230.2.0/24", "10.230.2.*", "10.230.2.x" -> "10.230.2.0/24";
/// "10.230.2.15" (or "http://10.230.2.15:8782/control") -> "10.230.2.15";
/// "HUD-PC-3" -> "HUD-PC-3".
pub fn parse(text: &str) -> Result<String, String> {
    let mut t = text.trim().to_string();
    if t.is_empty() {
        return Err("Type a network (10.230.2.0/24), a PC's address (10.230.2.15) or its name".into());
    }
    if let Some((_, rest)) = t.split_once("://") {
        t = rest.to_string();
    }
    if let Some((a, b)) = t.split_once('/') {
        let b = b.trim();
        if b.is_empty() || !b.chars().all(|c| c.is_ascii_digit()) {
            t = a.to_string();
        }
    }
    for wild in [".*", ".x", ".X"] {
        if t.ends_with(wild) && t.matches('.').count() == 3 {
            t = format!("{}.0/24", &t[..t.len() - wild.len()]);
        }
    }
    if t.contains('/') {
        let Some((net, prefix)) = parse_network(&t) else {
            return Err(format!("That isn't a network: {}", text));
        };
        let shown = format!("{}/{}", net, prefix);
        if prefix < MAX_PREFIX {
            return Err(format!(
                "{} is too big to look through (up to /{}, 1,022 PCs). Add the VLAN the PCs are on, e.g. 10.230.2.0/24",
                shown, MAX_PREFIX
            ));
        }
        let last = Ipv4Addr::from(u32::from(net) | if prefix == 32 { 0 } else { u32::MAX >> prefix });
        if !(is_private_v4(net) && is_private_v4(last)) {
            return Err(format!("{} isn't a private (local) network", shown));
        }
        return Ok(shown);
    }
    let host = if t.matches(':').count() == 1 { t.rsplit_once(':').unwrap().0.to_string() } else { t.clone() };
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Ok(ip.to_string());
    }
    let ok = host.chars().all(|c| c.is_alphanumeric() || "-._".contains(c)) && host.chars().count() <= 253;
    if !ok {
        return Err(format!("That doesn't look like a PC's address or name: {}", text));
    }
    Ok(host)
}

fn mtime_of(path: &std::path::Path) -> Option<(u128, u64)> {
    let m = std::fs::metadata(path).ok()?;
    let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    Some((t, m.len()))
}

/// The saved other networks and PCs (tidied; bad ones left out).
pub fn entries() -> Vec<String> {
    if let Some(o) = override_slot().read().as_ref() {
        return o.clone();
    }
    let Some(path) = settings_path() else { return vec![] };
    let Some(mtime) = mtime_of(&path) else { return vec![] };
    {
        let c = cache().lock();
        if c.path == path && c.mtime == Some(mtime) {
            return c.entries.clone();
        }
    }
    let raw = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| scc_core::pyjson::loads(&t).ok())
        .and_then(|v| v.get(SETTINGS_KEY).cloned())
        .unwrap_or(Value::Null);
    let mut out: Vec<String> = Vec::new();
    if let Value::Array(items) = raw {
        for e in items {
            let s = match &e {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => scc_core::pyjson::py_str(other),
            };
            if let Ok(e) = parse(&s) {
                if !out.contains(&e) {
                    out.push(e);
                }
            }
        }
    }
    let mut c = cache().lock();
    c.path = path;
    c.mtime = Some(mtime);
    c.entries = out.clone();
    out
}

pub fn is_network(entry: &str) -> bool {
    entry.contains('/')
}

/// A PC's name -> its IPv4 address, or None (gives up after `timeout`).
pub fn resolve(name: &str, timeout: Duration) -> Option<String> {
    if let Ok(ip) = name.parse::<Ipv4Addr>() {
        return Some(ip.to_string());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let n = name.to_string();
    std::thread::Builder::new()
        .name("netpeers-resolve".into())
        .spawn(move || {
            let found = (n.as_str(), 0).to_socket_addrs().ok().and_then(|mut it| {
                it.find_map(|a| match a.ip() {
                    IpAddr::V4(v4) => Some(v4.to_string()),
                    _ => None,
                })
            });
            let _ = tx.send(found);
        })
        .ok()?;
    rx.recv_timeout(timeout).ok().flatten()
}

/// The single PCs saved (names looked up): [ip].
pub fn single_pcs() -> Vec<String> {
    let mut out = Vec::new();
    for e in entries() {
        if is_network(&e) {
            continue;
        }
        if let Some(ip) = resolve(&e, Duration::from_secs(2)) {
            if !out.contains(&ip) {
                out.push(ip);
            }
        }
    }
    out
}

/// Every address to look at: each of `own`'s /24 (this PC's networks when
/// None), then the saved networks and PCs. Without `skip` and own's addresses.
pub fn candidates(own: Option<&[String]>, skip: &[String]) -> Vec<String> {
    let own: Vec<String> = match own {
        Some(o) => o.to_vec(),
        None => own_addresses(),
    };
    let mut leave_out: std::collections::HashSet<String> = own.iter().cloned().collect();
    leave_out.extend(skip.iter().cloned());
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut add = |ip: String, out: &mut Vec<String>| {
        if !seen.contains(&ip) && !leave_out.contains(&ip) {
            seen.insert(ip.clone());
            out.push(ip);
        }
    };
    let mut sorted: Vec<String> = own.clone();
    sorted.sort();
    sorted.dedup();
    for a in sorted {
        if let Some((net, p)) = parse_network(&format!("{}/24", a)) {
            for h in hosts(net, p) {
                add(h.to_string(), &mut out);
            }
        }
    }
    for e in entries() {
        if is_network(&e) {
            if let Some((net, p)) = parse_network(&e) {
                for h in hosts(net, p) {
                    add(h.to_string(), &mut out);
                }
            }
        }
    }
    for ip in single_pcs() {
        add(ip, &mut out);
    }
    out
}

fn strerror(e: &std::io::Error) -> String {
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

/// Can this PC open a connection to host:port? `{"state", "ms", "ip",
/// "detail"}` with state "open", "refused", "timeout" or "noname".
pub fn probe(host: &str, port: u16, timeout: Duration) -> Value {
    let ip = if host.is_empty() { None } else { resolve(host, Duration::from_secs(2)) };
    let Some(ip) = ip else {
        return json!({"state": "noname", "ms": null, "detail": format!("Couldn't find a PC called {}", host)});
    };
    let t0 = Instant::now();
    let addr: SocketAddr = match format!("{}:{}", ip, port).parse() {
        Ok(a) => a,
        Err(_) => return json!({"state": "noname", "ms": null, "detail": format!("Couldn't find a PC called {}", host)}),
    };
    let ms = || (t0.elapsed().as_secs_f64() * 1000.0).round() as i64;
    match TcpStream::connect_timeout(&addr, timeout) {
        Ok(_) => json!({"state": "open", "ms": ms(), "ip": ip, "detail": ""}),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            json!({"state": "refused", "ms": ms(), "ip": ip, "detail": "Reachable, but nothing is listening on this port"})
        }
        Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
            json!({"state": "timeout", "ms": null, "ip": ip, "detail": "No answer (blocked by a firewall or the network)"})
        }
        Err(e) => json!({"state": "timeout", "ms": null, "ip": ip, "detail": strerror(&e)}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // (tests/test_network.py ParseTests)
    #[test]
    fn what_can_be_typed() {
        assert_eq!(parse("10.230.2.0/24").unwrap(), "10.230.2.0/24");
        assert_eq!(parse(" 10.230.2.77/24 ").unwrap(), "10.230.2.0/24");
        assert_eq!(parse("10.230.2.*").unwrap(), "10.230.2.0/24");
        assert_eq!(parse("10.230.2.x").unwrap(), "10.230.2.0/24");
        assert_eq!(parse("10.230.2.15").unwrap(), "10.230.2.15");
        assert_eq!(parse("http://10.230.2.15:8782/control").unwrap(), "10.230.2.15");
        assert_eq!(parse("10.230.2.15:8778").unwrap(), "10.230.2.15");
        assert_eq!(parse("HUD-PC-3").unwrap(), "HUD-PC-3");
        assert_eq!(parse("10.230.0.0/22").unwrap(), "10.230.0.0/22");
    }

    #[test]
    fn what_is_refused() {
        for bad in ["", "10.0.0.0/8", "10.230.0.0/16", "8.8.8.0/24", "not a pc!"] {
            assert!(parse(bad).is_err(), "{}", bad);
        }
    }

    // (CandidatesTests; one test so the override isn't shared between threads)
    #[test]
    fn own_network_then_saved_ones_and_probe() {
        use_entries(Some(&["10.230.2.0/24", "10.230.9.15", "127.0.0.1"])).unwrap();
        let c = candidates(Some(&["10.230.5.138".to_string()]), &[]);
        use_entries(None).unwrap();
        assert!(c.contains(&"10.230.5.1".to_string()));
        assert!(!c.contains(&"10.230.5.138".to_string()));
        assert!(c.contains(&"10.230.2.1".to_string()));
        assert!(c.contains(&"10.230.2.254".to_string()));
        assert!(c.contains(&"10.230.9.15".to_string()));
        assert!(c.contains(&"127.0.0.1".to_string()));
        let set: std::collections::HashSet<_> = c.iter().collect();
        assert_eq!(set.len(), c.len());
        let pos = |s: &str| c.iter().position(|x| x == s).unwrap();
        assert!(pos("10.230.5.1") < pos("10.230.2.1"));
    }

    // (ProbeTests)
    #[test]
    fn open_refused_unknown() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert_eq!(probe("127.0.0.1", port, Duration::from_secs(4))["state"], "open");
        drop(l);
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert_eq!(probe("127.0.0.1", free, Duration::from_secs(6))["state"], "refused");
        assert_eq!(probe("no-such-pc.invalid", 80, Duration::from_millis(500))["state"], "noname");
    }
}
