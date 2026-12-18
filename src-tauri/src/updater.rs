//! Self-updates. The app (never a coordinator or worker) asks GitHub Releases for `latest.json`
//! shortly after launch and every 6 hours, and installs only when the user clicks. Every update is
//! a signed executable; the plugin refuses one whose signature doesn't match the public key built in,
//! then swaps it in for the installed binary (scripts/install.sh puts it in ~/.local/share/council/app).
//! This is Council's only network call of its own, and Settings can switch it off.

use crate::state::Shared;
use anyhow::{Context, Result};
use serde::Serialize;
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tauri_plugin_updater::UpdaterExt;

const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const FIRST: Duration = Duration::from_secs(20);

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
    pub available: Option<Available>,
    pub checked_at: Option<i64>,
    pub error: Option<String>,
    pub installing: bool,
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut Status) -> T) -> T {
    let mut g = STATUS.lock().unwrap_or_else(|p| p.into_inner());
    f(g.get_or_insert_with(|| Status { current: env!("CARGO_PKG_VERSION").into(), supported: supported(), ..Default::default() }))
}

pub fn supported() -> bool {
    std::env::current_exe().map(|p| p.ends_with("council/app/council")).unwrap_or(false)
}

pub fn status(st: &Shared) -> Status {
    with(|s| {
        s.auto = st.settings().auto_update;
        s.clone()
    })
}

/// Ask GitHub once. Records and announces the result (`update-status` event).
pub async fn check(app: &AppHandle, st: &Shared) -> Status {
    let r: Result<Option<Available>> = async {
        let u = app.updater().context("updater")?.check().await.context("Couldn't reach GitHub Releases")?;
        Ok(u.map(|u| Available { version: u.version, notes: u.body, date: u.date.map(|d| d.to_string()) }))
    }
    .await;
    with(|s| {
        s.checked_at = Some(crate::store::now_ms());
        match r {
            Ok(a) => {
                s.available = a;
                s.error = None;
            }
            Err(e) => s.error = Some(format!("{e:#}")),
        }
    });
    let s = status(st);
    let _ = app.emit("update-status", &s);
    s
}

/// Download, verify, replace the installed binary, restart.
pub async fn install(app: &AppHandle) -> Result<()> {
    anyhow::ensure!(supported(), "Updates install into the installed Council; this copy was run from a source build");
    // The installed path, read before the plugin moves the running file aside.
    let exe = std::env::current_exe()?;
    with(|s| s.installing = true);
    let r: Result<()> = async {
        let u = app.updater()?.check().await?.context("No update available")?;
        u.download_and_install(|_, _| {}, || {}).await.context("Download or signature check failed")?;
        Ok(())
    }
    .await;
    if let Err(e) = r {
        with(|s| {
            s.installing = false;
            s.error = Some(format!("{e:#}"));
        });
        return Err(e);
    }
    // Start the new copy, then leave. (Tauri's own restart would follow the moved-aside old file.)
    std::process::Command::new(&exe).spawn().context("Updated, but couldn't start the new version; open Council again")?;
    app.exit(0);
    Ok(())
}

/// Background loop: first check soon after launch, then every 6 hours, while the setting is on.
pub fn start(app: AppHandle, st: Shared) {
    if !supported() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST).await;
        loop {
            if st.settings().auto_update {
                check(&app, &st).await;
            }
            tokio::time::sleep(EVERY).await;
        }
    });
}
