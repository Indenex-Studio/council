//! Open a page or file with the desktop's own app, and say so when that fails.
//!
//! In a Distrobox, `xdg-open` can be a link to `distrobox-host-exec`, which runs the host's `xdg-open`
//! without the desktop's variables. That one then finds no desktop, looks for text browsers only and
//! ends with 3. So Council calls `host-spawn`, the helper behind it, and names the variables to pass on.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// `xdg-open` normally ends at once. Without a known desktop it can stay for as long as the browser runs.
const WAIT: Duration = Duration::from_secs(5);

/// What the host's `xdg-open` and the app it starts need to find the desktop.
const DESKTOP: [&str; 7] =
    ["DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY", "XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE", "KDE_FULL_SESSION", "KDE_SESSION_VERSION"];

#[derive(Debug, PartialEq)]
struct Opener {
    program: PathBuf,
    args: Vec<OsString>,
    env: Vec<(&'static str, String)>,
}

/// The host's place for something under `/run`, as the box sees it.
fn on_host(path: &str) -> String {
    if path.starts_with("/run/host/") { path.into() } else { format!("/run/host{path}") }
}

fn opener(target: &OsStr, xdg_open: Option<PathBuf>, host_spawn: Option<PathBuf>, var: impl Fn(&str) -> Option<String>) -> Result<Opener, String> {
    let xdg_open = xdg_open.ok_or("xdg-open isn't installed")?;
    let to_host = xdg_open.canonicalize().is_ok_and(|p| p.file_name().is_some_and(|n| n == "distrobox-host-exec"));
    if !to_host {
        return Ok(Opener { program: xdg_open, args: vec![target.into()], env: vec![] });
    }
    // Without it, distrobox-host-exec would install it with sudo. Council never sets that off.
    let program = host_spawn.ok_or("this box has no host-spawn, which Council needs to reach your browser")?;
    let var = |name: &str| var(name).filter(|v| !v.is_empty());
    let mut args: Vec<OsString> = vec!["--no-pty".into()];
    let names: Vec<&str> = DESKTOP.into_iter().filter(|n| var(n).is_some()).collect();
    if !names.is_empty() {
        args.extend(["--env".into(), names.join(",").into()]);
    }
    args.extend(["xdg-open".into(), target.into()]);
    // The host's session bus, the way distrobox-host-exec finds it.
    let runtime = var("XDG_RUNTIME_DIR").unwrap_or_else(|| format!("/run/user/{}", unsafe { libc::getuid() }));
    let bus = var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_else(|| format!("unix:path={runtime}/bus"));
    let bus = bus.strip_prefix("unix:path=").map(|p| format!("unix:path={}", on_host(p))).unwrap_or(bus);
    Ok(Opener { program, args, env: vec![("XDG_RUNTIME_DIR", on_host(&runtime)), ("DBUS_SESSION_BUS_ADDRESS", bus)] })
}

/// Open a checked address or a file. The target is one argument, never part of a shell command.
pub async fn open(target: impl AsRef<OsStr>) -> Result<(), String> {
    let which = |p: &str| crate::paths::which(p);
    run(opener(target.as_ref(), which("xdg-open"), which("host-spawn"), |n| std::env::var(n).ok())?, WAIT).await
}

async fn run(o: Opener, wait: Duration) -> Result<(), String> {
    let name = o.program.file_name().unwrap_or(o.program.as_os_str()).to_string_lossy().into_owned();
    let mut child = tokio::process::Command::new(&o.program)
        .args(&o.args)
        .envs(o.env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{name} didn't start ({e})"))?;
    match tokio::time::timeout(wait, child.wait()).await {
        Ok(Ok(s)) if !s.success() => Err(format!("your desktop couldn't open it ({name}: {s})")),
        Ok(Err(e)) => Err(format!("{name}: {e}")),
        // Opened, or still running as the browser itself. Dropping the handle doesn't end it.
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://github.com/a/b/issues/1?x=$(id)&y";

    fn box_with_link(dir: &Path) -> PathBuf {
        std::fs::write(dir.join("distrobox-host-exec"), "").unwrap();
        std::os::unix::fs::symlink(dir.join("distrobox-host-exec"), dir.join("xdg-open")).unwrap();
        dir.join("xdg-open")
    }

    #[test]
    fn a_box_passes_the_desktop_on_to_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let var = |n: &str| match n {
            "DISPLAY" => Some(":0".into()),
            "WAYLAND_DISPLAY" => Some("wayland-1".into()),
            "XDG_CURRENT_DESKTOP" => Some("KDE".into()),
            "XAUTHORITY" => Some(String::new()),
            "XDG_RUNTIME_DIR" => Some("/run/user/1000".into()),
            "DBUS_SESSION_BUS_ADDRESS" => Some("unix:path=/run/user/1000/bus".into()),
            _ => None,
        };
        let o = opener(URL.as_ref(), Some(box_with_link(dir.path())), Some("/usr/bin/host-spawn".into()), var).unwrap();
        assert_eq!(o.program, Path::new("/usr/bin/host-spawn"));
        assert_eq!(o.args, ["--no-pty", "--env", "DISPLAY,WAYLAND_DISPLAY,XDG_CURRENT_DESKTOP", "xdg-open", URL]);
        assert_eq!(o.env, [("XDG_RUNTIME_DIR", "/run/host/run/user/1000".into()), ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/host/run/user/1000/bus".into())]);
        assert_eq!(on_host("/run/host/run/user/1000"), "/run/host/run/user/1000");
    }

    #[test]
    fn a_box_without_the_helper_never_reaches_its_installer() {
        let dir = tempfile::tempdir().unwrap();
        let e = opener(URL.as_ref(), Some(box_with_link(dir.path())), None, |_| None).unwrap_err();
        assert!(e.contains("host-spawn"), "{e}");
    }

    #[test]
    fn an_ordinary_desktop_uses_its_own_xdg_open() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("xdg-open");
        std::fs::write(&own, "").unwrap();
        let o = opener(URL.as_ref(), Some(own.clone()), Some("/usr/bin/host-spawn".into()), |_| None).unwrap();
        assert_eq!(o, Opener { program: own, args: vec![URL.into()], env: vec![] });
        assert!(opener(URL.as_ref(), None, None, |_| None).unwrap_err().contains("xdg-open"));
    }

    #[tokio::test]
    async fn a_failure_is_reported_and_a_browser_that_stays_is_not_one() {
        let sh = |script: &str| Opener { program: "/bin/sh".into(), args: vec!["-c".into(), script.into()], env: vec![("COUNCIL_T", "here".into())] };
        run(sh("test \"$COUNCIL_T\" = here"), Duration::from_secs(10)).await.unwrap();
        let e = run(sh("exit 3"), Duration::from_secs(10)).await.unwrap_err();
        assert!(e.contains("couldn't open it") && e.contains('3'), "{e}");
        run(sh("exec sleep 2"), Duration::from_millis(100)).await.unwrap();
        let gone = Opener { program: "/nonexistent/xdg-open".into(), args: vec![], env: vec![] };
        assert!(run(gone, Duration::from_secs(10)).await.unwrap_err().contains("didn't start"));
    }
}
