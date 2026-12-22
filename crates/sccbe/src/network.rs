//! Port of sccbe/network.py: Settings > Network: connecting SCC Broadcast
//! Engine PCs on different networks (VLANs), and saying plainly what's in
//! the way when they can't.
//!
//! - Other networks and PCs (settings "other_networks", scc_shared netpeers).
//! - This PC: its addresses, and for each part whether other PCs can reach it.
//! - Check another PC: tries every port SCC Broadcast Engine uses there.
//! - Windows Firewall: the rules for this app, and a button that allows it
//!   on every network, from any address.
//! - Game HUDs are opened to the network once each (allow_network, before
//!   they start); switching one back to "this PC only" afterwards sticks.

use crate::config::Settings;
use crate::log::log;
use crate::parts::{self, Part};
use scc_core::pyjson;
use scc_shared::netpeers;
use serde_json::{json, Value};
use std::time::Duration;

/// Every port another SCC Broadcast Engine PC may use on this one: (port, what, part key or "").
pub const PORTS: [(u16, &str, &str); 21] = [
    (8771, "SCC Broadcast Engine (finding PCs, run of show, browser control)", ""),
    (8782, "GFX Engine (HUDs connect here, Control, Companion, Send to engine)", "engine"),
    (8777, "League of Legends HUD", "lol"),
    (8787, "League of Legends HUD (https, cams)", "lol"),
    (8778, "VALORANT HUD (observer PC, overlay)", "val"),
    (8788, "VALORANT HUD (https, cams)", "val"),
    (8780, "Call of Duty HUD", "cod"),
    (8790, "Call of Duty HUD (https, cam links)", "cod"),
    (8781, "Rocket League HUD", "rl"),
    (8784, "Smash Ultimate HUD", "smash"),
    (8785, "Overwatch HUD", "ow"),
    (8786, "Rainbow Six Siege HUD", "r6"),
    (8796, "Rainbow Six Siege HUD (https, cam links)", "r6"),
    (8789, "EA SPORTS FC HUD (player cams)", "eafc"),
    (8802, "Counter-Strike 2 HUD", "cs2"),
    (8804, "Basketball", "bball"),
    (8805, "Football", "football"),
    (8806, "Soccer", "soccer"),
    (8807, "Baseball", "baseball"),
    (8808, "Volleyball", "volley"),
    (8809, "Hockey", "hockey"),
];
pub const UDP_PORT: u16 = 8783;
pub const GAMES: [&str; 15] = ["lol", "val", "cod", "rl", "smash", "ow", "r6", "eafc", "cs2", "bball", "football", "soccer", "baseball", "volley", "hockey"];
pub const RULE_NAME: &str = "SCC Broadcast Engine";

/// PORTS, without the parts this PC doesn't show.
fn ports() -> Vec<(u16, &'static str, &'static str)> {
    PORTS.into_iter().filter(|(_, _, key)| key.is_empty() || parts::shown().any(|p| p.key == *key)).collect()
}

/// For IT: what has to be let through between the VLANs.
pub fn ports_text() -> String {
    let tcp: Vec<String> = ports().iter().map(|(p, _, _)| p.to_string()).collect();
    format!(
        "TCP {} (and {} UDP, optional) both ways between the networks the SCC Broadcast Engine PCs are on",
        tcp.join(", "),
        UDP_PORT
    )
}

// --- other networks and PCs ------------------------------------------------------

pub fn add_other(settings: &Settings, text: &Value) -> Result<String, String> {
    let entry = netpeers::parse(&pyjson::py_str(text))?;
    let mut have: Vec<Value> = settings.key("other_networks").as_array().cloned().unwrap_or_default();
    if !have.contains(&Value::String(entry.clone())) {
        have.push(Value::String(entry.clone()));
        settings.update(&json!({"other_networks": have})).map_err(|e| crate::net::py_oserror(&e))?;
        log(format!("Network: will also look for PCs on {}", entry), "info");
    }
    Ok(entry)
}

pub fn remove_other(settings: &Settings, text: &str) -> Result<(), String> {
    let have: Vec<Value> = settings
        .key("other_networks")
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.as_str() != Some(text))
        .collect();
    settings.update(&json!({"other_networks": have})).map_err(|e| crate::net::py_oserror(&e))?;
    Ok(())
}

/// Each of this PC's networks as x.y.z.0/24, to type on the other PCs.
pub fn suggest(addresses: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for a in addresses {
        let parts: Vec<&str> = a.split('.').take(3).collect();
        let net = format!("{}.0/24", parts.join("."));
        if !out.contains(&net) {
            out.push(net);
        }
    }
    out
}

// --- this PC -------------------------------------------------------------------

/// Each running part: can other PCs reach it? (tried on this PC's own
/// network address, so a part listening on 127.0.0.1 only shows up)
pub fn this_pc(ros_listening: bool) -> Vec<Value> {
    let mine = netpeers::own_addresses();
    let ip = mine.first().cloned();
    let reach = |port: u16| ip.as_deref().map(|ip| crate::net::reachable(ip, port, 0.6)).unwrap_or(false);
    let mut rows = vec![json!({"key": "", "title": "SCC Broadcast Engine", "port": crate::rosnet::NET_PORT,
                               "running": ros_listening, "open": ros_listening && reach(crate::rosnet::NET_PORT),
                               "can_share": false})];
    for part in parts::shown() {
        if part.key == "builder" || part.key == "stream" {
            continue; // (on this PC only, by design)
        }
        let running = part.status() == "on";
        let port = part.port();
        rows.push(json!({"key": part.key, "title": format!("{}{}", part.title, if part.key == "engine" { "" } else { " HUD" }),
                         "port": port, "running": running, "open": running && reach(port),
                         "can_share": GAMES.contains(&part.key)}));
    }
    rows
}

pub fn status(settings: &Settings, ros_listening: bool) -> Value {
    let mine = netpeers::own_addresses();
    json!({"hostname": netpeers::hostname(), "addresses": mine, "suggest": suggest(&mine),
           "other_networks": settings.key("other_networks").as_array().cloned().unwrap_or_default(),
           "parts": this_pc(ros_listening),
           "ports": ports().iter().map(|(p, w, _)| json!({"port": p, "what": w})).collect::<Vec<_>>(),
           "udp": UDP_PORT, "ports_text": ports_text(), "windows": cfg!(windows)})
}

/// Let other PCs read a game HUD (its "Let other PCs on the network read the HUD").
pub fn share(key: &str, on: bool) -> Result<(), String> {
    let part = parts::by_key(key).filter(|_| GAMES.contains(&key));
    let Some(part) = part else { return Err("Only a game HUD can be opened to the network here".into()) };
    if part.status() != "on" {
        return Err(format!("{} isn't running", part.title));
    }
    crate::net::post_json(&format!("http://127.0.0.1:{}/api/network", part.port()), &json!({"enabled": on, "on": on}), 4.0)
        .map_err(|e| match e.code() {
            Some(c) => format!("HTTP Error {}: {}", c, reason(c)),
            None => format!("<urlopen error {}>", e),
        })?;
    log(
        format!("Network: {} HUD {}", part.title, if on { "can now be reached from other PCs" } else { "is now on this PC only" }),
        "info",
    );
    Ok(())
}

fn reason(code: u16) -> &'static str {
    match code {
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "",
    }
}

/// Before a game HUD starts the first time with this version: its "Let
/// other PCs on the network read the HUD" goes on (only that one setting),
/// once per HUD.
pub fn open_once(settings: &Settings, part: &Part) -> Result<bool, String> {
    if !GAMES.contains(&part.key) {
        return Ok(false);
    }
    let mut done: Vec<Value> = settings.key("network_opened").as_array().cloned().unwrap_or_default();
    if done.contains(&Value::String(part.key.into())) {
        return Ok(false);
    }
    let path = crate::config::data_dir().join(part.def.folder).join("config.json");
    let mut data = json!({});
    if path.exists() {
        let Some(d) = std::fs::read_to_string(&path).ok().and_then(|t| pyjson::loads(&t).ok()) else {
            return Ok(false); // (unreadable: leave it alone, the HUD deals with it)
        };
        if !d.is_object() {
            return Ok(false);
        }
        data = d;
    }
    let changed = !data.get("allow_network").map(pyjson::truthy).unwrap_or(false);
    if changed {
        data["allow_network"] = json!(true);
        let r = (|| -> std::io::Result<()> {
            std::fs::create_dir_all(path.parent().unwrap())?;
            let mut tmp = path.as_os_str().to_owned();
            tmp.push(".tmp");
            std::fs::write(&tmp, pyjson::dumps_indent(&data, 2))?;
            scc_core::safefile::replace(std::path::Path::new(&tmp), &path)
        })();
        r.map_err(|e| crate::net::py_oserror(&e))?;
        log(format!("Network: other PCs can now reach the {} HUD (Settings > Network)", part.title), "info");
    }
    done.push(Value::String(part.key.into()));
    settings.update(&json!({"network_opened": done})).map_err(|e| crate::net::py_oserror(&e))?;
    Ok(changed)
}

// --- another PC --------------------------------------------------------------------

/// What answers at host:port (a name for the results), or "".
fn hello(host: &str, port: u16) -> String {
    let path = match port {
        8771 => "/api/ros/hello",
        8782 => "/api/hello",
        _ => "/api/state",
    };
    let Ok(r) = crate::net::open(crate::net::direct(), "GET", &format!("http://{}:{}{}", host, port, path), crate::net::Send::None, &[], 2.0)
    else {
        return String::new();
    };
    let Ok(b) = r.bytes(200000) else { return String::new() };
    let Ok(data) = crate::net::json_of(&b) else { return String::new() };
    if !data.is_object() {
        return String::new();
    }
    let name = data.get("name").filter(|v| pyjson::truthy(v)).cloned().or_else(|| data.get("app").and_then(|a| a.get("name")).filter(|v| pyjson::truthy(v)).cloned());
    name.map(|n| pyjson::py_str(&n)).unwrap_or_default().chars().take(60).collect()
}

fn net24(ip: &str) -> String {
    ip.split('.').take(3).collect::<Vec<_>>().join(".")
}

/// Every SCC Broadcast Engine port on another PC: [{port, what, state, detail}] and a summary.
pub fn check(host: &str) -> Result<Value, String> {
    let host = netpeers::parse(host)?;
    if netpeers::is_network(&host) {
        return Err("Type one PC's address or name to check (e.g. 10.230.2.15)".into());
    }
    let Some(ip) = netpeers::resolve(&host, Duration::from_secs(2)) else {
        return Ok(json!({"host": host, "ip": null, "results": [], "verdict": "noname",
            "summary": format!("Couldn't find a PC called {}. Try its address (e.g. 10.230.2.15) instead: names often don't work across VLANs.", host)}));
    };
    let ports = ports();
    let answers = crate::rosnet::pool_map(&ports, ports.len(), |p| netpeers::probe(&ip, p.0, Duration::from_secs_f64(4.5)));
    let mut results = vec![];
    for ((port, what, key), a) in ports.iter().zip(answers) {
        let state = a["state"].as_str().unwrap_or("").to_string();
        let name = if state == "open" && (*port == 8771 || *port == 8782) { hello(&ip, *port) } else { String::new() };
        results.push(json!({"port": port, "what": what, "key": key, "state": state, "ms": a.get("ms").cloned().unwrap_or(Value::Null),
                            "detail": a.get("detail").filter(|v| pyjson::truthy(v)).map(pyjson::py_str).unwrap_or_default(), "name": name}));
    }
    let states: std::collections::HashSet<&str> = results.iter().map(|r| r["state"].as_str().unwrap_or("")).collect();
    let app = &results[0];
    let mine = netpeers::own_addresses();
    let same = mine.iter().any(|m| net24(m) == net24(&ip));
    let (verdict, summary) = if states.len() == 1 && states.contains("timeout") {
        ("blocked", format!(
            "Nothing at {} answered on any port. Either SCC Broadcast Engine isn't open there, the PC is off, {}",
            ip,
            if same {
                "or Windows Firewall on that PC is blocking it (open Settings > Network there and press Allow through Windows Firewall).".to_string()
            } else {
                format!("or the network between this PC's VLAN and that one doesn't let it through. If the app is open there and its Windows Firewall is allowed, IT needs to allow {}.", ports_text())
            }
        ))
    } else if app["state"] == "open" {
        let refused: Vec<String> = results[1..].iter().filter(|r| r["state"] == "refused").map(|r| r["port"].to_string()).collect();
        let blocked: Vec<String> =
            results[1..].iter().filter(|r| r["state"] != "open" && r["state"] != "refused").map(|r| r["port"].to_string()).collect();
        let an = app["name"].as_str().unwrap_or("");
        let mut s = format!("Connected to {}. ", if an.is_empty() { ip.as_str() } else { an });
        if refused.is_empty() && blocked.is_empty() {
            s.push_str("Every part answers.");
        }
        if !refused.is_empty() {
            s.push_str(&format!(
                "Nothing listening on {}: those parts are off there, or set to that PC only (Settings > Network there: Let other PCs connect). ",
                refused.join(", ")
            ));
        }
        if !blocked.is_empty() {
            s.push_str(&format!(
                "Blocked: {}. The network between the VLANs (or that PC's firewall) isn't letting those ports through: IT needs to allow them.",
                blocked.join(", ")
            ));
        }
        ("ok", s.trim().to_string())
    } else if app["state"] == "refused" {
        ("not_running", format!("{} answered, but SCC Broadcast Engine isn't open there (or is an older version). Open or update it on that PC.", ip))
    } else {
        ("partly", format!(
            "Some ports on {} answer and some don't: the network (or that PC's firewall) is letting only some through. IT needs to allow {}.",
            ip,
            ports_text()
        ))
    };
    Ok(json!({"host": host, "ip": ip, "results": results, "verdict": verdict, "summary": summary, "same_network": same}))
}

// --- Windows Firewall --------------------------------------------------------------

fn exe() -> String {
    if crate::config::frozen() {
        std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
    } else {
        String::new()
    }
}

#[cfg(windows)]
fn ps(script: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| crate::net::py_oserror(&e))?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg_attr(not(windows), allow(dead_code))]
fn as_list(v: Option<&Value>) -> Vec<Value> {
    match v {
        Some(Value::Array(a)) => a.clone(),
        Some(o @ Value::Object(_)) => vec![o.clone()],
        _ => vec![],
    }
}

/// The verdict from the rules and the networks (Windows' answers).
pub fn firewall_verdict(exe: &str, rules: &[Value], profiles: &[Value]) -> (&'static str, String) {
    let low = |v: &Value, k: &str| pyjson::py_str(v.get(k).unwrap_or(&Value::Null)).to_lowercase();
    let on: Vec<&Value> = rules.iter().filter(|r| low(r, "enabled") == "true").collect();
    let blocks = on.iter().filter(|r| low(r, "action") == "block").count();
    let mut covered: std::collections::HashSet<String> = Default::default();
    for r in on.iter().filter(|r| low(r, "action") == "allow") {
        let p = match r.get("profile") {
            None | Some(Value::Null) => String::new(),
            Some(v) => pyjson::py_str(v).to_lowercase(),
        };
        if p == "any" || p.is_empty() {
            covered.extend(["domain", "private", "public"].iter().map(|s| s.to_string()));
        } else {
            covered.extend(p.split(',').map(|x| x.trim().to_string()));
        }
    }
    let mut missing: Vec<String> = profiles
        .iter()
        .map(|p| match low(p, "category").as_str() {
            "domainauthenticated" => "domain",
            "private" => "private",
            _ => "public",
        })
        .map(str::to_string)
        .filter(|x| !covered.contains(x))
        .collect();
    missing.sort();
    missing.dedup();
    if exe.is_empty() {
        ("source", "Running from source: Windows Firewall rules are for the installed app.".into())
    } else if blocks > 0 {
        ("blocked", "Windows Firewall is BLOCKING SCC Broadcast Engine (someone pressed Cancel when Windows asked). Press Allow through Windows Firewall.".into())
    } else if !missing.is_empty() {
        ("missing", format!("Windows Firewall doesn't let other PCs in on this PC's {} network. Press Allow through Windows Firewall.", missing.join(" / ")))
    } else {
        ("ok", "Windows Firewall lets other PCs reach SCC Broadcast Engine.".into())
    }
}

/// {"rules": [{name, enabled, action, profile}], "profiles": [{name, category}], "verdict", "text"}.
pub fn firewall_status() -> Value {
    #[cfg(not(windows))]
    {
        json!({"available": false, "text": "Windows Firewall is only on Windows."})
    }
    #[cfg(windows)]
    {
        let exe = exe();
        let prog = exe.replace('\'', "''");
        let rules_ps = if exe.is_empty() {
            "$r=@();".to_string()
        } else {
            format!("$r=@(Get-NetFirewallApplicationFilter -Program '{}' | Get-NetFirewallRule | Where-Object {{$_.Direction -eq 'Inbound'}} | ForEach-Object {{@{{name=$_.DisplayName;enabled=\"$($_.Enabled)\";action=\"$($_.Action)\";profile=\"$($_.Profile)\"}}}});", prog)
        };
        let script = format!(
            "$ErrorActionPreference='SilentlyContinue';{}$c=@(Get-NetConnectionProfile | ForEach-Object {{@{{name=$_.InterfaceAlias;category=\"$($_.NetworkCategory)\"}}}});@{{rules=$r;profiles=$c}} | ConvertTo-Json -Depth 4 -Compress",
            rules_ps
        );
        let data = match ps(&script).and_then(|t| {
            let t = if t.is_empty() { "{}".to_string() } else { t };
            pyjson::loads(&t).map_err(|e| e.to_string())
        }) {
            Ok(d) => d,
            Err(e) => return json!({"available": true, "error": e, "text": "Couldn't read Windows Firewall's rules."}),
        };
        let rules = as_list(data.get("rules"));
        let profiles = as_list(data.get("profiles"));
        let (verdict, text) = firewall_verdict(&exe, &rules, &profiles);
        json!({"available": true, "exe": exe, "rules": rules, "profiles": profiles, "verdict": verdict, "text": text})
    }
}

/// Allow this app through Windows Firewall on every network, from any
/// address (Windows asks for administrator rights). Old rules for the app
/// (a Block made by pressing Cancel) are taken out first.
pub fn firewall_fix() -> Result<Value, String> {
    #[cfg(not(windows))]
    {
        let _ = (exe(), RULE_NAME);
        Err("Windows Firewall is only on Windows".into())
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let exe = exe();
        if exe.is_empty() {
            return Err("Running from source: allow SCCBroadcastEngine.exe in Windows Firewall yourself".into());
        }
        let cmd = format!(
            "netsh advfirewall firewall delete rule name=all dir=in program=\"{exe}\" & netsh advfirewall firewall add rule name=\"{RULE_NAME}\" dir=in action=allow program=\"{exe}\" enable=yes profile=any remoteip=any"
        );
        let arg = format!("/c {}", cmd);
        let script = format!(
            "$p=Start-Process -FilePath cmd.exe -ArgumentList '{}' -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode",
            arg.replace('\'', "''")
        );
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .creation_flags(0x0800_0000)
            .output()
            .map_err(|e| crate::net::py_oserror(&e))?;
        if !out.status.success() && String::from_utf8_lossy(&out.stderr).to_lowercase().contains("canceled") {
            return Err("Windows needs administrator rights for this: press Yes when it asks".into());
        }
        std::thread::sleep(Duration::from_millis(500));
        log("Network: allowed SCC Broadcast Engine through Windows Firewall (every network, any address)", "info");
        Ok(firewall_status())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggest_and_ports() {
        assert_eq!(suggest(&["10.0.1.5".into(), "10.0.1.9".into(), "192.168.2.4".into()]), ["10.0.1.0/24", "192.168.2.0/24"]);
        assert!(ports_text().starts_with("TCP 8771, 8782, 8777"));
        assert!(ports_text().contains("(and 8783 UDP, optional)"));
    }

    #[test]
    fn firewall_verdicts() {
        let allow_any = json!({"name": "x", "enabled": "True", "action": "Allow", "profile": "Any"});
        let block = json!({"name": "x", "enabled": "True", "action": "Block", "profile": "Any"});
        let private_only = json!({"name": "x", "enabled": "True", "action": "Allow", "profile": "Private"});
        let public_net = json!({"name": "Ethernet", "category": "Public"});
        assert_eq!(firewall_verdict("", &[], &[]).0, "source");
        assert_eq!(firewall_verdict("C:\\a.exe", std::slice::from_ref(&allow_any), std::slice::from_ref(&public_net)).0, "ok");
        assert_eq!(firewall_verdict("C:\\a.exe", &[allow_any, block], &[]).0, "blocked");
        let (v, t) = firewall_verdict("C:\\a.exe", &[private_only], &[public_net]);
        assert_eq!(v, "missing");
        assert!(t.contains("this PC's public network"));
    }

    #[test]
    fn open_once_only_once() {
        let d = tempfile::tempdir().unwrap();
        let s = Settings::open(d.path().join("settings.json"));
        let part = parts::by_key("eafc").unwrap();
        let prev = std::env::var("SCCBE_DATA").ok();
        std::env::set_var("SCCBE_DATA", d.path());
        std::fs::create_dir_all(d.path().join("eafchud")).unwrap();
        std::fs::write(d.path().join("eafchud/config.json"), r#"{"x": 1}"#).unwrap();
        assert!(open_once(&s, part).unwrap());
        let c = pyjson::loads(&std::fs::read_to_string(d.path().join("eafchud/config.json")).unwrap()).unwrap();
        assert_eq!(c, json!({"x": 1, "allow_network": true}));
        assert_eq!(s.get()["network_opened"], json!(["eafc"]));
        std::fs::write(d.path().join("eafchud/config.json"), r#"{"allow_network": false}"#).unwrap();
        assert!(!open_once(&s, part).unwrap()); // switched back: it sticks
        assert!(!open_once(&s, parts::by_key("engine").unwrap()).unwrap());
        match prev {
            Some(p) => std::env::set_var("SCCBE_DATA", p),
            None => std::env::remove_var("SCCBE_DATA"),
        }
    }
}
