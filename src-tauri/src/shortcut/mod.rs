//! Council's app-menu entry, and the startup launcher it runs on the host (docs/startup-packaging.md).
//!
//! The launcher and its dialog are built into this executable, so they arrive only through the signed
//! release and its update check. Council writes them next to itself:
//!
//! - when it opens, for an entry that an earlier Council wrote (`refresh`);
//! - when `scripts/install.sh` runs `council shortcut --box NAME` (`install`).
//!
//! An entry counts as Council's own only when its whole text is what Council writes. Anything else
//! belongs to the user and stays as it is.

use anyhow::{bail, ensure, Context, Result};
use std::ffi::OsString;
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The launcher pair for the host. The launcher finds the dialog beside itself.
#[derive(Clone, Copy)]
pub struct Scripts {
    pub launcher: &'static [u8],
    pub dialog: &'static [u8],
}

/// None would switch the launcher off: no entry is moved to it, and new installs get the direct one.
const SCRIPTS: Option<Scripts> = Some(Scripts {
    launcher: include_bytes!("../../../scripts/council-launcher.py"),
    dialog: include_bytes!("../../../scripts/council-startup-dialog.py"),
});

/// scripts/install.sh looks for this text in a downloaded executable before running `council shortcut`:
/// a version that doesn't know the command would open its window instead.
const MARKER: &str = "council-shortcut-v1";
const PYTHON: &str = "usr/bin/python3";
const LAUNCHER: &str = "council-launcher.py";
const DIALOG: &str = "council-startup-dialog.py";

/// Where things are. Tests use their own folders.
struct Places {
    /// Spellings of the installed executable that an entry may hold. New entries use the first, and so
    /// does everything that is read or written here: the others may exist on the host alone.
    apps: Vec<PathBuf>,
    entry: PathBuf,
    /// The host's root folder as this process sees it.
    host: PathBuf,
}

/// What an entry of Council's own starts.
#[derive(Debug, Clone, PartialEq)]
enum Starts {
    /// The app on this computer (scripts/setup-device.sh).
    Native,
    /// The app in a distrobox.
    Direct { bx: String },
    /// The app in a distrobox, through the launcher.
    Launcher { bx: String },
    /// The AppImage that Council was up to v0.1.2. Only `install` replaces it: it names no distrobox.
    AppImage,
}

enum Entry {
    Missing,
    Ours { text: String, app: PathBuf, starts: Starts },
    /// Changed by the user, or not a plain file of theirs that Council may replace.
    Theirs(&'static str),
}

/// What `refresh` or `install` did.
#[derive(Debug, PartialEq)]
enum Done {
    Unchanged,
    Written,
    Kept(&'static str),
}

/// Distrobox's names, which are Podman's. Never something that reads as an option.
fn valid_box(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric()) && name.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
}

/// One argument of an `Exec` line, quoted by the Desktop Entry rules. KDE and GLib then start the
/// program without a shell. The backslashes double because the line is also a string value.
fn exec_arg(arg: &str) -> Result<String> {
    ensure!(!arg.is_empty() && !arg.chars().any(char::is_control), "this path can't be written in a menu entry");
    if arg.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+,:@=".contains(c)) {
        return Ok(arg.into());
    }
    let mut out = String::from("\"");
    for c in arg.chars() {
        match c {
            '\\' => out.push_str(r"\\\\"),
            '"' | '`' | '$' => out.extend([r"\\", c.encode_utf8(&mut [0; 4])]),
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    Ok(out)
}

fn text(path: &Path) -> Result<&str> {
    path.to_str().context("this path can't be written in a menu entry")
}

fn page(exec: &str, more: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Council\nComment=Claude and ChatGPT together, locally\nExec={exec}\n\
         Icon=council\nTerminal=false\nCategories=Utility;Development;\nStartupWMClass=council\n{more}"
    )
}

fn render(app: &Path, starts: &Starts) -> Result<String> {
    let quoted = exec_arg(text(app)?)?;
    Ok(match starts {
        Starts::AppImage => bail!("the AppImage is no longer installed"),
        Starts::Native => page(&quoted, ""),
        Starts::Direct { bx } => page(&format!("distrobox enter {bx} -- {quoted}"), ""),
        Starts::Launcher { bx } => {
            let launcher = exec_arg(text(&app.with_file_name(LAUNCHER))?)?;
            // The second way in stays, for when the launcher itself is what fails.
            page(
                &format!("/{PYTHON} {launcher} --box {bx} --app {quoted}"),
                &format!("Actions=direct;\n\n[Desktop Action direct]\nName=Open without startup checks\nExec=distrobox enter {bx} -- {quoted}\n"),
            )
        }
    })
}

/// The home folder that an installed app is in.
fn home_of(app: &Path) -> Option<&Path> {
    app.ancestors().nth(5) // .local/share/council/app/council
}

/// The entry's meaning when its whole text is one Council writes, else None.
fn recognise(entry: &str, apps: &[PathBuf]) -> Option<(PathBuf, Starts)> {
    let exec = entry.lines().find_map(|l| l.strip_prefix("Exec="))?;
    let named = |bx: &str| valid_box(bx).then(|| bx.to_string());
    let direct = exec.strip_prefix("distrobox enter ").and_then(|r| named(r.split_once(" -- ")?.0));
    // The box name comes after the launcher's path, which could hold the same words.
    let launched = exec.rsplit_once(" --app ").and_then(|(r, _)| named(r.rsplit_once(" --box ")?.1));
    let starts: Vec<Starts> = [Starts::Native, Starts::AppImage].into_iter()
        .chain(direct.map(|bx| Starts::Direct { bx }))
        .chain(launched.map(|bx| Starts::Launcher { bx }))
        .collect();
    for app in apps {
        for s in &starts {
            // Up to v0.1.69 the scripts wrote the path without quotes, whatever was in it.
            let plain = app.to_str().and_then(|a| match s {
                Starts::Native => Some(page(a, "")),
                Starts::Direct { bx } => Some(page(&format!("distrobox enter {bx} -- {a}"), "")),
                Starts::AppImage => Some(page(home_of(app)?.join("Applications/Council.AppImage").to_str()?, "")),
                Starts::Launcher { .. } => None,
            });
            if render(app, s).is_ok_and(|t| t == entry) || plain.is_some_and(|t| t == entry) {
                return Some((app.clone(), s.clone()));
            }
        }
    }
    None
}

fn read_entry(at: &Places) -> Result<Entry> {
    let m = match fs::symlink_metadata(&at.entry) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Entry::Missing),
        Err(e) => return Err(e).context("reading Council's menu entry"),
    };
    // A link leads to a file kept elsewhere, and a file without write permission was locked on purpose.
    if !m.is_file() || m.nlink() != 1 {
        return Ok(Entry::Theirs("it is a link or not an ordinary file"));
    }
    if m.uid() != me() || m.mode() & 0o200 == 0 {
        return Ok(Entry::Theirs("it is write-protected"));
    }
    const CHANGED: Entry = Entry::Theirs("it was changed by hand");
    if m.len() > 64 * 1024 {
        return Ok(CHANGED);
    }
    let Ok(text) = String::from_utf8(fs::read(&at.entry).context("reading Council's menu entry")?) else { return Ok(CHANGED) };
    Ok(match recognise(&text, &at.apps) {
        Some((app, starts)) => Entry::Ours { text, app, starts },
        None => CHANGED,
    })
}

fn me() -> u32 {
    // Can't fail.
    unsafe { libc::geteuid() }
}

/// What is started from this folder must not be anyone else's to change.
fn trusted_folder(dir: &Path) -> Result<()> {
    let m = fs::metadata(dir).with_context(|| format!("opening {}", dir.display()))?;
    ensure!(m.is_dir() && m.uid() == me() && m.mode() & 0o002 == 0, "{} isn't a folder that only you can change", dir.display());
    Ok(())
}

/// Replace a file in one step: whoever reads it sees the old or the new one, never half of it.
fn put(path: &Path, content: &[u8], mode: u32) -> Result<()> {
    let dir = path.parent().context("no folder")?;
    trusted_folder(dir)?;
    // Hidden, and without the ending that would put it in the menu.
    let tmp = dir.join(format!(".council-{}.tmp", uuid::Uuid::new_v4()));
    let done = (|| -> Result<()> {
        let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(content)?;
        f.set_permissions(fs::Permissions::from_mode(mode))?;
        f.sync_all()?;
        Ok(fs::rename(&tmp, path)?)
    })();
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done.with_context(|| format!("writing {}", path.display()))
}

/// Put the launcher pair beside the app unless it is already there. The dialog first: the launcher
/// that is there next must find it. Fails, also when both are there, if someone else could swap them.
fn put_scripts(app: &Path, s: Scripts) -> Result<()> {
    let home = home_of(app).context("no home folder")?;
    for dir in app.ancestors().skip(1).take_while(|d| d.starts_with(home)) {
        trusted_folder(dir)?;
    }
    for (name, content) in [(DIALOG, s.dialog), (LAUNCHER, s.launcher)] {
        let to = app.with_file_name(name);
        let same = fs::symlink_metadata(&to).is_ok_and(|m| m.is_file() && m.uid() == me() && m.mode() & 0o7777 == 0o755)
            && fs::read(&to).is_ok_and(|now| now == content);
        if !same {
            put(&to, content, 0o755)?;
        }
    }
    Ok(())
}

/// Where a path of the host leads. Its links are read as the host reads them: an absolute one starts at the
/// host's root, not at this box's.
fn on_host(host: &Path, path: &str) -> Option<PathBuf> {
    let mut at = host.to_path_buf();
    let mut todo: Vec<OsString> = Path::new(path).iter().rev().map(Into::into).collect();
    let mut links = 0;
    while let Some(part) = todo.pop() {
        if part == "/" {
            at = host.to_path_buf();
        } else if part == ".." {
            if at != host {
                at.pop();
            }
        } else if part != "." {
            at.push(part);
            if fs::symlink_metadata(&at).ok()?.is_symlink() {
                links += 1;
                if links > 40 {
                    return None; // as many as Linux follows
                }
                let to = fs::read_link(&at).ok()?;
                at.pop();
                todo.extend(to.iter().rev().map(OsString::from));
            }
        }
    }
    Some(at)
}

/// The host, not this box, runs the launcher, so it must have a Python that this user can start.
fn host_has_python(at: &Places) -> bool {
    on_host(&at.host, PYTHON).and_then(|p| fs::metadata(p).ok()).is_some_and(|m| {
        let run = if m.uid() == me() { 0o100 } else { 0o001 };
        m.is_file() && m.len() > 0 && m.mode() & run != 0
    })
}

/// Whether the launcher takes this app and box (`parse` in scripts/council-launcher.py). It refuses paths that
/// `distrobox enter` would hand to a shell, so those keep the direct entry that they have.
fn launcher_takes(app: &Path, bx: &str) -> bool {
    bx.len() <= 128 && app.to_str().is_some_and(|a| a.len() <= 1024 && a.chars().all(|c| c.is_ascii_alphanumeric() || "_./@+:,=-".contains(c)))
}

fn write_entry(at: &Places, app: &Path, starts: &Starts, was: Option<&str>) -> Result<Done> {
    let new = render(app, starts)?;
    if was == Some(new.as_str()) {
        return Ok(Done::Unchanged);
    }
    // The user may have saved it in the menu editor a moment ago.
    match (read_entry(at)?, was) {
        (Entry::Missing, None) => {}
        (Entry::Ours { text, .. }, Some(was)) if text == was => {}
        _ => return Ok(Done::Kept("it changed just now")),
    }
    let mode = fs::symlink_metadata(&at.entry).map_or(0o644, |m| m.mode() & 0o755);
    put(&at.entry, new.as_bytes(), mode)?;
    Ok(Done::Written)
}

/// After an update: bring the launcher up to date, and move an entry that Council wrote over to it. The
/// entry keeps its box. Never creates an entry: one that is gone was removed by the user.
fn refresh_at(at: &Places, scripts: Option<Scripts>) -> Result<Done> {
    let Some(scripts) = scripts else { return Ok(Done::Unchanged) };
    let can = |app: &Path, bx: &str| launcher_takes(app, bx) && host_has_python(at);
    let (text, app, bx) = match read_entry(at)? {
        Entry::Ours { text, app, starts: Starts::Direct { bx } } if can(&app, &bx) => (text, app, bx),
        Entry::Ours { text, app, starts: Starts::Launcher { bx } } if can(&app, &bx) => (text, app, bx),
        // Nothing for the launcher, but up to v0.1.69 such a path had no quotes, and never started.
        Entry::Ours { text, app, starts: starts @ Starts::Direct { .. } } if !launcher_takes(&app, "") => {
            return write_entry(at, &app, &starts, Some(&text));
        }
        // The host lost its Python, so the launcher can't start any more. Or it would refuse this path.
        Entry::Ours { text, app, starts: Starts::Launcher { bx } } => return write_entry(at, &app, &Starts::Direct { bx }, Some(&text)),
        Entry::Ours { .. } => return Ok(Done::Unchanged),
        // An entry the user changed may still start the launcher.
        Entry::Missing | Entry::Theirs(_) => {
            let app = at.apps.first().context("no installed app")?;
            if app.with_file_name(LAUNCHER).exists() {
                put_scripts(app, scripts)?;
            }
            return Ok(Done::Unchanged);
        }
    };
    // First, so that the entry never names a launcher that isn't there.
    let here = at.apps.first().context("no installed app")?;
    if !launcher_takes(here, &bx) {
        return Ok(Done::Unchanged);
    }
    put_scripts(here, scripts)?;
    // It keeps its spelling, unless that leads nowhere in this box, where the app has to start.
    let app = if app.exists() { &app } else { here };
    write_entry(at, app, &Starts::Launcher { bx }, Some(&text))
}

/// For the installer: an entry that starts the app in `bx`.
fn install_at(at: &Places, scripts: Option<Scripts>, bx: &str) -> Result<Done> {
    ensure!(valid_box(bx), "that isn't a distrobox name");
    let app = at.apps.first().context("no installed app")?;
    let was = match read_entry(at)? {
        Entry::Missing => None,
        Entry::Ours { text, .. } => Some(text),
        Entry::Theirs(why) => {
            if let Some(s) = scripts.filter(|_| app.with_file_name(LAUNCHER).exists()) {
                put_scripts(app, s)?;
            }
            return Ok(Done::Kept(why));
        }
    };
    let bx = bx.to_string();
    let starts = match scripts.filter(|_| launcher_takes(app, &bx) && host_has_python(at)) {
        Some(s) => {
            put_scripts(app, s)?;
            Starts::Launcher { bx }
        }
        None => Starts::Direct { bx },
    };
    fs::create_dir_all(at.entry.parent().context("no folder")?)?;
    write_entry(at, app, &starts, was.as_deref())
}

/// On Bazzite `/home` is a link to `/var/home`, and the home folder is given as either one. The other one
/// counts when it is the same file here, or isn't in this box at all.
fn spellings(app: PathBuf, real: PathBuf) -> Vec<PathBuf> {
    let mut all = vec![app, real];
    for n in 0..2 {
        let Some(path) = all[n].to_str() else { continue };
        let other = PathBuf::from(if path.contains("/var/home/") {
            path.replacen("/var/home/", "/home/", 1)
        } else {
            path.replacen("/home/", "/var/home/", 1)
        });
        let known = match other.canonicalize() {
            Ok(there) => there == all[1],
            Err(e) => e.kind() == ErrorKind::NotFound && (other.starts_with("/home") || other.starts_with("/var/home"))
                && home_of(&other).is_some_and(|h| fs::symlink_metadata(h).is_err()),
        };
        if known {
            all.push(other);
        }
    }
    let mut seen = std::collections::HashSet::new();
    all.retain(|p| seen.insert(p.clone()));
    all
}

/// None when this isn't the installed copy (a build run from source has no menu entry).
fn places() -> Option<Places> {
    let home = dirs::home_dir()?;
    let share = home.join(".local/share");
    let app = share.join("council/app/council");
    let real = app.canonicalize().ok()?;
    if std::env::current_exe().ok()?.canonicalize().ok()? != real {
        return None;
    }
    let apps = spellings(app, real);
    let host = if Path::new("/run/host/usr").is_dir() { "/run/host" } else { "/" };
    Some(Places { apps, entry: share.join("applications/council.desktop"), host: host.into() })
}

/// When Council opens. A failure leaves the entry that just worked.
pub fn refresh() {
    let Some(at) = places() else { return };
    if let Err(e) = refresh_at(&at, SCRIPTS) {
        eprintln!("council: could not update the menu entry: {e:#}");
    }
}

/// `council shortcut --box NAME`. Returns the exit code.
pub fn command(args: &[String]) -> i32 {
    let run = || -> Result<()> {
        let [flag, bx] = args else { bail!("usage: council shortcut --box NAME ({MARKER})") };
        ensure!(flag == "--box", "usage: council shortcut --box NAME ({MARKER})");
        let at = places().context("run the installed Council (scripts/install.sh)")?;
        match install_at(&at, SCRIPTS, bx)? {
            Done::Kept(why) => println!("Kept your own menu entry {} ({why}). Delete it and install again to get Council's.", at.entry.display()),
            Done::Written | Done::Unchanged => println!("Council is in your app menu."),
        }
        Ok(())
    };
    match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("council: {e:#}");
            1
        }
    }
}

#[cfg(test)]
mod tests;
