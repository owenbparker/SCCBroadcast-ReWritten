//! Port of apps/codhud/codhud/discover.py: finding the GFX PC's HUD on the
//! local network: every address on this PC's own networks is tried on the
//! HUD's port, and those answering as a HUD (not another observer) are
//! returned.

use crate::net;
use parking_lot::Mutex;
use scc_shared::netpeers;
use serde_json::{json, Value};
use std::time::Duration;

/// This PC's IPv4 addresses on private networks.
pub fn own_addresses() -> Vec<String> {
    netpeers::own_addresses()
}

/// `f(x)` for every item, on up to `workers` threads, results in order
/// (`ThreadPoolExecutor(max_workers=128).map`).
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

fn open(ip: &str, port: u16, timeout: f64) -> bool {
    let Ok(addr) = format!("{}:{}", ip, port).parse::<std::net::SocketAddr>() else { return false };
    std::net::TcpStream::connect_timeout(&addr, Duration::from_secs_f64(timeout)).is_ok()
}

fn state(ip: &str, port: u16) -> Result<Value, String> {
    let body = net::request(net::direct(false), "GET", &format!("http://{}:{}/api/state", ip, port), &[], None, 2.0)
        .map_err(|e| e.to_string())?;
    serde_json::from_slice(&body).map_err(|e| e.to_string())
}

/// `[{"ip", "url", "state"}]` of the PCs on this PC's networks (each /24)
/// whose /api/state at port passes `is_hud(state)`.
pub fn find_huds(port: u16, is_hud: &(dyn Fn(&Value) -> bool + Sync), timeout: f64, addresses: Option<Vec<String>>) -> Vec<Value> {
    let mut mine: Vec<String> = addresses.unwrap_or_else(own_addresses);
    mine.sort();
    mine.dedup();
    // (this PC's networks, then Settings > Network's other networks and PCs: other VLANs)
    let candidates = netpeers::candidates(Some(&mine), &mine);
    let ok = par_map(&candidates, 128, |ip| open(ip, port, timeout));
    let open_ips: Vec<String> = candidates.iter().zip(ok).filter(|(_, o)| *o).map(|(ip, _)| ip.clone()).collect();
    let hits = par_map(&open_ips, 128, |ip| match state(ip, port) {
        Ok(st) if is_hud(&st) => Some(json!({"ip": ip, "url": format!("http://{}:{}", ip, port), "state": st})),
        _ => None,
    });
    hits.into_iter().flatten().collect()
}
