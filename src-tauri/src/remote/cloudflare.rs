//! Council Remote through a Cloudflare tunnel: whether `cloudflared` runs on this computer. Read-only;
//! the user creates the tunnel and the Access application in Cloudflare's dashboard and installs the
//! connector themselves.

use serde::Serialize;

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
pub struct Status {
    /// `cloudflared` was found (here or on the host, when Council runs in a distrobox).
    pub installed: bool,
    /// Its system service (`cloudflared.service`, as `cloudflared service install` sets up) is active.
    pub running: bool,
}

fn host_cmd(program: &str) -> tokio::process::Command {
    if std::path::Path::new("/usr/bin/distrobox-host-exec").exists() {
        let mut c = tokio::process::Command::new("/usr/bin/distrobox-host-exec");
        c.arg(program);
        c
    } else {
        tokio::process::Command::new(program)
    }
}

pub async fn status() -> Status {
    let installed = ["/usr/bin/cloudflared", "/usr/local/bin/cloudflared", "/home/linuxbrew/.linuxbrew/bin/cloudflared"]
        .iter()
        .any(|p| std::path::Path::new(p).exists() || std::path::Path::new(&format!("/run/host{p}")).exists());
    let mut c = host_cmd("systemctl");
    c.args(["is-active", "cloudflared"]).stdin(std::process::Stdio::null()).kill_on_drop(true);
    let running = matches!(tokio::time::timeout(std::time::Duration::from_secs(5), c.output()).await, Ok(Ok(o)) if String::from_utf8_lossy(&o.stdout).trim() == "active");
    Status { installed: installed || running, running }
}
