//! The only functions the front end can call. Every argument is checked here before use.

use crate::backends::{Account, BackendKind};
use crate::paths::{self, Paths};
use crate::settings::Settings;
use crate::setup;
use crate::store::Store;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, RwLock};
use tauri::State;

pub struct AppState {
    pub paths: Paths,
    pub store: Store,
    pub settings: RwLock<Settings>,
}

pub type Shared = Arc<AppState>;
type R<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl AppState {
    fn settings(&self) -> Settings {
        self.settings.read().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

#[derive(Serialize)]
pub struct AppInfo {
    version: &'static str,
    data_dir: String,
    config_dir: String,
}

#[tauri::command]
pub fn app_info(st: State<'_, Shared>) -> AppInfo {
    AppInfo { version: env!("CARGO_PKG_VERSION"), data_dir: st.paths.data.display().to_string(), config_dir: st.paths.config.display().to_string() }
}

#[tauri::command]
pub fn settings_get(st: State<'_, Shared>) -> Settings {
    st.settings()
}

#[tauri::command]
pub fn settings_set(st: State<'_, Shared>, settings: Settings) -> R<Settings> {
    let mut s = settings;
    s.validate().map_err(err)?;
    s.command_allowlist = s.command_allowlist.iter().map(|c| c.trim().to_string()).collect();
    for p in [&s.claude_path, &s.codex_path] {
        if !p.trim().is_empty() {
            paths::validate_executable(p, &st.paths.home).map_err(err)?;
        }
    }
    s.save(&st.paths.settings_file()).map_err(err)?;
    *st.settings.write().unwrap_or_else(|p| p.into_inner()) = s.clone();
    Ok(s)
}

#[tauri::command]
pub fn accounts_list(st: State<'_, Shared>) -> R<Vec<Account>> {
    st.store.accounts().map_err(err)
}

#[derive(Deserialize)]
pub struct NewAccount {
    kind: String,
    name: String,
    /// Empty = the CLI's default folder.
    folder: String,
}

#[tauri::command]
pub fn account_add(st: State<'_, Shared>, account: NewAccount) -> R<Account> {
    let kind = BackendKind::parse(&account.kind).map_err(err)?;
    let folder = if account.folder.trim().is_empty() { None } else { Some(paths::validate_account_folder(&account.folder, &st.paths.home).map_err(err)?) };
    // `~/.claude` *is* the default; store it as default so the env var is unset (see cli-notes).
    let folder = folder.filter(|f| {
        let default = match kind {
            BackendKind::Claude => st.paths.home.join(".claude"),
            BackendKind::Codex => st.paths.home.join(".codex"),
        };
        f != &default
    });
    st.store.add_account(kind, &account.name, folder.as_deref()).map_err(err)
}

#[tauri::command]
pub fn account_rename(st: State<'_, Shared>, id: String, name: String) -> R<Account> {
    st.store.rename_account(&id, &name).map_err(err)
}

#[tauri::command]
pub fn account_remove(st: State<'_, Shared>, id: String) -> R<()> {
    st.store.remove_account(&id).map_err(err)
}

#[derive(Serialize)]
pub struct SetupReport {
    clis: Vec<setup::CliStatus>,
    accounts: Vec<setup::AccountStatus>,
}

/// Versions and sign-in state. Free: no model is called.
#[tauri::command]
pub async fn setup_status(st: State<'_, Shared>) -> R<SetupReport> {
    let st = st.inner().clone();
    let s = st.settings();
    let accounts = st.store.accounts().map_err(err)?;
    let clis = tokio::join!(setup::cli_status(BackendKind::Claude, &s, &st.paths), setup::cli_status(BackendKind::Codex, &s, &st.paths));
    let mut handles = vec![];
    for a in accounts {
        let (st, s) = (st.clone(), s.clone());
        handles.push(tokio::spawn(async move { setup::account_status(&a, &s, &st.paths).await }));
    }
    let mut out = vec![];
    for h in handles {
        out.push(h.await.map_err(err)?);
    }
    Ok(SetupReport { clis: vec![clis.0, clis.1], accounts: out })
}

/// Sends one tiny prompt with this account (uses a little of its plan).
#[tauri::command]
pub async fn setup_test_prompt(st: State<'_, Shared>, id: String) -> R<setup::TestResult> {
    let st = st.inner().clone();
    let a = st.store.account(&id).map_err(err)?;
    let s = st.settings();
    Ok(setup::test_prompt(&a, &s, &st.paths).await)
}
