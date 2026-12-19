//! Port of apps/gfxengine/gfxengine/discover.py: finding GFX Engines on the
//! network.
//!
//! Each engine that allows the network says so every few seconds with a UDP
//! broadcast on DISCOVERY_PORT ({"app": "scc-gfx-engine", "name", "port"}),
//! and listens for the others'. Where broadcasts don't get through, scan()
//! tries every address on this PC's own networks on the engine's port.

use crate::config::DISCOVERY_PORT;
use crate::py::{self, g};
use parking_lot::Mutex;
use scc_shared::enginelink::Event;
use scc_shared::netpeers;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const APP: &str = "scc-gfx-engine";

/// This PC's IPv4 addresses on private networks. (Asked for by every state
/// the pages get: kept 5 s, the Python looked them up each time.)
pub fn own_addresses() -> Vec<String> {
    static CACHE: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);
    let mut c = CACHE.lock();
    if let Some((at, v)) = c.as_ref() {
        if at.elapsed() < Duration::from_secs(5) {
            return v.clone();
        }
    }
    let v = netpeers::own_addresses();
    *c = Some((Instant::now(), v.clone()));
    v
}

pub type InfoFn = Arc<dyn Fn() -> Value + Send + Sync>;

pub struct Beacon {
    info: InfoFn,
    /// "ip:port" -> {"ip", "port", "name", "version", "url", "seen"} (in the order first seen)
    seen: Mutex<Vec<(String, Value)>>,
    stop: Event,
}

impl Beacon {
    /// info() -> {"name", "port", "network", "version", "address"}: what to announce.
    pub fn start(info: InfoFn) -> Arc<Beacon> {
        let b = Arc::new(Beacon { info, seen: Mutex::new(vec![]), stop: Event::default() });
        let w = Arc::downgrade(&b);
        std::thread::Builder::new().name("gfx-beacon-listen".into()).spawn(move || Beacon::listen(w)).ok();
        let w = Arc::downgrade(&b);
        std::thread::Builder::new().name("gfx-beacon".into()).spawn(move || Beacon::announce(w)).ok();
        b
    }

    pub fn stop(&self) {
        self.stop.set();
    }

    pub fn engines(&self) -> Vec<Value> {
        let now = scc_core::util::now();
        let s = self.seen.lock();
        let mut out: Vec<Value> = s.iter().filter(|(_, e)| now - py::f64_of(g(e, "seen")) < 15.0).map(|(_, e)| e.clone()).collect();
        out.sort_by(|a, b| py::pystr(g(a, "name")).cmp(&py::pystr(g(b, "name"))));
        out
    }

    pub fn add(&self, ip: &str, port: &Value, name: &Value, version: &Value) {
        let key = format!("{}:{}", ip, py::pystr(port));
        let e = json!({"ip": ip, "port": port, "name": name, "version": version,
                       "url": format!("http://{}:{}", ip, py::pystr(port)), "seen": scc_core::util::now()});
        let mut s = self.seen.lock();
        match s.iter_mut().find(|(k, _)| *k == key) {
            Some(x) => x.1 = e,
            None => s.push((key, e)),
        }
    }

    fn announce(w: std::sync::Weak<Beacon>) {
        let mut ticks: u64 = 0;
        loop {
            let Some(me) = w.upgrade() else { return };
            if me.stop.wait(3.0) {
                return;
            }
            let info = (me.info)();
            if !py::truthy(g(&info, "network")) {
                continue;
            }
            let msg = scc_core::pyjson::dumps(&json!({"app": APP, "name": info["name"], "port": info["port"],
                                                      "version": info.get("version").cloned().unwrap_or(json!(""))}));
            let address = py::or_str(g(&info, "address"));
            let _ = (|| -> std::io::Result<()> {
                let bind = if address.is_empty() { "0.0.0.0:0".to_string() } else { format!("{}:0", address) };
                let s = std::net::UdpSocket::bind(bind)?;
                s.set_broadcast(true)?;
                s.send_to(msg.as_bytes(), ("255.255.255.255", DISCOVERY_PORT))?;
                Ok(())
            })();
            // Broadcasts stop at the router: the PCs on other VLANs saved in
            // Settings > Network are told straight (every 15 s is plenty).
            ticks += 1;
            if ticks % 5 == 1 {
                let pcs = netpeers::single_pcs();
                if !pcs.is_empty() {
                    if let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0") {
                        for ip in pcs {
                            let _ = s.send_to(msg.as_bytes(), (ip.as_str(), DISCOVERY_PORT));
                        }
                    }
                }
            }
        }
    }

    fn listen(w: std::sync::Weak<Beacon>) {
        use socket2::{Domain, Protocol, Socket, Type};
        let sock = match (|| -> std::io::Result<Socket> {
            let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
            s.set_reuse_address(true)?;
            let addr: std::net::SocketAddr = format!("0.0.0.0:{}", DISCOVERY_PORT).parse().unwrap();
            s.bind(&addr.into())?;
            s.set_read_timeout(Some(Duration::from_secs(1)))?;
            Ok(s)
        })() {
            Ok(s) => std::net::UdpSocket::from(s),
            Err(_) => return, // another engine on this PC is listening; the scan still works
        };
        let mut mine = own_addresses();
        mine.push("127.0.0.1".into());
        let mut buf = [0u8; 2048];
        loop {
            let Some(me) = w.upgrade() else { return };
            if me.stop.is_set() {
                return;
            }
            drop(me);
            let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
            let Some(me) = w.upgrade() else { return };
            let Ok(msg) = scc_core::pyjson::loads(&String::from_utf8_lossy(&buf[..n])) else { continue };
            if g(&msg, "app").as_str() != Some(APP) {
                continue;
            }
            let ip = from.ip().to_string();
            let port = py::int_or(g(&msg, "port"), 0).unwrap_or(0);
            if mine.contains(&ip) && Some(port) == (me.info)().get("port").and_then(Value::as_i64) {
                continue; // ourselves
            }
            let name = match msg.get("name") {
                Some(v) => py::cut(&py::str_any(v), 60),
                None => py::cut(&ip, 60),
            };
            let version = msg.get("version").map(py::str_any).unwrap_or_default();
            me.add(&ip, &json!(port), &json!(name), &json!(version));
        }
    }
}

/// Engines answering on port on this PC's networks (each /24), or on the one
/// network only. Each: {"ip", "port", **hello}.
pub fn scan(port: u16, only: &str) -> Vec<Value> {
    let mine = own_addresses();
    let own: Vec<String> = if only.is_empty() { mine.clone() } else { vec![only.to_string()] };
    let candidates = netpeers::candidates(Some(&own), &mine);
    let open = par_map(&candidates, 128, |ip| {
        let Ok(addr) = format!("{}:{}", ip, port).parse::<std::net::SocketAddr>() else { return false };
        std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(350)).is_ok()
    });
    let open_ips: Vec<String> = candidates.iter().zip(open).filter(|(_, ok)| *ok).map(|(ip, _)| ip.clone()).collect();
    let found = par_map(&open_ips, 128, |ip| {
        let body = scc_shared::enginelink::http_get(&format!("http://{}:{}/api/hello", ip, port), 2.0).ok()?;
        let hello = scc_shared::enginelink::loads(&body).ok()?;
        if g(&hello, "app").as_str() != Some(APP) {
            return None;
        }
        let mut out = serde_json::Map::new();
        out.insert("ip".into(), json!(ip));
        out.insert("port".into(), json!(port));
        if let Some(o) = hello.as_object() {
            for (k, v) in o {
                out.insert(k.clone(), v.clone());
            }
        }
        Some(Value::Object(out))
    });
    found.into_iter().flatten().collect()
}

/// `f(x)` for every item, on up to `workers` threads, results in order.
pub fn par_map<T: Sync, R: Send + Default + Clone>(items: &[T], workers: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let out: Mutex<Vec<R>> = Mutex::new(vec![R::default(); items.len()]);
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..workers.min(items.len()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= items.len() {
                    break;
                }
                let r = f(&items[i]);
                out.lock()[i] = r;
            });
        }
    });
    out.into_inner()
}

