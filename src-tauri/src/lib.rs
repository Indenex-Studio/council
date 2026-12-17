//! Council: Claude and ChatGPT side by side, through their own signed-in CLIs.
//! No API keys, no network calls of our own. See docs/PLAN.md.

pub mod backends;
mod commands;
pub mod paths;
pub mod settings;
mod setup;
pub mod store;

use commands::{AppState, Shared};
use std::sync::{Arc, RwLock};

pub fn run() {
    let paths = paths::Paths::from_env().expect("home directory");
    paths.ensure().expect("creating Council's data folders");
    let settings = settings::Settings::load(&paths.settings_file()).unwrap_or_else(|e| {
        eprintln!("council: settings unreadable ({e}); using defaults");
        settings::Settings::default()
    });
    let store = store::Store::open(&paths.db()).expect("opening the database");
    if let Err(e) = store.seed_accounts(&paths.home) {
        eprintln!("council: could not detect accounts: {e}");
    }
    let state: Shared = Arc::new(AppState { paths, store, settings: RwLock::new(settings) });

    tauri::Builder::default()
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::settings_get,
            commands::settings_set,
            commands::accounts_list,
            commands::account_add,
            commands::account_rename,
            commands::account_remove,
            commands::setup_status,
            commands::setup_test_prompt,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Council");
}
