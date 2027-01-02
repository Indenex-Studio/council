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
    #[cfg(test)]
    pub codex_probes: std::sync::atomic::AtomicUsize,
    /// Codex features to disable for chat seats, cached per Codex program path.
    pub codex_features: tokio::sync::Mutex<Option<(PathBuf, Vec<String>)>>,
    /// Preview URLs handed to the sandboxed iframe.
    pub tokens: crate::artifacts::protocol::Tokens,
    /// Running workers by thread id.
    pub workers: crate::projects::worker::Workers,
    /// Threads being removed, which must not start again. Claimed and checked under the `workers` lock.
    pub removing: Mutex<std::collections::HashSet<String>>,
    /// MCP session tokens → what each session may do.
    pub grants: crate::mcp::Grants,
    /// The `council` binary the CLIs start as their MCP helper (None: no Council tools, e.g. unit tests).
    pub mcp_helper: Option<PathBuf>,
    /// Open `ask_user` questions waiting for the user.
    pub decision_waiters: tokio::sync::Mutex<HashMap<String, tokio::sync::oneshot::Sender<String>>>,
    /// Where events go (the window, or a collector in tests). Set once at start-up.
    pub sink_cell: std::sync::OnceLock<crate::chats::Sink>,
    /// Worker status changes for the supervisor (notes, queue, notifications).
    pub status_tx: Mutex<Option<tokio::sync::mpsc::UnboundedSender<crate::projects::StatusChange>>>,
    /// Threads whose autonomous handoff message found no free worker slot. Advanced again on
    /// the next slot release, ahead of the queue.
    pub(crate) autopilot_held: Mutex<crate::projects::autopilot::Held>,
    /// Held while a Claude web session is sent a message, one per thread.
    pub(crate) web_sends: Mutex<HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>,
    /// Workers whose reviewed work is being published right now.
    pub(crate) publishing: Mutex<std::collections::HashSet<String>>,
    /// Finished cloud workers being opened again right now, until their message is out (`reopen`).
    pub(crate) reopening: Mutex<std::collections::HashSet<String>>,
    /// When each Claude cloud worker's branch was last read from GitHub (autopilot polling).
    pub(crate) claude_polls: Mutex<std::collections::HashMap<String, i64>>,
    /// Least time between two of those reads. Fixed, except in tests.
    pub(crate) claude_poll_ms: std::sync::atomic::AtomicI64,
    /// The heartbeat's steps under way, and when each started (projects::steps).
    pub(crate) steps: Mutex<HashMap<String, i64>>,
    /// Notes for each project's coordinator, held until it can take them. Each is also stored, so a
    /// restart doesn't lose it; this is the working copy, restored from the store at start-up.
    pub pending_notes: Mutex<HashMap<String, Vec<crate::projects::coordinator::PendingNote>>>,
    /// Per project, why notes aren't reaching its coordinator: retry backoff and the one escalation.
    pub(crate) note_delivery: Mutex<HashMap<String, crate::projects::coordinator::Delivery>>,
    /// Whether the network works, as far as Council looked (projects::net).
    pub(crate) link: Mutex<crate::projects::net::Link>,
    pub(crate) notice_timers: Mutex<std::collections::HashSet<String>>,
    /// Threads that were running when Council last closed (resumed at start-up when the user asks).
    pub interrupted: Mutex<Vec<String>>,
    /// Serializes admission. A heartbeat can continue past a page of held workers.
    pub(crate) queue_lock: tokio::sync::Mutex<crate::optimization::admission::Cursor>,
    /// What Settings last found about finished workers' folders.
    pub(crate) worktree_survey: Mutex<crate::projects::worktree_cleanup::Survey>,
    /// See `projects::stall`.
    pub(crate) stalls: crate::projects::stall::Watches,
    /// See `projects::rounds`.
    pub(crate) rounds: crate::projects::rounds::Rounds,
    /// Held while one new cloud worker is launched, which downloads from GitHub first and can take
    /// minutes. Never waited for with `queue_lock` held, so a slow launch holds up no other start.
    pub(crate) cloud_start: Arc<tokio::sync::Mutex<()>>,
    /// New cloud workers whose launch failed before anything was asked of the provider: how often,
    /// and when each may try again.
    pub(crate) cloud_waits: Mutex<HashMap<String, (u32, i64)>>,
    pub(crate) recovery_after: Mutex<Option<i64>>,
    /// Workers whose next Council turn (a correction, a commit request, a reminder) waits for a
    /// free local slot, oldest first. They take the next slots ahead of new work.
    pub(crate) slot_waiters: Mutex<crate::projects::autopilot::SlotBook>,
    /// Transient scan positions and ready clocks for the heartbeat's diagnostics.
    pub(crate) dispatch_health: Mutex<crate::projects::queue_health::State>,
    /// Where the next instruction reconcile pass resumes its walk over waiting workers.
    pub(crate) instruction_cursor: Mutex<String>,
    /// Codex cloud launch cooldowns and learned per-account limits (projects::cloud_capacity).
    pub(crate) cloud_capacity: Mutex<crate::projects::cloud_capacity::Book>,
    /// Keeps work off an account while it is being signed in to.
    pub(crate) gate: crate::account_gate::Gate,
    /// The account sign-in under way, if any.
    pub signin: crate::signin::Desk,
    /// `COUNCIL_SELFTEST` mode, if the app was started for a self-test.
    pub selftest: Option<String>,
}

pub type Shared = Arc<AppState>;

impl AppState {
    pub fn new(paths: Paths, store: Store, settings: Settings) -> Self {
        if crate::optimization::notices::configure(&store, settings.heartbeat_minutes > 0).is_err() {
            eprintln!("council: durable worker notices unavailable");
        }
        let pending_notes = Mutex::new(crate::projects::coordinator::restore(&store));
        Self {
            paths,
            store,
            settings: RwLock::new(settings),
            replies: Default::default(),
            engines: Default::default(),
            limits: Default::default(),
            #[cfg(test)]
            codex_probes: Default::default(),
            codex_features: Default::default(),
            tokens: Default::default(),
            workers: Default::default(),
            removing: Default::default(),
            grants: Default::default(),
            mcp_helper: None,
            decision_waiters: Default::default(),
            sink_cell: Default::default(),
            status_tx: Default::default(),
            autopilot_held: Default::default(),
            web_sends: Default::default(),
            publishing: Default::default(),
            reopening: Default::default(),
            claude_polls: Default::default(),
            claude_poll_ms: crate::projects::autopilot::CLAUDE_POLL_MS.into(),
            steps: Default::default(),
            pending_notes,
            note_delivery: Default::default(),
            link: Default::default(),
            notice_timers: Default::default(),
            interrupted: Default::default(),
            queue_lock: Default::default(),
            worktree_survey: Default::default(),
            stalls: Default::default(),
            rounds: Default::default(),
            cloud_start: Default::default(),
            cloud_waits: Default::default(),
            recovery_after: Default::default(),
            slot_waiters: Default::default(),
            dispatch_health: Default::default(),
            instruction_cursor: Default::default(),
            cloud_capacity: Default::default(),
            gate: Default::default(),
            signin: Default::default(),
            selftest: crate::selftest::mode(),
        }
    }

    pub fn artifacts(&self) -> crate::artifacts::Artifacts<'_> {
        crate::artifacts::Artifacts { store: &self.store, data: &self.paths.data }
    }

    pub fn sink(&self) -> crate::chats::Sink {
        self.sink_cell.get().cloned().unwrap_or_else(|| std::sync::Arc::new(|_, _| {}))
    }

    pub fn settings(&self) -> Settings {
        self.settings.read().unwrap_or_else(|p| p.into_inner()).clone()
    }
}
