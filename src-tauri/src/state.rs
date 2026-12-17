//! Shared app state, handed to every Tauri command.

use crate::chats::{AccountLimit, Replies};
use crate::paths::Paths;
use crate::settings::Settings;
use crate::store::Store;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use tokio_util::sync::CancellationToken;

pub struct AppState {
    pub paths: Paths,
    pub store: Store,
    pub settings: RwLock<Settings>,
    /// Running replies by message id; cancelling one stops (kills) its CLI process.
    pub replies: Replies,
    /// Running group-chat engines by chat id.
    pub engines: tokio::sync::Mutex<HashMap<String, CancellationToken>>,
    /// Last known usage-limit state per account, from real turns.
    pub limits: Mutex<HashMap<String, AccountLimit>>,
    /// Codex features to disable for chat seats, cached per Codex program path.
    pub codex_features: tokio::sync::Mutex<Option<(PathBuf, Vec<String>)>>,
    /// Preview URLs handed to the sandboxed iframe.
    pub tokens: crate::artifacts::protocol::Tokens,
    /// Running workers by thread id.
    pub workers: crate::projects::worker::Workers,
    /// Codex worker isolation: (program, features to disable, user MCP servers to switch off).
    pub codex_worker_env: tokio::sync::Mutex<Option<(PathBuf, Vec<String>, Vec<String>)>>,
    /// `COUNCIL_SELFTEST` mode, if the app was started for a self-test.
    pub selftest: Option<String>,
}

pub type Shared = Arc<AppState>;

impl AppState {
    pub fn new(paths: Paths, store: Store, settings: Settings) -> Self {
        Self {
            paths,
            store,
            settings: RwLock::new(settings),
            replies: Default::default(),
            engines: Default::default(),
            limits: Default::default(),
            codex_features: Default::default(),
            tokens: Default::default(),
            workers: Default::default(),
            codex_worker_env: Default::default(),
            selftest: crate::selftest::mode(),
        }
    }

    pub fn artifacts(&self) -> crate::artifacts::Artifacts<'_> {
        crate::artifacts::Artifacts { store: &self.store, data: &self.paths.data }
    }

    pub fn settings(&self) -> Settings {
        self.settings.read().unwrap_or_else(|p| p.into_inner()).clone()
    }
}
