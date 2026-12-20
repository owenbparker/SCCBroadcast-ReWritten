//! Port of apps/rlhud/rlhud/tls.py: HTTPS for the overlay.
//!
//! VDO.Ninja cam links only play in a page the browser counts as secure:
//! https, or this PC's own http://localhost. The Observer Client's HUD window
//! shows the GFX PC's overlay from another PC, so the app also serves itself
//! over https, with a certificate it makes for itself (the HUD window
//! accepts it). The same files as the Python app's: certs/hud-cert.pem,
//! hud-key.pem and hud-cert-hosts.txt (made again when the PC's network
//! address changes), so either app uses the other's certificate.

use scc_core::log::Log;
use std::path::{Path, PathBuf};

/// `ensure_cert(folder, hosts)`: (cert path, key path) for this PC, made (or
/// remade) as needed. None if it can't be made.
pub fn ensure_cert(folder: &Path, hosts: &[String], log: &Log) -> Option<(PathBuf, PathBuf)> {
    let cert = folder.join("hud-cert.pem");
    let key = folder.join("hud-key.pem");
    let names = folder.join("hud-cert-hosts.txt");
    let mut hosts: Vec<String> = hosts.iter().filter(|h| !h.is_empty()).cloned().collect();
    hosts.sort();
    hosts.dedup();
    if let Ok(t) = std::fs::read_to_string(&names) {
        let saved: Vec<String> = t.split_whitespace().map(str::to_string).collect();
        if saved == hosts && cert.is_file() && key.is_file() {
            return Some((cert, key));
        }
    }
    match make(&hosts) {
        Ok((c, k)) => {
            let write = || -> std::io::Result<()> {
                std::fs::create_dir_all(folder)?;
                std::fs::write(&key, k)?;
                std::fs::write(&cert, c)?;
                std::fs::write(&names, hosts.join(" "))?;
                Ok(())
            };
            match write() {
                Ok(()) => Some((cert, key)),
                Err(e) => {
                    log.warn(format!("Can't save the https certificate: {}", e));
                    None
                }
            }
        }
        Err(e) => {
            log.warn(format!("Can't make an https certificate ({})", e));
            None
        }
    }
}

/// An ECDSA P-256 certificate for these hosts, signed by itself: (cert PEM, key PEM).
pub fn make(hosts: &[String]) -> Result<(String, String), String> {
    use rcgen::{CertificateParams, DistinguishedName, DnType, IsCa, KeyPair, SanType};
    let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(|e| e.to_string())?;
    let mut params = CertificateParams::new(Vec::<String>::new()).map_err(|e| e.to_string())?;
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "SCC VALORANT HUD");
    params.distinguished_name = dn;
    let mut alt = Vec::new();
    for h in hosts {
        match h.parse::<std::net::IpAddr>() {
            Ok(ip) => alt.push(SanType::IpAddress(ip)),
            Err(_) => alt.push(SanType::DnsName(h.clone().try_into().map_err(|e: rcgen::Error| e.to_string())?)),
        }
    }
    params.subject_alt_names = alt;
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + time::Duration::days(3650);
    params.is_ca = IsCa::ExplicitNoCa;
    let mut serial = [0u8; 16];
    rand::Rng::fill(&mut rand::rng(), &mut serial[..]);
    serial[0] &= 0x7f;
    params.serial_number = Some(rcgen::SerialNumber::from_slice(&serial));
    let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
    Ok((cert.pem(), key.serialize_pem()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // (as the League HUD's test_cams.py HttpsTests: the same tls.py, its own name)
    #[test]
    fn certificate_made_once_and_remade_for_a_new_address() {
        let d = tempfile::tempdir().unwrap();
        let log = scc_core::log::get("rlhud-test");
        let h = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (cert, _key) = ensure_cert(d.path(), &h(&["localhost", "127.0.0.1", "192.168.2.40"]), &log).unwrap();
        let first = std::fs::read(&cert).unwrap();
        let again = ensure_cert(d.path(), &h(&["192.168.2.40", "localhost", "127.0.0.1"]), &log).unwrap().0;
        assert_eq!(std::fs::read(again).unwrap(), first);
        let other = ensure_cert(d.path(), &h(&["localhost", "127.0.0.1", "10.0.0.5"]), &log).unwrap().0;
        assert_ne!(std::fs::read(other).unwrap(), first);
    }
}
