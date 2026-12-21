//! The toolchain a terminal on this computer has, for local workers.
//!
//! Council is usually started from the desktop, so it doesn't get what the user's shell startup
//! files add: PATH entries such as `~/.dotnet` and `~/.cargo/bin`, and `DOTNET_ROOT`. A local
//! worker then can't find the .NET SDK, and Godot mono fails to load hostfxr (and pops an error
//! dialog on every try). Local workers get the PATH entries and `DOTNET_ROOT` from the user's
//! login shell, and `~/.dotnet` when the SDK is installed there. Council's own values come first:
//! nothing it already has is replaced or reordered.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// What the user's login shell reports, read once.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoginEnv {
    pub path: Option<OsString>,
    pub dotnet_root: Option<OsString>,
}

/// Variables to set for a local worker: PATH and DOTNET_ROOT, each only when it adds something.
pub fn worker_env() -> Vec<(String, String)> {
    // Tests never start the user's shell, and their command plans stay predictable.
    if cfg!(test) {
        return vec![];
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    additions(std::env::var_os("PATH"), std::env::var_os("DOTNET_ROOT"), login_env(), home.as_deref())
}

/// `current_*` are Council's own values. Login shell entries Council lacks are appended, then
/// the .NET folders, so a terminal's tools are found without changing which ones Council's
/// PATH picks first.
pub fn additions(current_path: Option<OsString>, current_dotnet: Option<OsString>, login: &LoginEnv, home: Option<&Path>) -> Vec<(String, String)> {
    let mut out = vec![];
    let dotnet_root = match current_dotnet.filter(|v| !v.is_empty()) {
        Some(v) => Some(PathBuf::from(v)),
        None => {
            let found = login
                .dotnet_root
                .clone()
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| home.map(|h| h.join(".dotnet")).filter(|d| d.join("dotnet").is_file()));
            if let Some(d) = &found {
                out.push(("DOTNET_ROOT".to_string(), d.to_string_lossy().into_owned()));
            }
            found
        }
    };
    let mut entries: Vec<PathBuf> = current_path.as_deref().map(|p| std::env::split_paths(p).collect()).unwrap_or_default();
    let before = entries.len();
    let add = |dir: PathBuf, entries: &mut Vec<PathBuf>| {
        if !dir.as_os_str().is_empty() && dir.is_absolute() && !entries.contains(&dir) {
            entries.push(dir);
        }
    };
    if let Some(p) = &login.path {
        for dir in std::env::split_paths(p) {
            add(dir, &mut entries);
        }
    }
    if let Some(d) = &dotnet_root {
        if d.join("dotnet").is_file() {
            add(d.clone(), &mut entries);
            add(d.join("tools"), &mut entries);
        }
    }
    if entries.len() > before {
        if let Ok(joined) = std::env::join_paths(&entries) {
            out.push(("PATH".to_string(), joined.to_string_lossy().into_owned()));
        }
    }
    out
}

/// Read the login shell in the background at startup, so the first local launch doesn't wait.
pub fn warm() {
    if !cfg!(test) {
        std::thread::spawn(|| {
            login_env();
        });
    }
}

fn login_env() -> &'static LoginEnv {
    static CACHE: OnceLock<LoginEnv> = OnceLock::new();
    CACHE.get_or_init(|| std::env::var_os("SHELL").map(PathBuf::from).filter(|s| s.is_file()).and_then(|s| read_login_shell(&s)).unwrap_or_default())
}

const MARK: &str = "__COUNCIL_LOGIN_ENV__";
const END: &str = "__COUNCIL_LOGIN_ENV_END__";

/// Run `shell -l -c` (a login shell, not interactive) and read its environment (`env -0`)
/// between two markers, so whatever its startup files print is skipped. The script is the same
/// in sh, bash, zsh and fish. Gives up after 3 seconds.
fn read_login_shell(shell: &Path) -> Option<LoginEnv> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let script = format!("printf '\\n{MARK}\\n'; env -0; printf '{END}\\0'");
    let mut child = Command::new(shell)
        .args(["-l", "-c", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // Stop at the marker's two values: something the profile started in the background
        // may keep the pipe open after the shell exits.
        let mut buf = vec![];
        let mut chunk = [0u8; 4096];
        while let Ok(n) = std::io::Read::read(&mut stdout, &mut chunk) {
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if complete(&buf) {
                break;
            }
        }
        let _ = tx.send(buf);
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                // SAFETY: plain syscall on the process group created for this shell.
                unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
                let _ = child.wait();
                return None;
            }
        }
    }
    // Something the shell started in the background may hold its output open: don't wait for it.
    parse(&rx.recv_timeout(Duration::from_secs(1)).ok()?)
}

/// The environment entries after the last marker, if the end marker follows them.
fn entries(out: &[u8]) -> Option<Vec<&[u8]>> {
    let mark = format!("\n{MARK}\n");
    let at = out.windows(mark.len()).rposition(|w| w == mark.as_bytes())?;
    let mut list = vec![];
    for e in out[at + mark.len()..].split(|b| *b == 0) {
        if e == END.as_bytes() {
            return Some(list);
        }
        list.push(e);
    }
    None
}

/// Whether `out` already holds the whole environment.
fn complete(out: &[u8]) -> bool {
    entries(out).is_some()
}

fn parse(out: &[u8]) -> Option<LoginEnv> {
    use std::os::unix::ffi::OsStringExt;
    let list = entries(out)?;
    let value = |key: &str| {
        let prefix = format!("{key}=");
        list.iter().rev().find_map(|e| e.strip_prefix(prefix.as_bytes())).filter(|v| !v.is_empty()).map(|v| OsString::from_vec(v.to_vec()))
    };
    Some(LoginEnv { path: value("PATH"), dotnet_root: value("DOTNET_ROOT") })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sdk(home: &Path) -> PathBuf {
        let d = home.join(".dotnet");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("dotnet"), "").unwrap();
        d
    }

    fn get<'a>(v: &'a [(String, String)], k: &str) -> Option<&'a str> {
        v.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn dotnet_in_home_is_found_without_a_login_shell() {
        let t = tempfile::tempdir().unwrap();
        let d = sdk(t.path());
        let out = additions(Some("/usr/bin:/bin".into()), None, &LoginEnv::default(), Some(t.path()));
        assert_eq!(get(&out, "DOTNET_ROOT"), Some(d.to_str().unwrap()));
        assert_eq!(get(&out, "PATH").unwrap(), format!("/usr/bin:/bin:{}:{}/tools", d.display(), d.display()));
    }

    #[test]
    fn login_entries_are_appended_and_councils_own_order_is_kept() {
        let login = LoginEnv { path: Some("/home/u/.cargo/bin:/usr/bin:/opt/x".into()), dotnet_root: None };
        let out = additions(Some("/usr/bin:/bin".into()), None, &login, None);
        assert_eq!(get(&out, "PATH"), Some("/usr/bin:/bin:/home/u/.cargo/bin:/opt/x"));
        assert_eq!(get(&out, "DOTNET_ROOT"), None);
    }

    #[test]
    fn councils_dotnet_root_wins_and_nothing_new_means_nothing_set() {
        let t = tempfile::tempdir().unwrap();
        sdk(t.path());
        let login = LoginEnv { path: Some("/usr/bin".into()), dotnet_root: Some("/elsewhere".into()) };
        let out = additions(Some("/usr/bin".into()), Some("/opt/dotnet".into()), &login, Some(t.path()));
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn login_dotnet_root_is_passed_on() {
        let t = tempfile::tempdir().unwrap();
        let d = sdk(t.path());
        let login = LoginEnv { path: None, dotnet_root: Some(d.clone().into()) };
        let out = additions(None, None, &login, None);
        assert_eq!(get(&out, "DOTNET_ROOT"), Some(d.to_str().unwrap()));
        assert!(get(&out, "PATH").unwrap().starts_with(d.to_str().unwrap()));
    }

    #[test]
    fn startup_noise_before_the_marker_is_ignored() {
        let out = format!("Welcome!\n{MARK} not this\n\n{MARK}\nHOME=/h\0PATH=/a:/b\0X=1\nY\0DOTNET_ROOT=/d\0{END}\0");
        assert_eq!(parse(out.as_bytes()), Some(LoginEnv { path: Some("/a:/b".into()), dotnet_root: Some("/d".into()) }));
        assert_eq!(parse(b"no marker"), None);
        assert!(complete(out.as_bytes()));
        // Not yet at the end marker: keep reading.
        assert!(!complete(format!("\n{MARK}\nPATH=/a:/b\0").as_bytes()));
        let empty = format!("\n{MARK}\nHOME=/h\0{END}\0");
        assert_eq!(parse(empty.as_bytes()), Some(LoginEnv::default()));
    }

    #[test]
    fn a_real_login_shell_is_read() {
        // The same script in every shell this machine has (fish too, when installed).
        for sh in ["/bin/sh", "/bin/bash", "/usr/bin/zsh", "/usr/bin/fish"].iter().map(Path::new).filter(|p| p.is_file()) {
            let env = read_login_shell(sh).unwrap_or_else(|| panic!("no output from {}", sh.display()));
            assert!(env.path.is_some(), "{}", sh.display());
        }
    }
}
