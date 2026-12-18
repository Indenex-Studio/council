//! What Council Remote needs to know about Tailscale on this computer, from the `tailscale` CLI
//! (through `distrobox-host-exec` when Council runs in a distrobox). Read-only: Council never changes
//! Tailscale's settings or signs in; the user runs `tailscale serve` once.

use crate::state::AppState;
use serde::Serialize;
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
pub struct Status {
    /// The `tailscale` CLI was found.
    pub installed: bool,
    /// Tailscale is up and signed in.
    pub running: bool,
    /// "Running", "NeedsLogin", "Stopped", … or why it couldn't be read.
    pub state: String,
    /// This computer's tailnet name, e.g. `pc.tail1234.ts.net` (no trailing dot).
    pub dns_name: Option<String>,
    /// `tailscale serve` sends https://<dns_name>/ to Council's port.
    pub served: bool,
}

fn cache() -> &'static Mutex<Option<String>> {
    static C: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

/// The last tailnet name seen (for the Host check).
pub fn dns_name() -> Option<String> {
    cache().lock().unwrap_or_else(|p| p.into_inner()).clone()
}

fn command(args: &[&str]) -> Option<tokio::process::Command> {
    let on_path = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).any(|d| d.join("tailscale").is_file())).unwrap_or(false);
    let mut c = if on_path {
        tokio::process::Command::new("tailscale")
    } else if std::path::Path::new("/usr/bin/distrobox-host-exec").exists() && std::path::Path::new("/run/host/usr/bin/tailscale").exists() {
        let mut c = tokio::process::Command::new("/usr/bin/distrobox-host-exec");
        c.arg("tailscale");
        c
    } else {
        return None;
    };
    c.args(args).stdin(std::process::Stdio::null()).kill_on_drop(true);
    Some(c)
}

async fn run(args: &[&str]) -> Option<(bool, String)> {
    let mut c = command(args)?;
    let out = tokio::time::timeout(std::time::Duration::from_secs(10), c.output()).await.ok()?.ok()?;
    let text = if out.stdout.is_empty() { String::from_utf8_lossy(&out.stderr).into_owned() } else { String::from_utf8_lossy(&out.stdout).into_owned() };
    Some((out.status.success(), text))
}

/// Parse `tailscale status --json`: (backend state, this computer's DNS name).
pub fn parse_status(json: &str) -> (String, Option<String>) {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    let state = v["BackendState"].as_str().unwrap_or("").to_string();
    let name = v["Self"]["DNSName"].as_str().map(|n| n.trim_end_matches('.').to_string()).filter(|n| !n.is_empty());
    (state, name)
}

/// Whether `tailscale serve status --json` proxies to this port on localhost.
pub fn serves_port(json: &str, port: u16) -> bool {
    [format!("127.0.0.1:{port}"), format!("localhost:{port}")].iter().any(|p| json.contains(&format!("{p}\"")) || json.contains(&format!("{p}/")))
}

pub async fn refresh(st: &AppState) -> Status {
    let port = st.settings().remote_port;
    let Some((ok, text)) = run(&["status", "--json"]).await else {
        return Status { state: "Tailscale isn't installed".into(), ..Default::default() };
    };
    let (state, dns) = if ok || text.trim_start().starts_with('{') { parse_status(&text) } else { (text.lines().next().unwrap_or("").to_string(), None) };
    let running = state == "Running";
    if running && dns.is_some() {
        *cache().lock().unwrap_or_else(|p| p.into_inner()) = dns.clone();
    }
    let served = running && run(&["serve", "status", "--json"]).await.map(|(_, t)| serves_port(&t, port)).unwrap_or(false);
    Status { installed: true, running, state: if state.is_empty() { "Not running".into() } else { state }, dns_name: dns, served }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status_and_serve() {
        let (s, n) = parse_status(r#"{"BackendState":"Running","Self":{"DNSName":"pc.tail1234.ts.net.","HostName":"pc"}}"#);
        assert_eq!((s.as_str(), n.as_deref()), ("Running", Some("pc.tail1234.ts.net")));
        assert_eq!(parse_status(r#"{"BackendState":"NeedsLogin","Self":{"DNSName":""}}"#), ("NeedsLogin".into(), None));
        let serve = r#"{"TCP":{"443":{"HTTPS":true}},"Web":{"pc.tail1234.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:47613"}}}}}"#;
        assert!(serves_port(serve, 47613));
        assert!(!serves_port(serve, 4761));
        assert!(!serves_port("{}", 47613));
    }
}
