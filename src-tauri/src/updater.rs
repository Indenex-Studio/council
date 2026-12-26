//! Self-updates. The app (never a coordinator or worker) asks GitHub Releases for `latest.json` when it
//! opens and every 6 hours. Every update is a signed executable; the plugin refuses one whose signature
//! doesn't match the public key built in, then swaps it in for the installed binary
//! (scripts/install.sh puts it in ~/.local/share/council/app). The running copy keeps working.
//!
//! - At launch: install and restart straight away, unless a worker is running.
//! - Later checks: install in the background; the new version starts next time Council opens, and the
//!   banner offers "Restart now". Running work is never interrupted.
//!
//! This is Council's only network call of its own, and Settings can switch it off.

use crate::state::Shared;
use anyhow::{Context, Result};
use serde::Serialize;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tauri_plugin_updater::UpdaterExt;

const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const FIRST: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Serialize, Default)]
pub struct Available {
    pub version: String,
    pub notes: Option<String>,
    pub date: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Status {
    pub current: String,
    /// Updates install only into the installed copy; a build run from source doesn't replace itself.
    pub supported: bool,
    pub auto: bool,
    /// A newer version on GitHub that isn't installed yet.
    pub available: Option<Available>,
    /// A newer version already installed on disk; it starts at the next launch (or "Restart now").
    pub ready: Option<String>,
    pub checked_at: Option<i64>,
    pub error: Option<String>,
    pub installing: bool,
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);
/// The installed path, read at startup: after an install the running file has been moved aside.
static EXE: Mutex<Option<PathBuf>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut Status) -> T) -> T {
    let mut g = STATUS.lock().unwrap_or_else(|p| p.into_inner());
    f(g.get_or_insert_with(|| Status { current: env!("CARGO_PKG_VERSION").into(), supported: supported(), ..Default::default() }))
}

fn exe() -> Option<PathBuf> {
    let mut g = EXE.lock().unwrap_or_else(|p| p.into_inner());
    if g.is_none() {
        *g = std::env::current_exe().ok();
    }
    g.clone()
}

pub fn supported() -> bool {
    exe().map(|p| p.ends_with("council/app/council")).unwrap_or(false)
}

pub fn status(st: &Shared) -> Status {
    with(|s| {
        s.auto = st.settings().auto_update;
        s.clone()
    })
}

fn announce(app: &AppHandle, st: &Shared) -> Status {
    let s = status(st);
    if let Ok(v) = serde_json::to_value(&s) {
        crate::remote::publish("update-status", &v);
    }
    let _ = app.emit("update-status", &s);
    s
}

/// Ask GitHub once and record the answer.
pub async fn check(app: &AppHandle, st: &Shared) -> Status {
    let r: Result<Option<Available>> = async {
        let u = app.updater().context("updater")?.check().await.context("Couldn't reach GitHub Releases")?;
        Ok(u.map(|u| Available { version: u.version, notes: u.body, date: u.date.map(|d| d.to_string()) }))
    }
    .await;
    with(|s| {
        s.checked_at = Some(crate::store::now_ms());
        match r {
            // An update already installed and waiting for a restart isn't "available" again.
            Ok(a) => {
                s.available = a.filter(|a| s.ready.as_deref() != Some(a.version.as_str()));
                s.error = None;
            }
            Err(e) => s.error = Some(format!("{e:#}")),
        }
    });
    announce(app, st)
}

/// Download, verify and put the new version in place of the installed binary. Doesn't restart.
pub async fn install(app: &AppHandle, st: &Shared) -> Result<()> {
    anyhow::ensure!(supported(), "Updates install into the installed Council; this copy was run from a source build");
    with(|s| s.installing = true);
    announce(app, st);
    let r: Result<String> = async {
        let u = app.updater()?.check().await?.context("No update available")?;
        let v = u.version.clone();
        u.download_and_install(|_, _| {}, || {}).await.context("Download or signature check failed")?;
        Ok(v)
    }
    .await;
    with(|s| {
        s.installing = false;
        match &r {
            Ok(v) => {
                s.ready = Some(v.clone());
                s.available = None;
                s.error = None;
            }
            Err(e) => s.error = Some(format!("{e:#}")),
        }
    });
    announce(app, st);
    r.map(|_| ())
}

static RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Quit this copy, then start the installed (new) one (see `start_after_exit`).
pub fn restart(app: &AppHandle) -> Result<()> {
    exe().filter(|e| e.is_file()).context("Can't find Council's executable")?;
    RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
    app.exit(0);
    Ok(())
}

/// The last step of quitting: start the new copy if `restart` asked for it. Not sooner, because this
/// copy keeps the database locked while it syncs on exit, which can outlast the new copy's wait.
pub fn start_after_exit() {
    if !RESTART.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    // Not on this copy's output: whatever reads that may go away with it.
    let start = |e| std::process::Command::new(e).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    if let Some(Err(e)) = exe().map(start) {
        eprintln!("council: could not start the new version; open Council again ({e})");
    }
}

fn busy(st: &Shared) -> bool {
    crate::projects::coordinator::running_workers(st, None) > 0
}

/// Check, and if there's a new version install it. At launch, also restart into it when nothing is running.
async fn auto(app: &AppHandle, st: &Shared, at_launch: bool) {
    if !st.settings().auto_update {
        return;
    }
    let s = check(app, st).await;
    if s.available.is_none() || install(app, st).await.is_err() {
        return;
    }
    if at_launch && !busy(st) {
        let _ = restart(app);
    }
}

/// Background loop: right after launch, then every 6 hours.
pub fn start(app: AppHandle, st: Shared) {
    exe();
    if !supported() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST).await;
        auto(&app, &st, true).await;
        loop {
            tokio::time::sleep(EVERY).await;
            auto(&app, &st, false).await;
        }
    });
}
