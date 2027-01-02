//! Projects, threads (one per worker) and their timeline items.

use super::{now_ms, Store};
use anyhow::{bail, Context, Result};
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

/// Reports from players or users, read from the project's GitHub issues (see projects::player_reports).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PlayerReports {
    pub enabled: bool,
    /// How the title of a report starts, e.g. "F8:". Empty = any title.
    pub title_prefix: String,
    /// The label a report has. Empty = any. One of the two is needed.
    pub label: String,
    /// Workers on reports at the same time, and started in 24 hours.
    pub at_once: u32,
    pub per_day: u32,
    /// Fixes that passed review may merge without asking the user.
    pub merge_without_asking: bool,
}

impl Default for PlayerReports {
    fn default() -> Self {
        Self { enabled: false, title_prefix: String::new(), label: String::new(), at_once: 2, per_day: 10, merge_without_asking: false }
    }
}

/// Which tools this project's workers get, on top of their permission profile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WorkerTools {
    /// Shared MCP servers (Settings) switched off for this project. Everything else is on.
    pub mcp_off: Vec<String>,
    /// Account connectors: claude.ai's (Slack, Docs…) and ChatGPT's apps (GitHub, wallet…).
    pub account_connectors: bool,
    /// Codex's built-in browser.
    pub codex_browser: bool,
    /// Codex computer use: controls the whole desktop.
    pub codex_computer_use: bool,
    /// The coordinator may answer workers' routine command requests (never pushes, deletions, network
    /// or privileges; see projects::routine). Everything else still asks the user.
    pub coordinator_approves: bool,
    /// Claude sessions (coordinator and workers) load the repo's own CLAUDE.md, .claude/skills and
    /// .claude/settings.json (`--setting-sources project`). Never the user's ~/.claude settings.
    pub repo_settings: bool,
    /// New Codex workers run in the cloud (Codex cloud tasks) unless told otherwise.
    pub cloud_default: bool,
    /// Independent opt-in for Claude Code web sessions.
    pub claude_cloud_default: bool,
    /// Codex cloud environment id for this project (empty = OpenAI's default environment with the repo checked out).
    pub codex_cloud_env: String,
    /// Repo folders (besides the root's .md files, docs/ and wiki/) whose Markdown goes into Knowledge.
    pub knowledge_paths: Vec<String>,
    pub player_reports: PlayerReports,
}

impl Default for WorkerTools {
    fn default() -> Self {
        Self { mcp_off: vec![], account_connectors: false, codex_browser: true, codex_computer_use: false, coordinator_approves: false, repo_settings: false, cloud_default: false, claude_cloud_default: false, codex_cloud_env: String::new(), knowledge_paths: vec![], player_reports: PlayerReports::default() }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Project {
    pub id: String,
    pub name: String,
    /// Short code used in branch names, e.g. "hw".
    pub short: String,
    pub instructions: String,
    pub repo_path: Option<String>,
    pub base_branch: Option<String>,
    pub github_repo: Option<String>,
    pub coordinator_backend: String,
    pub coordinator_account_id: Option<String>,
    pub default_worker_accounts: Vec<String>,
    pub worker_tools: WorkerTools,
    /// Editable coordinator system prompt; empty = Council's default template.
    pub coordinator_prompt: String,
    /// The coordinator's own rules, added to its prompt (workers don't see them).
    pub coordinator_rules: String,
    /// Optional second seat in the project chat (usually the other backend).
    pub reviewer_account_id: Option<String>,
    pub both_reply: bool,
    /// GitHub Projects board shown in Council: "owner/number", e.g. "Indenex-Studio/1".
    pub board: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ProjectInput {
    pub name: String,
    pub short: String,
    pub instructions: String,
    pub repo_path: Option<String>,
    pub base_branch: Option<String>,
    pub github_repo: Option<String>,
    pub coordinator_backend: Option<String>,
    pub coordinator_account_id: Option<String>,
    pub default_worker_accounts: Vec<String>,
    #[serde(default)]
    pub worker_tools: WorkerTools,
    #[serde(default)]
    pub coordinator_prompt: String,
    #[serde(default)]
    pub coordinator_rules: String,
    #[serde(default)]
    pub reviewer_account_id: Option<String>,
    #[serde(default)]
    pub both_reply: bool,
    #[serde(default)]
    pub board: Option<String>,
}

/// Timestamps, task bindings and Council-defined labels. Never store CLI diagnostics here.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CloudMonitor {
    pub state: String,
    /// Only a matching receipt from the current exec stream sets this.
    /// A saved session ID or a new registration cannot renew the binding.
    pub stream_generation: Option<i64>,
    /// Correlate one validated exec receipt with its terminal write. This
    /// local turn ID is never evidence of progress or a provider turn ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt_turn: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt_item: Option<String>,
    /// The worker, task and account that this receipt came from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt_binding: Option<ReceiptBinding>,
    /// Passive describes the local observer only. An interrupted remote
    /// turn can still hold a reservation even after its observer stops.
    pub passive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery: Option<CloudRecovery>,
    pub since: i64,
    pub last_event: Option<i64>,
    pub last_activity: Option<i64>,
    pub activity: Option<String>,
    pub last_busy: Option<i64>,
    pub last_check: Option<i64>,
    pub transport_error: Option<i64>,
    /// Why the local stream of the latest lost turn ended. Absent in snapshots
    /// from older builds, and an unreadable value is dropped, not an error.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "CloudDisconnect::lenient")]
    pub disconnect: Option<CloudDisconnect>,
    pub warned: bool,
    pub disconnected: bool,
}

/// Whose exec stream answered with a receipt. Saved with it, because the worker's own fields may
/// have changed by the time anyone reads it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReceiptBinding {
    pub generation: i64,
    pub session: String,
    pub account: String,
    pub env: Option<String>,
}

impl ReceiptBinding {
    pub(crate) fn matches(&self, t: &Thread) -> bool {
        self.generation == t.generation && Some(&self.session) == t.session_id.as_ref()
            && Some(&self.account) == t.account_id.as_ref() && self.env == t.cloud_env
    }
}

/// What Council itself saw when a cloud turn's local stream was lost. It is a
/// label, never CLI text, and it says nothing about the network or the task.
/// A user stop, a provider failure and a busy rejection are not disconnects.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CloudDisconnectCause {
    /// The CLI itself reported that its stream was lost.
    StreamError,
    /// Output closed cleanly with no terminal event.
    EofWithoutTerminal,
    /// A line that is not a typed JSON event.
    MalformedStream,
    /// Readable events that cannot be bound to this task, or contradict each other.
    AmbiguousStream,
    /// Reading the launcher's output failed.
    ReadFailure,
    /// The launcher exited unsuccessfully with no terminal event.
    LauncherExit,
    /// A verified result could not be committed locally.
    OutcomeNotRecorded,
    /// Written by a newer build.
    #[serde(other)]
    Unknown,
}

/// Enum, numbers and validated IDs only, so nothing a CLI printed can be stored here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CloudDisconnect {
    pub cause: CloudDisconnectCause,
    pub at: i64,
    /// Council's local ID for the explicit turn whose stream was lost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<String>,
    /// The follow-up row that turn was sending, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// The Codex task the turn was bound to, if a receipt had pinned one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// The last provider progress seen before the loss. Never a local event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_progress: Option<i64>,
    /// Only with `launcher_exit`, and only when the launcher returned a code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// The timeline already has this episode's one notice. Stored with the
    /// record, so a restart neither repeats the notice nor loses it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub noticed: bool,
}

impl CloudDisconnect {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(cause: CloudDisconnectCause, at: i64, turn: Option<&str>, item: Option<&str>,
        task: Option<&str>, last_progress: Option<i64>, exit_code: Option<i32>) -> Self {
        Self {
            cause, at, turn: turn.map(str::to_owned), item: item.map(str::to_owned),
            task: task.map(str::to_owned), last_progress, exit_code, noticed: false,
        }.clean()
    }

    /// Only fills a missing task, and only with a well-formed ID. The caller
    /// proves that the ID was pinned for this record's own turn.
    pub(crate) fn bind_task(&mut self, task: &str) -> bool {
        if self.task.is_some() || !valid_codex_id(task) { return false; }
        self.task = Some(task.to_owned());
        true
    }

    // IDs are opaque tokens. Anything else is dropped, on write and on read.
    fn clean(mut self) -> Self {
        for id in [&mut self.turn, &mut self.item, &mut self.task] {
            if id.as_deref().is_some_and(|id| !valid_codex_id(id)) { *id = None; }
        }
        self.last_progress = self.last_progress.filter(|&at| at > 0 && at <= self.at);
        if self.cause != CloudDisconnectCause::LauncherExit { self.exit_code = None; }
        self
    }

    fn lenient<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Option<Self>, D::Error> {
        let value = Option::<serde_json::Value>::deserialize(d)?;
        Ok(value.and_then(|v| serde_json::from_value::<Self>(v).ok()).map(Self::clean))
    }
}

/// One interrupted turn. Carry its original wall deadline across process
/// loss, but never transfer that deadline to a different task or account.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CloudRecovery {
    pub deadline_ms: i64,
    pub timed_out: bool,
    manual: bool,
    generation: i64,
    session: String,
    account: String,
    env: Option<String>,
}

/// What Council knows about a Claude web session, derived on read. All it can see are the session's
/// check-ins and pushes, and these times are when it first saw them.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WebSession {
    /// "starting": launched, no sign yet. "working": a recent sign. "asked": it waits for an answer.
    /// "messaged": sent something, no sign since. "quiet": no sign for too long. "finished": it marked
    /// its latest message finished. "stopped": its turn ended without that, and only a message makes it go on. "unread": no recent sign, and Council hasn't looked since either.
    pub state: &'static str,
    /// The newest sign of the session that has the work now.
    pub sign_at: Option<i64>,
    pub check_in_at: Option<i64>,
    pub check_in: Option<String>,
    pub pushed_at: Option<i64>,
    /// How its turn ended, when it is "stopped": "finished", or "failed" and the kind of error.
    pub ended: Option<String>,
}

/// Derived on read. Never persist a relative age or a connectivity verdict.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CloudStatus {
    pub connectivity: &'static str,
    pub provider_status: &'static str,
    pub passive_reconciliation: &'static str,
    pub recovery: &'static str,
    pub recovery_deadline_ms: Option<i64>,
    pub provider_progress_age_minutes: Option<i64>,
    pub inactivity_age_minutes: Option<i64>,
    pub busy_age_minutes: Option<i64>,
}

impl CloudMonitor {
    pub(crate) const QUIET_MS: i64 = 45 * 60_000;
    pub(crate) const RECOVERY_MS: i64 = 30_000;

    pub(crate) fn deadline(&self) -> Option<i64> {
        self.recovery.as_ref().filter(|r| !r.timed_out && !r.manual).map(|r| r.deadline_ms)
    }

    /// Its turn has an outcome, was rejected, or was written to the timeline.
    pub(crate) fn clear_receipt(&mut self) {
        self.receipt_turn = None;
        self.receipt_item = None;
        self.receipt_binding = None;
    }

    pub(crate) fn stop_recovery(&mut self) {
        if let Some(r) = &mut self.recovery { r.manual = true; }
    }

    // Called only for a new, receipt-bound turn/item or authoritative
    // terminal event. Registration, receipt, busy and EOF never call this.
    pub(crate) fn provider_evidence(&mut self, generation: i64, now: i64, terminal: bool) {
        if self.recovery.as_ref().is_some_and(|r| r.generation == generation
            && now >= r.deadline_ms.saturating_sub(Self::RECOVERY_MS)
            && (terminal || r.manual || now < r.deadline_ms))
        {
            self.recovery = None;
        }
    }

    fn age_ms(at: Option<i64>, now: i64) -> Option<i64> {
        at.filter(|&at| at > 0 && at <= now).map(|at| now - at)
    }

    /// Only an observed provider item counts. Neither a local check nor an
    /// active-turn rejection establishes when the task last made progress.
    pub fn progress_age_minutes(&self, now: i64) -> Option<i64> {
        Self::age_ms(self.last_activity, now).map(|ms| ms / 60_000)
    }

    // T186 could move since forward on a local send or turn.started. A
    // retained provider item takes precedence. Without one, measure the
    // observation window from launch, never from updated_at or a busy note.
    pub(crate) fn restore_clock(&mut self, started_at: Option<i64>, now: i64) {
        self.last_activity = self.last_activity.filter(|&at| at > 0 && at <= now);
        if self.last_activity.is_none() { self.activity = None; }
        self.since = self.last_activity.or_else(|| {
            started_at.into_iter().chain([self.since]).filter(|&at| at > 0 && at <= now).min()
        }).unwrap_or(0);
    }

    pub(crate) fn inactivity_ms(&self, now: i64) -> Option<i64> {
        Self::age_ms(self.last_activity, now).or_else(|| Self::age_ms(Some(self.since), now))
    }

    pub(crate) fn quiet(&self, now: i64) -> bool {
        self.inactivity_ms(now).is_some_and(|ms| ms >= Self::QUIET_MS)
    }

    pub(crate) fn status(&self, generation: i64, now: i64) -> CloudStatus {
        let connected = self.recovery.is_none() && !self.passive && !self.disconnected
            && self.stream_generation == Some(generation)
            && matches!(self.state.as_str(), "live" | "stale")
            && Self::age_ms(self.last_event, now).is_some_and(|ms| ms < Self::QUIET_MS);
        let busy = Self::age_ms(self.last_busy, now);
        let timed_out = self.recovery.as_ref().is_some_and(|r| r.timed_out);
        let provider_status = if timed_out {
            "unknown"
        } else if self.quiet(now) && !matches!(self.state.as_str(), "completed" | "failed") {
            "stale"
        } else if connected {
            "live"
        } else if self.state == "busy" && !self.passive && busy.is_some_and(|ms| ms < Self::QUIET_MS) {
            "busy_at_last_attempt"
        } else {
            "unknown"
        };
        CloudStatus {
            connectivity: if connected { "confirmed" } else { "unknown" },
            provider_status,
            passive_reconciliation: "unsupported",
            recovery: if timed_out { "timed_out" } else if self.deadline().is_some() { "pending" }
                else if self.recovery.is_some() { "unconfirmed" } else { "none" },
            recovery_deadline_ms: self.deadline(),
            provider_progress_age_minutes: self.progress_age_minutes(now),
            inactivity_age_minutes: self.inactivity_ms(now).map(|ms| ms / 60_000),
            busy_age_minutes: busy.map(|ms| ms / 60_000),
        }
    }

    pub(crate) fn detach(&mut self, now: i64) {
        self.disconnected = true;
        self.stream_generation = None;
        self.state = if self.quiet(now) { "stale" } else { "unknown" }.into();
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Thread {
    /// Per-operation evidence only. Never saved, returned to clients or restored.
    #[serde(skip)]
    pub(crate) owner_rename: Option<crate::github::reservation::VerifiedRename>,
    pub cloud_monitor: Option<CloudMonitor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud_status: Option<CloudStatus>,
    /// Only on threads read for a client (see `web_watch::describe`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_session: Option<WebSession>,
    pub id: String,
    pub project_id: String,
    pub number: i64,
    pub title: String,
    pub task: String,
    pub backend: String,
    pub account_id: Option<String>,
    pub model: Option<String>,
    pub profile: String,
    pub status: String,
    pub session_id: Option<String>,
    pub generation: i64,
    pub worktree_path: Option<String>,
    pub branch: Option<String>,
    pub base: Option<String>,
    pub issue: Option<i64>,
    pub pr_url: Option<String>,
    pub started_at: Option<i64>,
    pub updated_at: Option<i64>,
    pub last_activity: Option<String>,
    pub created_by: String,
    pub error: Option<String>,
    pub plan: Option<serde_json::Value>,
    pub extra_allow: Vec<String>,
    /// worker | coordinator | reviewer
    pub kind: String,
    /// Graphical work: concept art first, and the user signs off the visuals before its PR.
    pub visual: bool,
    /// Runs as a cloud task (Codex cloud), not on this computer: no local worktree; its work arrives
    /// as a pushed branch.
    pub cloud: bool,
    /// Codex cloud environment id (empty = OpenAI's default environment with the repo checked out).
    pub cloud_env: Option<String>,
}

const CODEX_INTERRUPTED: &str = "Local monitoring stopped. Codex task status unknown. Resume restores only the local monitor.";

impl Thread {
    pub(crate) fn codex_interrupted(&self) -> bool {
        self.status == "stopped" && self.error.as_deref() == Some(CODEX_INTERRUPTED)
            && self.cloud && self.backend == "codex" && self.kind == "worker" && !self.codex_history_only()
    }

    /// The remote turn may still be running, whatever the local status says.
    pub(crate) fn codex_recovery_held(&self) -> bool {
        self.cloud && self.backend == "codex" && self.kind == "worker" && self.status != "done"
            && !self.codex_history_only() && (self.codex_interrupted()
                || self.cloud_monitor.as_ref().is_some_and(|m| m.recovery.is_some()))
    }

    /// Council lost sight of this Codex turn, and `QUIET_MS` have passed since both its last
    /// progress and the loss. It may still run, but nothing will ever report its end here. A turn
    /// that a restart cut off counts from the restored monitor's deadline. One that was lost
    /// before that keeps its own time: the restart only watches, and sends nothing.
    pub(crate) fn codex_lost_quiet(&self, now: i64) -> bool {
        let Some(m) = self.cloud_monitor.as_ref().filter(|_| self.cloud && self.backend == "codex" && self.kind == "worker") else {
            return false;
        };
        if !m.disconnected || matches!(m.state.as_str(), "completed" | "failed") || (m.recovery.is_none() && m.disconnect.is_none()) {
            return false;
        }
        let lost = m.disconnect.as_ref().map(|d| d.at).or(m.recovery.as_ref().map(|r| r.deadline_ms));
        [Some(m.since), m.last_activity, m.last_event, m.transport_error, lost]
            .into_iter().flatten().max().is_some_and(|at| now - at >= CloudMonitor::QUIET_MS)
    }

    /// A cloud launch ended here without a confirmed session, and nothing about it changed for `QUIET_MS`.
    pub(crate) fn launch_quiet(&self, now: i64) -> bool {
        self.cloud && self.kind == "worker" && matches!(self.status.as_str(), "failed" | "stopped" | "done")
            && self.session_id.as_deref().is_none_or(|s| s.trim().is_empty())
            && self.started_at.max(self.updated_at).is_some_and(|at| now - at >= CloudMonitor::QUIET_MS)
    }

    pub(crate) fn original_repo(&self, current: &str) -> Option<&str> {
        self.owner_rename.as_ref()?.original_for(self, current)
    }

    /// Like `original_repo`, but a proof for another worker, session or name is an error.
    pub(crate) fn proven_original(&self, current: &str) -> Result<Option<&str>> {
        if self.owner_rename.is_none() { return Ok(None); }
        self.original_repo(current).map(Some)
            .context("The verified repository transfer does not match this worker and destination")
    }

    /// A read-only Codex cloud thread from a version that allowed them without a verdict path:
    /// history only. Cloud reviewers started by this version (autopilot, or the coordinator's
    /// `cloud-review`) are live workers whose verdict Council reads from their final message.
    pub(crate) fn codex_history_only(&self) -> bool {
        self.kind == "worker" && self.cloud && self.backend == "codex" && self.profile == "read_only"
            && !matches!(self.created_by.as_str(), "autopilot" | "cloud-review")
    }
}

fn valid_codex_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.starts_with('-')
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Item {
    pub id: String,
    pub thread_id: String,
    pub kind: String,
    pub label: String,
    pub text: String,
    pub data: Option<serde_json::Value>,
    pub status: Option<String>,
    #[serde(rename = "ref")]
    pub ref_: Option<String>,
    pub created_at: i64,
}

// The timeline row is also the durable outbox entry. Never reconstruct the
// queue from user text, timestamps, or messages from before this feature.
pub(super) const CLOUD_OPEN: &str = "kind='user' AND status IN ('cloud_pending','cloud_queued','cloud_sending','cloud_retry','cloud_rejected','cloud_uncertain')";

// Shared by the v24 reconciliation and the atomic launch claim. T191's
// native reservations have no started_at yet. A legacy start stamp is
// permitted only for Codex, after the v23 classifier established provenance.
pub(super) const UNSENT_LAUNCH: &str = "
    kind='worker' AND generation=0 AND session_id IS NULL AND error IS NULL
    AND (visual=0 OR backend='codex') AND cloud_monitor IS NULL
    AND (backend='codex' OR (backend='claude' AND started_at IS NULL))
    AND (profile IN ('edit_in_worktree','edit_and_push') OR (profile='read_only' AND created_by IN ('autopilot','cloud-review')))
    AND length(trim(branch))>0 AND length(trim(base))>0
    AND length(trim(account_id))>0 AND length(trim(reserved_repo))>0
    AND NOT EXISTS (SELECT 1 FROM events e WHERE e.owner_kind='thread' AND e.owner_id=threads.id)
    AND NOT EXISTS (SELECT 1 FROM thread_items i WHERE i.thread_id=threads.id
        AND (i.kind IN ('assistant','tool') OR (i.kind='user' AND i.status GLOB 'cloud_*')))";

impl Store {
    /// A cloud launch that may have created a task Council has no trusted session for (the same test
    /// as `optimization::holds`). A launch that never got that far, or that Codex refused, did not.
    pub(crate) fn cloud_launch_unconfirmed(&self, t: &Thread) -> Result<bool> {
        if !t.cloud || t.backend != "codex" || !matches!(t.status.as_str(), "failed" | "stopped")
            || crate::projects::cloud_capacity::never_created(t.error.as_deref())
            || t.error.as_deref().is_some_and(|e| e.contains("No prompt sent.")) {
            return Ok(false);
        }
        Ok(self.conn().query_row(
            "SELECT cloud_phase='conflict' OR (cloud_phase='sent' AND length(trim(coalesce(session_id,'')))=0) FROM threads WHERE id=?",
            [&t.id], |r| r.get(0))?)
    }

    pub(crate) fn cloud_head(&self, thread: &str) -> Result<Option<Item>> {
        Self::cloud_head_in(&self.conn(), thread)
    }

    pub(crate) fn cloud_head_in(c: &rusqlite::Connection, thread: &str) -> Result<Option<Item>> {
        Ok(c.query_row(
            &format!("SELECT {ITEM_COLS} FROM thread_items WHERE thread_id=?1 AND {CLOUD_OPEN} ORDER BY rowid LIMIT 1"),
            [thread], item_row,
        ).optional()?)
    }

    /// Every message to a Codex task that is waiting or on its way, oldest first.
    pub(crate) fn cloud_open(&self, thread: &str) -> Result<Vec<Item>> {
        let c = self.conn();
        let mut stmt = c.prepare(&format!("SELECT {ITEM_COLS} FROM thread_items WHERE thread_id=?1 AND {CLOUD_OPEN} ORDER BY rowid"))?;
        let rows = stmt.query_map([thread], item_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub(crate) fn enqueue_codex_followup(&self, t: &Thread, label: &str, text: &str) -> Result<Item> {
        self.enqueue_codex_receipt(t, label, text, None)
    }

    // The unique (ref, thread_id) receipt index also prevents a second
    // supervisor from inserting the same transport request concurrently.
    pub(crate) fn enqueue_codex_receipt(&self, t: &Thread, label: &str, text: &str, receipt: Option<&str>) -> Result<Item> {
        let id = uuid::Uuid::new_v4().to_string();
        let c = self.conn();
        let data = serde_json::json!({"session": t.session_id, "account": t.account_id, "env": t.cloud_env});
        c.query_row(
            &format!("INSERT INTO thread_items(id,thread_id,kind,label,text,data,status,created_at,ref)
             SELECT ?1,id,'user',?2,?3,?4,CASE WHEN EXISTS (
                 SELECT 1 FROM thread_items WHERE thread_id=?5 AND kind='user'
                 AND status IN ('cloud_pending','cloud_rejected','cloud_uncertain'))
                 THEN 'cloud_pending' ELSE 'cloud_queued' END,?6,?11
             FROM threads WHERE id=?5 AND generation=?7 AND cloud=1 AND backend='codex'
               AND (profile IN ('edit_in_worktree','edit_and_push') OR (profile='read_only' AND backend='codex' AND created_by IN ('autopilot','cloud-review')))
               AND cloud_phase='sent' AND length(trim(session_id))>0
               AND session_id=?8 AND account_id=?9 AND cloud_env IS ?10 AND status!='done'
             RETURNING {ITEM_COLS}"),
            params![id, label, text, data.to_string(), t.id, now_ms(), t.generation, t.session_id, t.account_id, t.cloud_env, receipt],
            item_row,
        ).context("The cloud worker changed. Refresh before sending.")
    }

    // Compare and swap the oldest unresolved item only. Bind recovery to
    // the original remote task even when the local generation has changed.
    pub(crate) fn cloud_transition(&self, thread: &str, generation: i64, id: &str, from: &str, to: &str) -> Result<Item> {
        Self::cloud_transition_in(&self.conn(), thread, generation, id, from, to)
    }

    fn cloud_transition_in(c: &rusqlite::Connection, thread: &str, generation: i64,
        id: &str, from: &str, to: &str) -> Result<Item> {
        c.query_row(&format!(
            "UPDATE thread_items SET status=?1 WHERE id=?2 AND thread_id=?3 AND status=?4
             AND id=(SELECT id FROM thread_items WHERE thread_id=?3 AND {CLOUD_OPEN} ORDER BY rowid LIMIT 1)
             AND EXISTS (SELECT 1 FROM threads WHERE id=?3 AND generation=?5 AND cloud=1 AND backend='codex'
                AND cloud_phase='sent' AND length(trim(session_id))>0 AND status!='done'
                AND ((profile IN ('edit_in_worktree','edit_and_push') OR (profile='read_only' AND backend='codex' AND created_by IN ('autopilot','cloud-review'))) OR
                     (profile='read_only' AND kind='worker' AND ?4='cloud_uncertain'
                      AND ?1='cloud_acknowledged' AND status IN ('stopped','idle','failed','usage_limit')
                      AND started_at IS NOT NULL AND length(trim(reserved_repo))>0
                      AND length(trim(account_id))>0 AND EXISTS (
                          SELECT 1 FROM accounts a WHERE a.id=threads.account_id AND a.kind='codex')))
                AND session_id=json_extract(thread_items.data,'$.session')
                AND account_id=json_extract(thread_items.data,'$.account')
                AND json_type(thread_items.data,'$.env') IN ('text','null')
                AND cloud_env IS json_extract(thread_items.data,'$.env'))
             RETURNING {ITEM_COLS}"),
            params![to, id, thread, from, generation],
            item_row,
        ).context("Cloud queue or task changed. Check the oldest pending message.")
    }

    /// Take back the oldest open message. With `release`, everything held behind it is queued in the
    /// same step: a message released alone would leave the ones after it held with nothing to free them.
    pub(crate) fn cloud_withdraw(&self, thread: &str, generation: i64, item: &Item, release: bool) -> Result<Vec<Item>> {
        let c = self.conn();
        let tx = c.unchecked_transaction()?;
        let from = item.status.as_deref().unwrap_or_default();
        let mut changed = vec![Self::cloud_transition_in(&tx, thread, generation, &item.id, from, "cloud_acknowledged")?];
        if release {
            let mut stmt = tx.prepare(&format!(
                "UPDATE thread_items SET status='cloud_queued' WHERE thread_id=?1 AND kind='user' AND status='cloud_pending'
                 AND EXISTS (SELECT 1 FROM threads WHERE id=?1 AND generation=?2
                    AND session_id=json_extract(thread_items.data,'$.session')
                    AND account_id=json_extract(thread_items.data,'$.account')
                    AND cloud_env IS json_extract(thread_items.data,'$.env'))
                 RETURNING {ITEM_COLS}"))?;
            let rows = stmt.query_map(params![thread, generation], item_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
            changed.extend(rows);
        }
        tx.commit()?;
        Ok(changed)
    }

    // A crash between spawn and receipt cannot be distinguished from an
    // accepted message. A retry timer, in contrast, follows a known rejection.
    pub(crate) fn pause_cloud(&self, run: Option<(&str, i64)>) -> Result<Vec<Item>> {
        Self::pause_cloud_rows(&self.conn(), run)
    }

    fn pause_cloud_rows(c: &rusqlite::Connection, run: Option<(&str, i64)>) -> Result<Vec<Item>> {
        let mut stmt = c.prepare(&format!(
            "UPDATE thread_items SET status=CASE status
               WHEN 'cloud_sending' THEN 'cloud_uncertain'
               WHEN 'cloud_retry' THEN 'cloud_rejected' ELSE 'cloud_pending' END
             WHERE kind='user' AND status IN ('cloud_sending','cloud_retry','cloud_queued')
             AND (?1 IS NULL OR (thread_id=?1 AND EXISTS (SELECT 1 FROM threads WHERE id=?1 AND generation=?2)))
             RETURNING {ITEM_COLS}"))?;
        let rows = stmt.query_map(params![run.map(|r| r.0), run.map(|r| r.1)], item_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

fn project_row(r: &Row) -> rusqlite::Result<Project> {
    let dwa: String = r.get(9)?;
    Ok(Project {
        id: r.get(0)?,
        name: r.get(1)?,
        short: r.get(2)?,
        instructions: r.get(3)?,
        repo_path: r.get(4)?,
        base_branch: r.get(5)?,
        github_repo: r.get(6)?,
        coordinator_backend: r.get(7)?,
        coordinator_account_id: r.get(8)?,
        default_worker_accounts: serde_json::from_str(&dwa).unwrap_or_default(),
        worker_tools: serde_json::from_str(&r.get::<_, String>(12)?).unwrap_or_default(),
        coordinator_prompt: r.get(13)?,
        reviewer_account_id: r.get(14)?,
        both_reply: r.get(15)?,
        board: r.get(16)?,
        coordinator_rules: r.get(17)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
    })
}
const PROJECT_COLS: &str = "id, name, short, instructions, repo_path, base_branch, github_repo, coordinator_backend, coordinator_account_id, default_worker_accounts, created_at, updated_at, worker_tools, coordinator_prompt, reviewer_account_id, both_reply, board, coordinator_rules";

fn thread_row(r: &Row) -> rusqlite::Result<Thread> {
    let plan: Option<String> = r.get(21)?;
    let extra: String = r.get(22)?;
    Ok(Thread {
        owner_rename: None,
        id: r.get(0)?,
        project_id: r.get(1)?,
        number: r.get(2)?,
        title: r.get(3)?,
        task: r.get(4)?,
        backend: r.get(5)?,
        account_id: r.get(6)?,
        model: r.get(7)?,
        profile: r.get(8)?,
        status: r.get(9)?,
        session_id: r.get(10)?,
        worktree_path: r.get(11)?,
        branch: r.get(12)?,
        base: r.get(13)?,
        issue: r.get(14)?,
        pr_url: r.get(15)?,
        started_at: r.get(16)?,
        updated_at: r.get(17)?,
        last_activity: r.get(18)?,
        created_by: r.get(19)?,
        error: r.get(20)?,
        plan: plan.and_then(|p| serde_json::from_str(&p).ok()),
        extra_allow: serde_json::from_str(&extra).unwrap_or_default(),
        kind: r.get(23)?,
        visual: r.get(24)?,
        cloud: r.get(25)?,
        cloud_env: r.get(26)?,
        generation: r.get(27)?,
        cloud_monitor: r.get::<_, Option<String>>(28)?.and_then(|s| serde_json::from_str(&s).ok()),
        cloud_status: None,
        web_session: None,
    })
}
const THREAD_COLS: &str = "id, project_id, number, title, task, backend, account_id, model, profile, status, session_id, worktree_path, branch, base, issue, pr_url, started_at, updated_at, last_activity, created_by, error, plan, extra_allow, kind, visual, cloud, cloud_env, generation, cloud_monitor";

// Project cloud evidence even when auto-resume is off or the CLI is
// unavailable. Reading a thread must never change its snapshot or history.
// `streams` is only for reads outside a transaction: one that rolls back must leave nothing there.
fn thread_with_history(c: &rusqlite::Connection, r: &Row, streams: Option<&mut Streams>) -> rusqlite::Result<Thread> {
    let mut t = thread_row(r)?;
    if !t.cloud || t.backend != "codex" || t.kind != "worker" { return Ok(t); }
    let now = now_ms();
    t.last_activity = None; // pre-monitor builds also stored local busy messages here
    if t.error.as_deref() == Some("Council was closed while this worker was running. Resume to continue.") {
        t.error = None;
    }
    let history = t.codex_history_only();
    let sent = r.get::<_, String>("cloud_phase")? == "sent";
    let pinned = sent && t.session_id.as_deref().is_some_and(valid_codex_id) && t.generation >= 0;
    let saved = t.cloud_monitor.take();
    t.cloud_monitor = if pinned {
        retained_monitor(c, &t, saved, now, streams)?
    } else if sent && !history && t.session_id.is_none() {
        // A creation attempt may have local diagnostics before its receipt.
        saved.filter(|m| m.last_event.is_none() && m.last_activity.is_none() && m.last_busy.is_none())
    } else {
        None
    };
    if let Some(m) = &mut t.cloud_monitor {
        m.restore_clock(t.started_at, now);
        if !pinned || t.status != "working" || m.passive || m.stream_generation != Some(t.generation) {
            m.stream_generation = None;
            m.disconnected = true;
        }
        if !history && !matches!(m.state.as_str(), "completed" | "failed" | "unsupported" | "unavailable") {
            let status = m.status(t.generation, now);
            if status.provider_status == "stale" {
                m.state = "stale".into();
            } else if (m.state == "live" && status.connectivity != "confirmed")
                || ((m.passive || t.status != "working") && matches!(m.state.as_str(), "busy" | "connecting"))
            {
                m.detach(now);
            }
        }
    }
    let mut status = t.cloud_monitor.as_ref().unwrap_or(&CloudMonitor::default()).status(t.generation, now);
    if history { status.provider_status = "unknown"; }
    t.cloud_status = Some(status);
    Ok(t)
}

/// By thread ID.
pub(super) type Streams = std::collections::HashMap<String, Stream>;

/// How often a worker's saved stream names its session (`receipts`) or another one (`conflicts`).
#[derive(Clone, Default)]
pub(super) struct Stream {
    session: Option<String>,
    /// The last event that was counted.
    seq: i64,
    receipts: i64,
    conflicts: i64,
}

/// Every read of a thread asks for this, and a stream can have thousands of long events. They are
/// only ever added, with a rising `seq`, so count just the ones that came since the last read.
fn stream(c: &rusqlite::Connection, t: &Thread, streams: Option<&mut Streams>) -> rusqlite::Result<Stream> {
    let last: i64 = c.query_row("SELECT coalesce(max(seq),0) FROM events WHERE owner_kind='thread' AND owner_id=?1", [&t.id], |r| r.get(0))?;
    let mut seen = streams.as_ref().and_then(|s| s.get(&t.id)).filter(|s| s.session == t.session_id && s.seq <= last).cloned()
        .unwrap_or_else(|| Stream { session: t.session_id.clone(), seq: i64::MIN, ..Default::default() });
    if seen.seq < last {
        let (receipts, conflicts): (i64, i64) = c.query_row(
            "SELECT count(*) FILTER (WHERE json_extract(raw,'$.type')='thread.started'),
                 count(*) FILTER (WHERE json_type(raw,'$.thread_id') IS NOT 'text'
                 OR json_extract(raw,'$.thread_id') IS NOT ?2)
             FROM events WHERE owner_kind='thread' AND owner_id=?1 AND seq>?3 AND seq<=?4
               AND CASE WHEN json_valid(raw) THEN json_extract(raw,'$.type')='thread.started'
                        OR json_type(raw,'$.thread_id') IS NOT NULL END",
            params![t.id, t.session_id, seen.seq, last], |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        seen = Stream { seq: last, receipts: seen.receipts + receipts, conflicts: seen.conflicts + conflicts, ..seen };
        if let Some(streams) = streams { streams.insert(t.id.clone(), seen.clone()); }
    }
    Ok(seen)
}

// T208 read-only history stays inert. Writable pre-monitor workers may
// recover historical items only with a matching provider receipt.
fn retained_monitor(c: &rusqlite::Connection, t: &Thread, saved: Option<CloudMonitor>, now: i64, streams: Option<&mut Streams>) -> rusqlite::Result<Option<CloudMonitor>> {
    use crate::backends::codex::{rejected_busy, stream_error};
    let Stream { receipts, conflicts, .. } = stream(c, t, streams)?;
    if conflicts > 0 {
        // Preserve the timeline, but do not attribute it to a conflicting
        // session or enable acknowledgement for that session.
        return Ok(None);
    }
    // Never replace a writable T186 snapshot with older timeline events.
    if saved.is_some() && !t.codex_history_only() { return Ok(saved); }
    let mut monitor = saved.unwrap_or_default();
    if receipts > 0 {
        // v0.1.47 stored exec events. Only a terminal record at the end
        // of this session's stream certifies a previous turn outcome.
        // Read typed fields only. A later start or malformed tail is unknown.
        let tail: (Option<String>, i64, String) = c.query_row(
            "WITH tail AS (
                SELECT raw, ts FROM events WHERE owner_kind='thread' AND owner_id=?1
                ORDER BY seq DESC, id DESC LIMIT 1
             ) SELECT CASE WHEN json_valid(raw) THEN CAST(json_extract(raw,'$.type') AS TEXT) END,
               ts, CASE WHEN NOT json_valid(raw) THEN '' WHEN json_extract(raw,'$.type')='turn.failed'
                   THEN CAST(coalesce(json_extract(raw,'$.error.message'),json_extract(raw,'$.message'),'') AS TEXT)
                   ELSE '' END FROM tail",
            [&t.id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let (event, at, message) = tail;
        if at > monitor.last_event.unwrap_or(0) && at <= now {
            monitor.state = match event.as_deref() {
                Some("turn.completed") => "completed",
                Some("turn.failed") if !rejected_busy(&message) && !stream_error(&message) => "failed",
                _ => "unknown",
            }.into();
            if monitor.state != "unknown" { monitor.last_event = Some(at); }
        }
    }
    monitor.last_activity = monitor.last_activity.filter(|at| *at > 0 && *at <= now);
    if monitor.last_activity.is_none() && (receipts > 0 || t.codex_history_only()) {
        // Use the whole local timeline, independent of the visible page.
        // System notes, busy checks and user prompts are not progress.
        monitor.last_activity = c.query_row(
            "SELECT max(created_at) FROM thread_items WHERE thread_id=?1
             AND kind IN ('assistant','tool') AND created_at BETWEEN 1 AND ?2",
            params![t.id, now], |row| row.get(0),
        )?;
    }
    if monitor.last_event.is_some_and(|at| at <= 0 || at > now || monitor.last_activity.is_some_and(|last| last > at))
        || !matches!(monitor.state.as_str(), "completed" | "failed")
    {
        monitor.state = "unknown".into();
    }
    monitor.passive = t.codex_history_only();
    monitor.disconnected = true;
    Ok(Some(monitor))
}

fn item_row(r: &Row) -> rusqlite::Result<Item> {
    let data: Option<String> = r.get(5)?;
    Ok(Item {
        id: r.get(0)?,
        thread_id: r.get(1)?,
        kind: r.get(2)?,
        label: r.get(3)?,
        text: r.get(4)?,
        data: data.and_then(|d| serde_json::from_str(&d).ok()),
        status: r.get(6)?,
        ref_: r.get(7)?,
        created_at: r.get(8)?,
    })
}
const ITEM_COLS: &str = "id, thread_id, kind, label, text, data, status, ref, created_at";

/// The kind is written out: SQLite uses an index `WHERE kind='review'` only when it can read that here.
fn of_kind(kind: &'static str, rest: &str) -> String {
    format!("SELECT {ITEM_COLS} FROM thread_items WHERE thread_id=?1 AND kind='{kind}' {rest}")
}

pub fn validate_short(s: &str) -> Result<()> {
    if s.is_empty() || s.len() > 12 || !s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) {
        bail!("Short code must be 1 to 12 lowercase letters or digits (it goes into branch names)");
    }
    Ok(())
}

fn validate_project(p: &ProjectInput) -> Result<()> {
    let n = p.name.trim();
    if n.is_empty() || n.chars().count() > 80 {
        bail!("Project name must be 1 to 80 characters");
    }
    validate_short(&p.short)?;
    if p.instructions.len() > 100_000 || p.coordinator_prompt.len() > 100_000 || p.coordinator_rules.len() > 20_000 {
        bail!("Instructions are too long");
    }
    if let Some(g) = p.github_repo.as_deref().filter(|g| !g.is_empty()) {
        let ok = g.split('/').count() == 2 && g.split('/').all(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)));
        if !ok {
            bail!("GitHub repo must look like owner/repo");
        }
    }
    if let Some(b) = p.board.as_deref().filter(|b| !b.is_empty()) {
        let ok = b.split_once('/').is_some_and(|(o, n)| !o.is_empty() && o.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && n.parse::<u32>().is_ok());
        if !ok {
            bail!("Board must look like owner/number, e.g. Indenex-Studio/1");
        }
    }
    if let Some(b) = p.coordinator_backend.as_deref() {
        if !["claude", "codex"].contains(&b) {
            bail!("Unknown coordinator backend");
        }
    }
    Ok(())
}

// A project can move while an older worker still owns a branch in the original repo.
// Use the same identity rule when claiming a branch and when verifying delivery.
const BRANCH_OWNER: &str = "
    SELECT t.id, t.project_id, t.reserved_repo, t.reserved_path
    FROM threads t JOIN projects p ON t.project_id=p.id
    WHERE t.branch=?1 AND (
        t.reserved_path=?4 OR t.reserved_repo=?3 COLLATE NOCASE
        OR (t.reserved_repo IS NULL AND t.reserved_path IS NULL
            AND (p.id=?2 OR p.github_repo=?3 COLLATE NOCASE OR p.repo_path=?4))
    )";

impl Store {
    // ---- projects ----

    pub fn create_project(&self, p: &ProjectInput) -> Result<Project> {
        self.create_project_as(&uuid::Uuid::new_v4().to_string(), p)
    }

    /// A project with an ID of Council's own. One that is there already stays as it is.
    pub(crate) fn create_project_as(&self, id: &str, p: &ProjectInput) -> Result<Project> {
        validate_project(p)?;
        let t = now_ms();
        self.conn().execute(
            &format!("INSERT OR IGNORE INTO projects({PROJECT_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12, ?13, ?14, ?15, ?16, ?17)"),
            params![
                id,
                p.name.trim(),
                p.short,
                p.instructions,
                p.repo_path.as_deref().filter(|x| !x.is_empty()),
                p.base_branch.as_deref().filter(|x| !x.is_empty()),
                p.github_repo.as_deref().filter(|x| !x.is_empty()),
                p.coordinator_backend.as_deref().unwrap_or("claude"),
                p.coordinator_account_id,
                serde_json::to_string(&p.default_worker_accounts)?,
                t,
                serde_json::to_string(&p.worker_tools)?,
                p.coordinator_prompt,
                p.reviewer_account_id,
                p.both_reply,
                p.board.as_deref().filter(|b| !b.is_empty()),
                p.coordinator_rules.trim()
            ],
        )?;
        self.project(id)
    }

    pub fn update_project(&self, id: &str, p: &ProjectInput) -> Result<Project> {
        validate_project(p)?;
        let n = self.conn().execute(
            "UPDATE projects SET name=?1, short=?2, instructions=?3, repo_path=?4, base_branch=?5, github_repo=?6, coordinator_backend=?7, coordinator_account_id=?8, default_worker_accounts=?9, updated_at=?10, worker_tools=?12, coordinator_prompt=?13, reviewer_account_id=?14, both_reply=?15, board=?16, coordinator_rules=?17 WHERE id=?11",
            params![
                p.name.trim(),
                p.short,
                p.instructions,
                p.repo_path.as_deref().filter(|x| !x.is_empty()),
                p.base_branch.as_deref().filter(|x| !x.is_empty()),
                p.github_repo.as_deref().filter(|x| !x.is_empty()),
                p.coordinator_backend.as_deref().unwrap_or("claude"),
                p.coordinator_account_id,
                serde_json::to_string(&p.default_worker_accounts)?,
                now_ms(),
                id,
                serde_json::to_string(&p.worker_tools)?,
                p.coordinator_prompt,
                p.reviewer_account_id,
                p.both_reply,
                p.board.as_deref().filter(|b| !b.is_empty()),
                p.coordinator_rules.trim()
            ],
        )?;
        if n == 0 {
            bail!("no project with id {id}");
        }
        self.project(id)
    }

    pub fn project(&self, id: &str) -> Result<Project> {
        self.conn()
            .query_row(&format!("SELECT {PROJECT_COLS} FROM projects WHERE id = ?1"), params![id], project_row)
            .optional()?
            .with_context(|| format!("no project with id {id}"))
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        let c = self.conn();
        let mut st = c.prepare(&format!("SELECT {PROJECT_COLS} FROM projects ORDER BY name COLLATE NOCASE"))?;
        let rows = st.query_map([], project_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_project(&self, id: &str) -> Result<()> {
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        // Read the launch evidence before the cascade removes it.
        crate::optimization::admission::retire_in(&tx, id, None)?;
        if tx.execute(
            "DELETE FROM projects WHERE id=?1 AND NOT EXISTS (
                SELECT 1 FROM threads WHERE project_id=?1 AND cloud=1 AND backend='claude' AND status='starting'
            )", params![id])? == 0 {
            bail!("Project missing or Claude cloud launch still in progress");
        }
        crate::orchestration::review_outbox::retire_in(&tx, id)?;
        // The assistant's questions to this project's coordinator.
        tx.execute("DELETE FROM meta WHERE key LIKE 'question:' || ?1 || ':%'", params![id])?;
        tx.commit()?;
        Ok(())
    }

    // ---- threads ----

    #[allow(clippy::too_many_arguments)]
    pub fn create_thread(&self, project_id: &str, title: &str, task: &str, backend: &str, account_id: &str, model: Option<&str>, profile: &str, created_by: &str) -> Result<Thread> {
        self.create_thread_kind(project_id, title, task, backend, account_id, model, profile, created_by, "worker")
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_thread_kind(&self, project_id: &str, title: &str, task: &str, backend: &str, account_id: &str, model: Option<&str>, profile: &str, created_by: &str, kind: &str) -> Result<Thread> {
        self.insert_thread(project_id, title, task, backend, account_id, model, profile, created_by, kind, false)
    }

    /// Persist placement in the initial insert. A crash before branch setup must never turn a cloud request into a local worker.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn insert_thread(&self, project_id: &str, title: &str, task: &str, backend: &str, account_id: &str, model: Option<&str>, profile: &str, created_by: &str, kind: &str, cloud: bool) -> Result<Thread> {
        self.create_configured_thread(project_id,title,task,backend,account_id,model,profile,created_by,kind,&serde_json::json!({}),&serde_json::json!({}),false,cloud)
    }

    pub fn create_configured_thread(&self, project_id: &str, title: &str, task: &str, backend: &str, account_id: &str, model: Option<&str>, profile: &str, created_by: &str, kind: &str, facts: &serde_json::Value, policy: &serde_json::Value, managed: bool, cloud: bool) -> Result<Thread> {
        if !["worker", "coordinator", "reviewer"].contains(&kind) {
            bail!("unknown thread kind");
        }
        let t = title.trim();
        if t.is_empty() || t.chars().count() > 120 {
            bail!("Thread title must be 1 to 120 characters");
        }
        if task.trim().is_empty() || task.len() > 100_000 {
            bail!("Describe the task (up to 100,000 characters)");
        }
        if !["read_only", "edit_in_worktree", "edit_and_push"].contains(&profile) {
            bail!("Unknown permission profile");
        }
        self.project(project_id)?;
        let id = uuid::Uuid::new_v4().to_string();
        let mut connection = self.conn();
        let c = connection.transaction()?;
        // Workers are numbered 1, 2, 3…; the coordinator and reviewer get 0.
        let number: i64 = if kind == "worker" { c.query_row("SELECT COALESCE(MAX(number), 0) + 1 FROM threads WHERE project_id = ?1 AND kind = 'worker'", params![project_id], |r| r.get(0))? } else { 0 };
        c.execute(
            "INSERT INTO threads(id, project_id, number, title, task, backend, account_id, model, profile, status, created_by, updated_at, kind, cloud) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'starting', ?10, ?11, ?12, ?13)",
            params![id, project_id, number, t, task, backend, account_id, model, profile, created_by, now_ms(), kind, cloud],
        )?;
        // Persist provenance before this worker can enter the queue. A later
        // status change, policy removal or failed start cannot confer legacy rights.
        if created_by == crate::orchestration::review_host::OWNER_REVIEW {
            // Linearize enrollment with completion, before worktree setup.
            let id = facts["review_of"].as_str().context("Missing review target")?;
            if !c.query_row("SELECT EXISTS(SELECT 1 FROM optimization_work_queue
                WHERE project=? AND id=? AND phase!='done')", params![project_id,id],
                |r| r.get::<_,bool>(0))? {
                bail!("Enroll the review before the implementation completes");
            }
        }
        if managed {
            c.execute("INSERT INTO orchestration_managed(id) VALUES(?)", [&id])?;
        }
        if facts != &serde_json::json!({}) {
            c.execute("INSERT INTO orchestration_tasks(id,body) VALUES(?,?)", params![id,facts.to_string()])?;
        }
        if policy != &serde_json::json!({}) {
            let scope=serde_json::json!(["agent",id,""]).to_string();
            c.execute("INSERT INTO orchestration_policy VALUES(?,?)", params![scope,policy.to_string()])?;
        }
        c.commit()?;
        drop(connection);
        self.thread(&id)
    }

    pub fn thread(&self, id: &str) -> Result<Thread> {
        let c = self.conn();
        c.query_row(&format!("SELECT {THREAD_COLS}, cloud_phase FROM threads WHERE id = ?1"),
            params![id], |r| thread_with_history(&c, r, Some(&mut self.streams())))
            .optional()?
            .with_context(|| format!("no thread with id {id}"))
    }

    pub(crate) fn thread_exists(&self, id: &str) -> Result<bool> {
        Ok(self.conn().query_row("SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1)", [id], |r| r.get(0))?)
    }

    // Caller holds the runner registry lock through dispatch.
    pub fn check_seat(&self, project: &str, kind: &str, id: &str, account: &str, generation: i64, stopping: bool) -> Result<()> {
        let current: bool = self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM threads t JOIN projects p ON p.id=t.project_id
             WHERE t.project_id=?1 AND t.kind=?2 AND t.id=?3 AND t.account_id=?4 AND t.generation=?5
             AND t.kind IN ('coordinator','reviewer')
             AND (?6 OR CASE t.kind WHEN 'coordinator' THEN p.coordinator_account_id
                                    WHEN 'reviewer' THEN p.reviewer_account_id END = ?4)
             AND t.rowid=(SELECT max(rowid) FROM threads WHERE project_id=?1 AND kind=?2))",
            params![project, kind, id, account, generation, stopping], |row| row.get(0),
        )?;
        if !current {
            bail!("That project seat changed. Refresh before trying again.");
        }
        Ok(())
    }

    /// The project's coordinator or reviewer thread, if it has one.
    pub fn seat_thread(&self, project_id: &str, kind: &str) -> Result<Option<Thread>> {
        Ok(self
            .conn()
            .query_row(&format!("SELECT {THREAD_COLS} FROM threads WHERE project_id = ?1 AND kind = ?2 ORDER BY rowid DESC LIMIT 1"), params![project_id, kind], thread_row)
            .optional()?)
    }

    pub fn threads(&self, project_id: Option<&str>) -> Result<Vec<Thread>> {
        let c = self.conn();
        let mut st = c.prepare(&format!("SELECT {THREAD_COLS}, cloud_phase FROM threads WHERE (?1 IS NULL OR project_id = ?1) ORDER BY number"))?;
        let mut streams = self.streams();
        let rows = st.query_map(params![project_id], |r| thread_with_history(&c, r, Some(&mut streams)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The threads of all projects with a turn under way (`status::RUNNING`).
    pub fn running_threads(&self) -> Result<Vec<Thread>> {
        let c = self.conn();
        let mut st = c.prepare(&format!("SELECT {THREAD_COLS}, cloud_phase FROM threads WHERE status IN (SELECT value FROM json_each(?1)) ORDER BY number"))?;
        let mut streams = self.streams();
        let rows = st.query_map([serde_json::json!(crate::projects::status::RUNNING).to_string()], |r| thread_with_history(&c, r, Some(&mut streams)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Only lock this while holding `conn`, so that the two can't wait for each other.
    fn streams(&self) -> std::sync::MutexGuard<'_, Streams> {
        self.streams.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Every reviewer's thread, with the worker it was started to review.
    pub fn review_targets(&self) -> Result<std::collections::HashMap<String, String>> {
        let c = self.conn();
        let mut st = c.prepare(
            "SELECT id, target FROM (SELECT id, CASE WHEN json_valid(body) THEN json_extract(body, '$.review_of') END AS target FROM orchestration_tasks)
             WHERE typeof(target) = 'text'",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Set one column on a thread. `col` comes from this module's callers only.
    fn set_thread(&self, id: &str, col: &str, v: &dyn rusqlite::ToSql) -> Result<()> {
        debug_assert!(col.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        self.conn().execute(&format!("UPDATE threads SET {col} = ?1, updated_at = ?2 WHERE id = ?3"), params![v, now_ms(), id])?;
        Ok(())
    }
    /// Undo `requeue_refused_cloud` when the queue entry couldn't follow: failed and sent again,
    /// so the next queue pass finds the refused launch and tries the move once more.
    pub(crate) fn unrequeue_refused_cloud(&self, id: &str, error: Option<&str>) -> Result<()> {
        self.conn().execute(
            "UPDATE threads SET status='failed', cloud_phase='sent', error=?2, updated_at=?3
             WHERE id=?1 AND status='queued' AND cloud=1 AND session_id IS NULL",
            params![id, error, now_ms()],
        )?;
        Ok(())
    }
    pub fn set_thread_status(&self, id: &str, status: &str, error: Option<&str>) -> Result<()> {
        self.set_thread(id, "status", &status)?;
        self.set_thread(id, "error", &error)
    }
    /// Consume the only permission to create a cloud session. A crash after this
    /// update is ambiguous, so recovery always requires an existing session ID.
    pub(crate) fn begin_cloud_dispatch(&self, id: &str) -> Result<()> {
        Self::consume_dispatch(&self.conn(), id)
    }

    fn consume_dispatch(c: &rusqlite::Connection, id: &str) -> Result<()> {
        let n = c.execute(
            "UPDATE threads SET cloud_phase='sent'
             WHERE id=?1 AND cloud=1 AND status='starting' AND cloud_phase='configured'
               AND (profile IN ('edit_in_worktree','edit_and_push') OR (profile='read_only' AND created_by IN ('autopilot','cloud-review')))
               AND started_at IS NOT NULL AND session_id IS NULL AND length(trim(branch))>0
               AND length(trim(base))>0 AND length(trim(account_id))>0 AND length(reserved_repo)>0
               AND (backend='codex' OR (backend='claude' AND cloud_env IS NOT NULL))
               AND EXISTS (SELECT 1 FROM projects p WHERE p.id=threads.project_id
                 AND p.repo_path IS threads.reserved_path AND p.github_repo=threads.reserved_repo COLLATE NOCASE AND coalesce(p.base_branch,'main')=threads.base)",
            [id],
        )?;
        if n != 1 { bail!("Incomplete or previously dispatched cloud launch. Check the provider before retrying."); }
        Ok(())
    }

    /// Only a previously established session can be considered for continuity.
    /// These names select the GitHub lookups, never authorize a destination.
    pub(crate) fn worker_owner_change(&self, t: &Thread) -> Result<Option<(String, String)>> {
        if t.kind != "worker" || t.branch.is_none() || t.session_id.is_none() || t.codex_history_only() {
            return Ok(None);
        }
        Ok(self.conn().query_row(
            "SELECT w.reserved_repo, p.github_repo FROM threads w JOIN projects p ON p.id=w.project_id
             WHERE w.id=?1 AND w.project_id=?2 AND w.kind='worker' AND w.branch=?3 AND w.base=?4
               AND w.account_id=?5 AND length(trim(w.account_id))>0 AND w.backend=?6 AND w.cloud=?7
               AND w.session_id=?8 AND length(trim(w.session_id))>0 AND w.generation=?9
               AND (w.cloud=0 OR w.cloud_phase='sent') AND w.cloud_env IS ?10
               AND w.reserved_path IS p.repo_path AND coalesce(p.base_branch,'main')=w.base
               AND w.reserved_repo != p.github_repo COLLATE NOCASE",
            params![t.id, t.project_id, t.branch, t.base, t.account_id, t.backend, t.cloud,
                t.session_id, t.generation, t.cloud_env], |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional()?)
    }

    /// Match the saved reservation, including absent fields, and reject collisions
    /// in the same SQLite snapshot. Never infer a worker's destination from edits.
    pub(crate) fn check_worker_target(&self, t: &Thread, repo: Option<&str>) -> Result<()> {
        self.check_reservation(t, repo, None)
    }

    pub(crate) fn require_cloud_session(&self, t: &Thread) -> Result<()> {
        self.check_cloud_turn(t, false)
    }

    pub(crate) fn check_cloud_turn(&self, t: &Thread, initial: bool) -> Result<()> {
        self.check_reservation(t, None, Some(initial))
    }

    fn check_reservation(&self, t: &Thread, repo: Option<&str>, cloud_initial: Option<bool>) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let project = tx.query_row(&format!("SELECT {PROJECT_COLS} FROM projects WHERE id=?1"), [&t.project_id], project_row)?;
        if repo.is_some() && repo != project.github_repo.as_deref() {
            bail!("Worker reservation no longer matches the requested repository");
        }
        // Issue writes and first dispatches still require the exact saved name.
        let original = if t.owner_rename.is_some() && repo.is_none() && cloud_initial != Some(true) {
            Some(project.github_repo.as_deref().and_then(|current| t.original_repo(current))
                .context("Worker reservation no longer matches this destination")?)
        } else { None };
        let valid: bool = tx.query_row(
            &format!("SELECT (SELECT count(*) FROM ({BRANCH_OWNER}))=1 AND EXISTS(
                SELECT 1 FROM threads w JOIN projects p ON p.id=w.project_id
                WHERE w.id=?5 AND w.project_id=?2 AND w.kind='worker' AND w.branch=?1
                AND w.reserved_repo IS ?3 COLLATE NOCASE AND w.reserved_path IS ?4
                AND p.github_repo IS ?11 COLLATE NOCASE AND p.repo_path IS ?4
                AND w.base=?6 AND coalesce(p.base_branch,'main')=w.base
                AND w.backend=?7 AND w.issue IS ?8 AND w.cloud=?9 AND w.account_id IS ?10
                AND (?12 IS NULL OR (w.session_id=?12 AND w.generation=?13
                    AND w.cloud_env IS ?14 AND (w.cloud=0 OR w.cloud_phase='sent'))))"),
            params![t.branch, t.project_id, original.or(project.github_repo.as_deref()), project.repo_path, t.id,
                t.base, t.backend, t.issue, t.cloud, t.account_id, project.github_repo,
                original.and(t.session_id.as_deref()), t.generation, t.cloud_env], |r| r.get(0),
        )?;
        if !valid { bail!("Worker reservation no longer matches this destination"); }
        if original.is_some() {
            // A cloud-only reservation may have no path and thus won't appear
            // under the new slug. No *other* worker may own either name.
            let collision: bool = tx.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM ({BRANCH_OWNER}) WHERE id<>?5)"),
                params![t.branch, t.project_id, project.github_repo, project.repo_path, t.id], |r| r.get(0),
            )?;
            if collision { bail!("Worker reservation no longer matches this destination"); }
        }
        // The project, branch and reservation above are in this same snapshot.
        if let Some(initial) = cloud_initial {
            let valid: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM threads t
                 WHERE t.id=?1 AND t.generation=?6 AND t.cloud=1 AND t.cloud_phase='sent' AND t.backend=?2 AND t.session_id IS ?3
                   AND (t.profile IN ('edit_in_worktree','edit_and_push') OR (t.profile='read_only' AND t.created_by IN ('autopilot','cloud-review')))
                   AND ((?5 AND t.session_id IS NULL) OR (NOT ?5 AND length(trim(t.session_id))>0))
                   AND length(trim(t.account_id))>0 AND t.started_at IS NOT NULL
                   AND length(trim(t.branch))>0 AND length(trim(t.base))>0 AND length(t.reserved_repo)>0
                   AND t.cloud_env IS ?4 AND (t.backend='codex' OR t.cloud_env IS NOT NULL))",
                params![t.id, t.backend, t.session_id, t.cloud_env, initial, t.generation], |r| r.get(0),
            )?;
            if !valid { bail!("Unconfirmed cloud session or incomplete launch metadata. Check the provider manually. Council will not relaunch."); }
        }
        tx.commit()?;
        Ok(())
    }

    /// Promote the single validated receipt only after a successful launcher exit.
    pub(crate) fn save_cloud_receipt(&self, id: &str, session: &str) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE threads SET session_id=?2, updated_at=?3
             WHERE id=?1 AND cloud=1 AND backend='claude' AND status='starting'
             AND session_id IS NULL AND cloud_env IS NOT NULL AND cloud_phase='sent'",
            params![id, session, now_ms()],
        )?;
        if n != 1 { bail!("Claude launch changed before its receipt could be saved"); }
        Ok(())
    }

    pub(crate) fn finish_cloud_launch(&self, id: &str, session: Option<&str>, error: Option<&str>) -> Result<()> {
        let n = self.status_write(id, None, |c| c.execute(
            "UPDATE threads SET status=CASE WHEN ?3 IS NULL THEN 'cloud_pending' ELSE 'failed' END,
                error=?3, updated_at=?4
             WHERE id=?1 AND cloud=1 AND backend='claude' AND status='starting'
             AND (?3 IS NOT NULL OR (session_id=?2 AND ?2 IS NOT NULL))",
            params![id, session, error, now_ms()],
        ))?;
        if n != 1 { bail!("Cannot confirm Claude launch persistence. Check claude.ai/code before retrying"); }
        Ok(())
    }

    pub(crate) fn restore_cloud_pending(&self, t: &Thread) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE threads SET status='cloud_pending',error=NULL,last_activity=NULL,updated_at=?4
             WHERE id=?1 AND generation=?2 AND session_id=?3 AND status='stopped' AND cloud=1 AND backend='claude'",
            params![t.id, t.generation, t.session_id, now_ms()],
        )? == 1)
    }

    #[cfg(test)]
    pub(crate) fn mark_worker_done(&self, id: &str, generation: i64) -> Result<()> {
        self.finish_worker(id, generation, None).map(|_| ())
    }

    pub(crate) fn finish_worker(&self, id: &str, generation: i64,
        proof: Option<&crate::optimization::completion::Verified>) -> Result<bool> {
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let before = Self::thread_in(&tx, id)?;
        let n = tx.execute(
            "UPDATE threads SET status='done', error=NULL, last_activity=NULL, updated_at=?2
             WHERE id=?1 AND generation=?3 AND NOT (cloud=1 AND backend='claude' AND status='starting')",
            params![id, now_ms(), generation],
        )?;
        if n != 1 { bail!("Thread missing, changed or Claude cloud launch still in progress"); }
        // Learning is best effort: a record that cannot be written never holds back done.
        if let Err(e) = crate::orchestration::track_record::record_in(&tx, &before, now_ms()) {
            eprintln!("track record for {id}: {e:#}");
        }
        let applied = if self.handoffs.load(std::sync::atomic::Ordering::Acquire) && before.kind=="worker" {
            crate::optimization::completion::commit(&tx, &before, proof)?
        } else { before.status != "done" };
        tx.commit()?;
        Ok(applied)
    }

    /// Undo [`Self::finish_worker`] for a cloud worker that gets more work. False when it changed since.
    pub(crate) fn reopen_worker(&self, t: &Thread, status: &str) -> Result<bool> {
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let n = tx.execute(
            "UPDATE threads SET status=?2,error=NULL,last_activity=NULL,updated_at=?3
             WHERE id=?1 AND generation=?4 AND session_id IS ?5 AND status='done' AND cloud=1 AND kind='worker' AND cloud_phase='sent'",
            params![t.id, status, now_ms(), t.generation, t.session_id],
        )?;
        if n == 1 {
            crate::optimization::completion::reopen(&tx, t)?;
            crate::projects::reopen::begin(&tx, &t.id)?;
        }
        tx.commit()?;
        Ok(n == 1)
    }

    pub(crate) fn result_state(c: &rusqlite::Connection, t: &Thread)
        -> Result<(Project, Option<Item>, Option<Item>, Option<String>)> {
        let p = c.query_row(&format!("SELECT {PROJECT_COLS} FROM projects WHERE id=?"),
            [&t.project_id], project_row)?;
        let unique: bool = c.query_row(
            &format!("SELECT count(*)=1 AND count(CASE WHEN id=?5 AND project_id=?2
                AND reserved_repo IS ?3 COLLATE NOCASE AND reserved_path IS ?4 THEN 1 END)=1
                FROM ({BRANCH_OWNER})"),
            params![t.branch,p.id,p.github_repo,p.repo_path,t.id], |r| r.get(0))?;
        if !unique || t.base.as_deref()!=Some(p.base_branch.as_deref().unwrap_or("main")) {
            bail!("Worker destination changed");
        }
        let latest = |kind: &str| c.query_row(
            &format!("SELECT {ITEM_COLS} FROM thread_items WHERE thread_id=? AND kind=? ORDER BY rowid DESC LIMIT 1"),
            params![t.id,kind],item_row).optional();
        Ok((p, latest("review")?, latest("signoff")?, super::signoff::latest(c,&t.id)?))
    }

    #[cfg(test)]
    pub(crate) fn pin_codex_session(&self, id: &str, generation: i64, reported: &str) -> Result<()> {
        let t = self.thread(id)?;
        self.pin_codex_receipt(id, generation, t.account_id.as_deref().unwrap_or_default(), t.cloud_env.as_deref(), reported)
    }

    /// A second identity invalidates the stream, including the first event after reconnect.
    /// Commit the quarantine before returning an error so restart cannot reuse either ID.
    pub(crate) fn pin_codex_receipt(&self, id: &str, generation: i64, account: &str, env: Option<&str>, reported: &str) -> Result<()> {
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let saved: Option<String> = tx.query_row(
            "SELECT session_id FROM threads WHERE id=?1 AND cloud=1 AND backend='codex' AND cloud_phase='sent'
               AND generation=?2 AND account_id=?3 AND cloud_env IS ?4 AND (profile IN ('edit_in_worktree','edit_and_push') OR (profile='read_only' AND backend='codex' AND created_by IN ('autopilot','cloud-review')))",
            params![id, generation, account, env], |r| r.get(0),
        )?;
        let valid = valid_codex_id(reported);
        if !valid || saved.as_deref().is_some_and(|old| old != reported) {
            let old = saved.as_deref().unwrap_or("(none)");
            let new = if valid { reported } else { "(invalid)" };
            let message = format!("Codex cloud session conflict. Saved {old}, received {new}. Check chatgpt.com/codex manually. Reconnect disabled.");
            tx.execute("UPDATE threads SET cloud_phase='conflict',status='failed',error=?2,updated_at=?3 WHERE id=?1",
                params![id, message, now_ms()])?;
            tx.commit()?;
            bail!("{message}");
        }
        if saved.is_none() {
            tx.execute("UPDATE threads SET session_id=?2,updated_at=?3 WHERE id=?1", params![id, reported, now_ms()])?;
        }
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    pub fn set_thread_session(&self, id: &str, session: Option<&str>) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE threads SET session_id=?2,updated_at=?3 WHERE id=?1 AND NOT (cloud=1 AND backend='codex')",
            params![id, session, now_ms()],
        )?;
        if n != 1 { bail!("Missing thread or protected Codex cloud identity"); }
        Ok(())
    }
    /// Publish a new generation only if the single-use dispatch claim succeeds.
    pub(crate) fn begin_codex_run(&self, id: &str, account: &str, generation: i64, create: bool) -> Result<Thread> {
        self.claim_codex(id, account, generation, create, None, now_ms())
    }

    pub(crate) fn begin_codex_recovery(&self, expected: &Thread, now: i64) -> Result<Thread> {
        self.claim_codex(&expected.id, expected.account_id.as_deref().context("Missing Codex account")?,
            expected.generation, false, Some(expected), now)
    }

    fn claim_codex(&self, id: &str, account: &str, generation: i64, create: bool,
        recovery: Option<&Thread>, now: i64) -> Result<Thread> {
        if generation < 0 || generation == i64::MAX { bail!("Invalid Codex cloud generation"); }
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        // The claim replaces the monitor. A turn it still owes a result for goes to the timeline
        // first, or the claim fails.
        if !create { crate::projects::recovery::receipt::keep_in(&tx, id)?; }
        let mut t = Self::claim_run(&tx, id, account, generation)?;
        if !t.cloud || t.backend != "codex" { bail!("Expected a Codex cloud worker"); }
        if t.codex_history_only() { bail!("Read-only Codex history cannot start a worker"); }
        let prior: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM orchestration_runs WHERE id=?)",
            [id], |r| r.get(0))?;
        if create {
            if generation != 0 || prior { bail!("A Codex cloud launch was already attempted"); }
            Self::consume_dispatch(&tx, id)?;
        } else if !t.session_id.as_deref().is_some_and(valid_codex_id)
            || !tx.query_row("SELECT cloud_phase='sent' FROM threads WHERE id=?1",
            [id], |r| r.get::<_, bool>(0))? {
            bail!("Unconfirmed Codex cloud session");
        } else if prior {
            // Reattaching a monitor advances the local generation, but the
            // provider task and its requested/confirmed model are unchanged.
            let changed = tx.execute(
                "UPDATE orchestration_runs SET generation=?1, body=json_set(body,'$.generation',?1)
                 WHERE id=?2 AND generation=?3 AND account=?4 AND project=?5 AND provider='codex'
                   AND json_extract(body,'$.generation')=?3 AND json_extract(body,'$.thread_id')=?2
                   AND json_extract(body,'$.account_id')=?4 AND json_extract(body,'$.provider')='codex'
                   AND json_extract(body,'$.project_id')=?5",
                params![t.generation, id, generation, account, t.project_id],
            )?;
            if changed != 1 { bail!("Codex cloud run identity changed during restore"); }
        }
        if !create {
            self.rebind_attempt(&tx, &t, generation)?;
            // The planner counts a failed status as at least one attempt,
            // even on older tasks with no counters. A passive status change
            // must not erase that floor or count as another attempt.
            if t.status == "failed" {
                tx.execute(
                    "INSERT INTO orchestration_tasks(id,body,attempts) VALUES(?,'{}',1)
                     ON CONFLICT(id) DO UPDATE SET attempts=max(attempts,1)",
                    [id],
                )?;
            }
            // A second connection may replace a generation without going
            // through startup recovery. Never drain its in-flight rows.
            Self::pause_cloud_rows(&tx, Some((id, t.generation)))?;
            // Invalidate the old stream and save the baseline in the same
            // transaction as the generation change, before publishing a sender.
            let saved = t.cloud_monitor.take();
            let mut monitor = retained_monitor(&tx, &t, saved, now, None)?.context("Conflicting Codex history")?;
            monitor.restore_clock(t.started_at, now);
            monitor.clear_receipt();
            monitor.passive = true;
            if let Some(r) = &mut monitor.recovery {
                if r.generation != generation || r.account != account || Some(&r.session) != t.session_id.as_ref()
                    || r.env != t.cloud_env {
                    bail!("Codex recovery identity changed");
                }
                r.generation = t.generation;
                r.manual = recovery.is_none();
            }
            if let Some(expected) = recovery {
                if !t.codex_interrupted() || !expected.codex_interrupted()
                    || monitor.recovery.as_ref().is_some_and(|r| r.timed_out)
                    || t.session_id != expected.session_id || t.cloud_env != expected.cloud_env
                    || t.project_id != expected.project_id || t.profile != expected.profile {
                    bail!("Interrupted Codex task changed before recovery");
                }
                // An existing deadline is kept. Reopening never extends it.
                monitor.recovery.get_or_insert(CloudRecovery {
                    deadline_ms: now.saturating_add(CloudMonitor::RECOVERY_MS),
                    generation: t.generation, account: account.into(), env: t.cloud_env.clone(),
                    session: t.session_id.clone().context("Missing Codex session")?, timed_out: false, manual: false,
                });
                // Arm before publishing the sender. A crash here must leave
                // an interrupted worker for the next startup scan.
                tx.execute("UPDATE threads SET status='working',error=NULL WHERE id=?1", [id])?;
            }
            // Someone restored the monitor of an interrupted turn by hand. That isn't on a deadline,
            // but it says no more about the turn, which keeps its reservation until Codex answers.
            if recovery.is_none() && t.codex_interrupted() && monitor.recovery.is_none()
                && !matches!(monitor.state.as_str(), "completed" | "failed") {
                monitor.recovery = Some(CloudRecovery {
                    deadline_ms: now.saturating_add(CloudMonitor::RECOVERY_MS),
                    generation: t.generation, account: account.into(), env: t.cloud_env.clone(),
                    session: t.session_id.clone().context("Missing Codex session")?, timed_out: false, manual: true,
                });
            }
            if monitor.recovery.is_none() && monitor.state == "completed" && monitor.last_event.is_some_and(|at| at > 0 && at <= now) {
                monitor.stream_generation = None;
                monitor.disconnected = true;
            } else {
                monitor.detach(now);
            }
            tx.execute("UPDATE threads SET cloud_monitor=?2 WHERE id=?1",
                params![id, serde_json::to_string(&monitor)?])?;
            t.cloud_status = Some(monitor.status(t.generation, now));
            t.cloud_monitor = Some(monitor);
        }
        tx.commit()?;
        Ok(t)
    }

    /// Linearize expiry against provider writes and generation replacement.
    /// Do not use the ordinary Stop path (cleanup, queue release, model wake),
    /// and never write a notice or queue outcome: the remote result is unknown.
    pub(crate) fn expire_codex_recovery(&self, t: &Thread, now: i64) -> Result<Option<(Thread, Vec<Item>)>> {
        let Some(deadline) = t.cloud_monitor.as_ref().and_then(CloudMonitor::deadline) else { return Ok(None) };
        if now < deadline { return Ok(None); }
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE threads SET status='stopped',updated_at=?7,
                error='Local monitor stopped after 30 seconds. Remote Codex state unknown. The task may still be running. Check chatgpt.com/codex.',
                cloud_monitor=json_set(cloud_monitor,'$.recovery.timed_out',json('true'),'$.recovery.notice_pending',json('true'),
                    '$.passive',json('true'),'$.disconnected',json('true'),'$.stream_generation',NULL,'$.state','unknown')
             WHERE id=?1 AND generation=?2 AND account_id=?3 AND session_id=?4 AND cloud_env IS ?5
               AND kind='worker' AND cloud=1 AND backend='codex' AND cloud_phase='sent'
               AND (profile IN ('edit_in_worktree','edit_and_push') OR (profile='read_only' AND backend='codex' AND created_by IN ('autopilot','cloud-review'))) AND status='working'
               AND json_extract(cloud_monitor,'$.recovery.generation')=?2
               AND json_extract(cloud_monitor,'$.recovery.account')=?3
               AND json_extract(cloud_monitor,'$.recovery.session')=?4
               AND json_extract(cloud_monitor,'$.recovery.env') IS ?5
               AND json_extract(cloud_monitor,'$.recovery.deadline_ms')=?6 AND ?7>=?6
               AND json_extract(cloud_monitor,'$.recovery.timed_out')=0
               AND json_extract(cloud_monitor,'$.recovery.manual')=0
               AND json_extract(cloud_monitor,'$.state') NOT IN ('completed','failed')",
            params![t.id, t.generation, t.account_id, t.session_id, t.cloud_env, deadline, now],
        )?;
        if changed == 0 { return Ok(None); }
        let paused = Self::pause_cloud_rows(&tx, Some((&t.id, t.generation)))?;
        let stopped = tx.query_row(&format!("SELECT {THREAD_COLS}, cloud_phase FROM threads WHERE id=?1"),
            [&t.id], |row| thread_with_history(&tx, row, None))?;
        tx.commit()?;
        Ok(Some((stopped, paused)))
    }

    /// Claim just the still-current timeouts and insert one local note per
    /// project in the same transaction. A crash before this point leaves the
    /// marker for the next startup. A new manual claim supersedes it.
    pub(crate) fn record_codex_notices(&self, unavailable: &[Thread]) -> Result<Vec<Item>> {
        use std::collections::BTreeMap;
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut groups = BTreeMap::<String, BTreeMap<i64, (String, bool)>>::new();
        {
            let mut stmt = tx.prepare(
                "UPDATE threads SET cloud_monitor=json_remove(cloud_monitor,'$.recovery.notice_pending')
                 WHERE status='stopped' AND cloud=1 AND backend='codex' AND kind='worker' AND cloud_phase='sent'
                   AND (profile IN ('edit_in_worktree','edit_and_push') OR (profile='read_only' AND backend='codex' AND created_by IN ('autopilot','cloud-review')))
                   AND CASE WHEN json_valid(cloud_monitor) THEN
                       json_extract(cloud_monitor,'$.recovery.notice_pending')=1
                       AND json_extract(cloud_monitor,'$.recovery.timed_out')=1
                       AND json_extract(cloud_monitor,'$.recovery.generation')=generation
                       AND json_extract(cloud_monitor,'$.recovery.account')=account_id
                       AND json_extract(cloud_monitor,'$.recovery.session')=session_id
                       AND json_extract(cloud_monitor,'$.recovery.env') IS cloud_env END
                 RETURNING project_id,number,id")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                groups.entry(row.get(0)?).or_default().insert(row.get(1)?, (row.get(2)?, true));
            }
        }
        for t in unavailable {
            let current: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1 AND generation=?2 AND account_id=?3
                    AND session_id=?4 AND cloud_env IS ?5 AND project_id=?6 AND status='stopped' AND error=?7
                    AND kind='worker' AND cloud=1 AND backend='codex'
                    AND (profile!='read_only' OR created_by IN ('autopilot','cloud-review')))",
                params![t.id, t.generation, t.account_id, t.session_id, t.cloud_env, t.project_id, CODEX_INTERRUPTED],
                |row| row.get(0))?;
            // Every start fails the same way while Codex can't be reached. Say it once per
            // interruption: only a restored monitor advances the generation.
            let told: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM thread_items i JOIN threads h ON h.id=i.thread_id
                    JOIN json_each(CASE WHEN json_valid(i.data) THEN i.data ELSE '{}' END,'$.codex_unavailable') u
                    WHERE h.project_id=?1 AND i.kind='note' AND u.key=?2 AND u.value=?3)",
                params![t.project_id, t.id, t.generation], |row| row.get(0))?;
            if current && !told {
                groups.entry(t.project_id.clone()).or_default().insert(t.number, (t.id.clone(), false));
            }
        }
        let mut items = Vec::new();
        for (project, workers) in groups {
            let Some((fallback, _)) = workers.values().next() else { continue };
            let target: Option<String> = tx.query_row(
                "SELECT id FROM threads WHERE project_id=?1 AND kind='coordinator' ORDER BY rowid DESC LIMIT 1",
                [&project], |row| row.get(0)).optional()?;
            let mut message = String::new();
            for (expired, prefix, suffix) in [
                (true, "Council stopped local monitoring for Codex workers", " after 30 seconds without confirmation"),
                (false, "Council could not restore local monitoring for Codex workers", ""),
            ] {
                let numbers: Vec<_> = workers.iter().filter_map(|(n, (_, timeout))| (*timeout == expired).then(|| n.to_string())).collect();
                if !numbers.is_empty() {
                    message.push_str(&format!("{prefix} {}{suffix}. ", numbers.join(", ")));
                }
            }
            message.push_str("Remote state unknown. Tasks may still be running. No cancellation or check-in was sent. Check chatgpt.com/codex before taking action.");
            let failed: serde_json::Map<_, _> = unavailable.iter()
                .filter(|t| workers.get(&t.number).is_some_and(|(id, expired)| *id == t.id && !expired))
                .map(|t| (t.id.clone(), t.generation.into())).collect();
            let data = (!failed.is_empty()).then(|| serde_json::json!({"codex_unavailable": failed}).to_string());
            items.push(tx.query_row(&format!(
                "INSERT INTO thread_items(id,thread_id,kind,label,text,data,created_at)
                 VALUES(?1,?2,'note','Council',?3,?5,?4) RETURNING {ITEM_COLS}"),
                params![uuid::Uuid::new_v4().to_string(), target.as_ref().unwrap_or(fallback), message, now_ms(), data], item_row)?);
        }
        tx.commit()?;
        Ok(items)
    }

    #[cfg(test)]
    pub fn begin_run(&self, id: &str, account: &str, generation: i64) -> Result<Thread> {
        Self::claim_run(&self.conn(), id, account, generation)
    }

    // Return the pre-start status for notifications. Commit both writes before
    // publishing a sender or issuing any tool grants. Failure rolls back both.
    pub fn begin_local_run(&self, id: &str, account: &str, generation: i64) -> Result<Thread> {
        self.begin_prepared_run(id,account,generation,None,false)
    }

    pub fn begin_prepared_run(&self,id:&str,account:&str,generation:i64,switch:Option<&Thread>,queued:bool)->Result<Thread>{
        self.begin_local_registration(id, account, generation, switch, queued, None)
    }

    pub(crate) fn begin_local_registration(&self, id: &str, account: &str, generation: i64,
        switch: Option<&Thread>, queued: bool,
        review: Option<(&crate::orchestration::review_outbox::Launch, &crate::backends::Account)>) -> Result<Thread> {
        let mut c = self.conn();
        let tx = c.transaction()?;
        if let Some(target)=switch {
            tx.execute("INSERT OR IGNORE INTO orchestration_managed(id)
                SELECT id FROM threads WHERE id=?1 AND ?4 IS NOT NULL AND
                (backend IS NOT ?2 OR account_id IS NOT ?3 OR model IS NOT ?4)",
                params![id,target.backend,account,target.model])?;
            if tx.execute("UPDATE threads SET session_id=CASE WHEN backend=?2 AND account_id=?3 THEN session_id END,
                backend=?2,account_id=?3,model=?4,plan=NULL WHERE id=?1 AND generation=?5",
                params![id,target.backend,account,target.model,generation])? != 1 {
                bail!("Session changed before switch");
            }
        }
        let thread = Self::claim_run(&tx, id, account, generation)?;
        if thread.cloud { bail!("Cloud workers cannot run locally"); }
        if crate::orchestration::review_host::assigned(&thread) != review.is_some() {
            bail!("A review requires its original delivery authorization");
        }
        if !queued && switch.is_none() && thread.session_id.is_some() {
            self.rebind_attempt(&tx, &thread, generation)?;
        }
        // claim_run returns the old status under the write lock. Discovery may
        // have raced a same-generation owner action. Roll back the whole claim.
        if queued && (thread.status != "queued" || thread.kind != "worker" || generation != 0
            || thread.session_id.is_some() || tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM orchestration_runs WHERE id=?)", [id], |r| r.get::<_,bool>(0))?) {
            bail!("Local queue entry changed or already ran");
        }
        if tx.execute(
            "UPDATE threads SET status='starting', error=NULL, updated_at=?3 WHERE id=?1 AND generation=?2",
            params![id, thread.generation, now_ms()],
        )? != 1 {
            bail!("The worker changed before startup");
        }
        if let Some((launch, destination)) = review {
            crate::orchestration::events::begin_in(&tx, id, Some(&thread.project_id),
                destination, Some(thread.generation), Some(&launch.model), Some(&launch.effort))?;
            crate::orchestration::review_host::registered_in(&tx, &thread, launch)?;
        }
        tx.commit()?;
        Ok(thread)
    }

    // A verified reconnect replaces the local runner. It does not create a
    // new queue attempt. Never carry this identity across an account switch.
    fn rebind_attempt(&self, tx: &rusqlite::Transaction<'_>, t: &Thread, previous: i64) -> Result<()> {
        if self.handoffs.load(std::sync::atomic::Ordering::Acquire) && t.kind == "worker" {
            tx.execute("UPDATE optimization_dispatch SET generation=?4
                WHERE project=?1 AND id=?2 AND generation=?3 AND EXISTS(
                    SELECT 1 FROM optimization_work_queue WHERE project=?1 AND id=?2
                    AND generation=optimization_dispatch.attempt
                    AND json_extract(definition,'$.owner')=?5
                    AND json_extract(definition,'$.input_revision')=optimization_dispatch.revision)",
                params![t.project_id,t.id,previous,t.generation,t.account_id])?;
        }
        Ok(())
    }

    pub(crate) fn fail_queued_setup(&self, id: &str, message: &str) -> Result<bool> {
        Ok(self.status_write(id, None, |c| c.execute(
            "UPDATE threads SET status='failed',error=?2,updated_at=?3
             WHERE id=?1 AND generation=0 AND status='queued' AND kind='worker'
               AND session_id IS NULL AND (cloud=0 OR cloud_phase='pending')",
            params![id, message, now_ms()],
        ))? == 1)
    }

    pub(crate) fn fail_local_start(&self, t: &Thread, message: &str) -> Result<bool> {
        Ok(self.status_write(&t.id, None, |c| c.execute(
            "UPDATE threads SET status='failed',error=?4,last_activity=NULL,updated_at=?5
             WHERE id=?1 AND generation=?2 AND status=?3 AND status IN ('queued','starting')
               AND kind='worker' AND cloud=0 AND session_id IS NULL",
            params![t.id, t.generation, t.status, message, now_ms()],
        ))? == 1)
    }

    /// Put a new local worker whose start was held before registration back in the queue, only
    /// if nothing else has started or changed it since.
    pub(crate) fn requeue_unlaunched(&self, t: &Thread) -> Result<bool> {
        Ok(self.status_write(&t.id, None, |c| c.execute(
            "UPDATE threads SET status='queued',updated_at=?4
             WHERE id=?1 AND generation=?2 AND status=?3 AND kind='worker' AND cloud=0 AND session_id IS NULL",
            params![t.id, t.generation, t.status, now_ms()],
        ))? == 1)
    }

    /// This launch hasn't asked its provider for anything yet.
    pub(crate) fn cloud_unsent(&self, id: &str) -> Result<bool> {
        Ok(self.conn().query_row(
            "SELECT status='starting' AND cloud_phase IN ('','configured') AND session_id IS NULL FROM threads WHERE id=?1",
            [id], |r| r.get(0))?)
    }

    /// Put a new cloud worker whose launch failed before the provider was asked for anything back in
    /// the cloud queue. `cloud_phase` proves it: `consume_dispatch` moves it to 'sent' first.
    pub(crate) fn requeue_unsent_cloud(&self, t: &Thread) -> Result<bool> {
        Ok(self.status_write(&t.id, None, |c| c.execute(
            "UPDATE threads SET status='queued', cloud_phase='pending', started_at=NULL, error=NULL, updated_at=?3,
                cloud_env=CASE backend WHEN 'claude' THEN NULL ELSE cloud_env END
             WHERE id=?1 AND generation=?2 AND generation=0 AND kind='worker' AND cloud=1
               AND status='starting' AND cloud_phase IN ('','configured') AND session_id IS NULL
               AND NOT EXISTS (SELECT 1 FROM orchestration_runs WHERE id=?1)",
            params![t.id, t.generation, now_ms()],
        ))? == 1)
    }

    /// Put a Codex cloud worker whose task Codex never created back in the cloud queue as a new,
    /// unsent launch: same thread, branch, task and dependencies. Only while nothing has changed it
    /// since `t` was read, it has no session, and no run of it ever confirmed a model. Its old run
    /// record goes, so the launch is claimed exactly once again (`claim_cloud_queue`). The caller
    /// holds the worker registry lock and has checked that no monitor of it is registered.
    pub(crate) fn requeue_refused_cloud(&self, t: &Thread) -> Result<bool> {
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let confirmed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM orchestration_runs WHERE id=?1 AND json_extract(body,'$.confirmed_model') IS NOT NULL)",
            [&t.id], |r| r.get(0))?;
        if confirmed {
            return Ok(false);
        }
        let changed = tx.execute(
            "UPDATE threads SET status='queued', cloud_phase='pending', generation=0, error=NULL,
                cloud_monitor=NULL, last_activity=NULL, updated_at=?3
             WHERE id=?1 AND generation=?2 AND kind='worker' AND cloud=1 AND backend='codex'
               AND status='failed' AND session_id IS NULL AND cloud_phase='sent'
               AND NOT EXISTS (SELECT 1 FROM thread_items i WHERE i.thread_id=threads.id
                   AND (i.kind IN ('assistant','tool') OR (i.kind='user' AND i.status GLOB 'cloud_*')))",
            params![t.id, t.generation, now_ms()],
        )?;
        if changed != 1 {
            return Ok(false);
        }
        tx.execute("DELETE FROM orchestration_runs WHERE id=?1", [&t.id])?;
        tx.commit()?;
        Ok(true)
    }

    fn claim_run(c: &rusqlite::Connection, id: &str, account: &str, generation: i64) -> Result<Thread> {
        // Discovery can await external programs. Claim only the exact runner
        // and project seat for which the launch was prepared, including A-B-A.
        if c.execute(
            "UPDATE threads SET generation=generation+1, last_activity=NULL
             WHERE id=?1 AND account_id=?2 AND generation=?3 AND
             (kind='worker' OR EXISTS (SELECT 1 FROM projects p WHERE p.id=threads.project_id AND
               CASE threads.kind WHEN 'coordinator' THEN p.coordinator_account_id
                                 WHEN 'reviewer' THEN p.reviewer_account_id END = ?2))",
            params![id, account, generation],
        )? != 1 {
            bail!("The runner changed while preparing the launch. Retry with the current account.");
        }
        Ok(c.query_row(&format!("SELECT {THREAD_COLS} FROM threads WHERE id=?1"), [id], thread_row)?)
    }

    // A late process must never write progress into its successor's snapshot.
    pub fn set_run_status(&self, id: &str, generation: i64, status: &str, error: Option<&str>) -> Result<bool> {
        self.set_turn_status(id, generation, status, error, None)
    }

    pub(crate) fn set_turn_status(&self, id: &str, generation: i64, status: &str, error: Option<&str>, turn: Option<&str>) -> Result<bool> {
        Ok(self.status_write(id, turn, |c| c.execute(
            "UPDATE threads SET status=?3, error=?4, updated_at=?5,
             last_activity=CASE WHEN ?3 IN ('working','waiting_for_you') THEN last_activity ELSE NULL END
             WHERE id=?1 AND generation=?2",
            params![id, generation, status, error, now_ms()],
        ))? == 1)
    }

    pub(crate) fn thread_in(c: &rusqlite::Connection, id: &str) -> rusqlite::Result<Thread> {
        c.query_row(&format!("SELECT {THREAD_COLS} FROM threads WHERE id=?"), [id], thread_row)
    }

    /// The same worker as `thread` returns: its monitor is checked against its saved stream.
    pub(crate) fn thread_with_history_in(c: &rusqlite::Connection, id: &str) -> rusqlite::Result<Thread> {
        c.query_row(&format!("SELECT {THREAD_COLS}, cloud_phase FROM threads WHERE id=?"), [id], |r| thread_with_history(c, r, None))
    }

    fn status_write(&self, id: &str, turn: Option<&str>,
        write: impl FnOnce(&rusqlite::Connection) -> rusqlite::Result<usize>) -> Result<usize> {
        let mut c = self.conn();
        if !self.handoffs.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(write(&c)?);
        }
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let old: Option<String> = tx.query_row("SELECT status FROM threads WHERE id=? AND kind='worker'",
            [id], |r| r.get(0)).optional()?;
        let n = write(&tx)?;
        if n == 1 && old.is_some() {
            let t = Self::thread_in(&tx, id)?;
            if old.as_deref() != Some(&t.status) {
                crate::optimization::notices::capture(&tx, &t, turn)?;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    #[cfg(test)]
    pub fn save_cloud_monitor(&self, id: &str, generation: i64, monitor: &CloudMonitor) -> Result<()> {
        let t = self.thread(id)?;
        self.save_codex_observation(id, generation, t.account_id.as_deref().unwrap_or_default(),
            t.session_id.as_deref(), t.cloud_env.as_deref(), monitor)
    }

    // A local observation must not advance updated_at. Bind every write,
    // including a late provider event, to the actual launch destination.
    pub(crate) fn save_codex_observation(&self, id: &str, generation: i64, account: &str,
        session: Option<&str>, env: Option<&str>, monitor: &CloudMonitor) -> Result<()> {
        if !monitor.passive && matches!(monitor.state.as_str(), "completed" | "failed") {
            bail!("A provider outcome requires the original stream turn");
        }
        if self.conn().execute(
            "UPDATE threads SET cloud_monitor=?3 WHERE id=?1 AND generation=?2 AND cloud=1
                AND backend='codex' AND cloud_phase='sent' AND account_id=?4
                AND session_id IS ?5 AND cloud_env IS ?6 AND (profile IN ('edit_in_worktree','edit_and_push') OR (profile='read_only' AND backend='codex' AND created_by IN ('autopilot','cloud-review')))
                AND (CASE WHEN json_valid(cloud_monitor) THEN json_extract(cloud_monitor,'$.recovery.timed_out') END IS NOT 1
                     OR json_extract(?3,'$.recovery.timed_out')=1
                     OR (status='working' AND json_extract(?3,'$.stream_generation')=?2))",
            params![id, generation, serde_json::to_string(monitor)?, account, session, env],
        )? != 1 {
            bail!("Cloud worker changed during monitoring");
        }
        Ok(())
    }

    /// Only the matched CLI reader can settle its current turn. The hook has
    /// the `notices::capture` signature. It runs under the same writer lock
    /// as the monitor, worker and FIFO changes, so it must use the given
    /// transaction and never the store. No wake or dispatch in here.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn commit_codex_terminal(
        &self, id: &str, generation: i64, account: &str, session: &str, env: Option<&str>,
        turn: &str, monitor: &CloudMonitor, item: Option<&Item>, error: Option<&str>,
        capture: impl FnOnce(&rusqlite::Transaction<'_>, &Thread, Option<&str>) -> Result<()>,
    ) -> Result<Option<Item>> {
        let (status, delivery) = match monitor.state.as_str() {
            "completed" if error.is_none() => ("idle", "cloud_sent"),
            "failed" if error.is_some() => ("failed", "cloud_failed"),
            _ => bail!("Missing authoritative Codex outcome"),
        };
        let now = now_ms();
        if turn.is_empty() || !valid_codex_id(session) || monitor.passive || !monitor.disconnected
            || monitor.recovery.is_some() || monitor.stream_generation.is_some()
            || monitor.receipt_turn.as_deref() != Some(turn)
            || !monitor.last_event.is_some_and(|at| at > 0 && at <= now) {
            bail!("Unbound Codex terminal event");
        }
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut settled = monitor.clone();
        settled.clear_receipt();
        let t = tx.query_row(&format!(
            "UPDATE threads SET status=?7,error=?8,updated_at=?9,last_activity=NULL,cloud_monitor=?10
             WHERE id=?1 AND generation=?2 AND account_id=?3 AND session_id=?4 AND cloud_env IS ?5
               AND kind='worker' AND cloud=1 AND backend='codex' AND cloud_phase='sent'
               AND (profile IN ('edit_in_worktree','edit_and_push') OR (profile='read_only' AND backend='codex' AND created_by IN ('autopilot','cloud-review')))
               AND json_extract(cloud_monitor,'$.receipt_turn')=?6
               AND json_extract(cloud_monitor,'$.receipt_item') IS ?12
               AND json_extract(cloud_monitor,'$.last_event')<=?11
               AND (status='working' OR (status='stopped' AND json_extract(cloud_monitor,'$.recovery.timed_out')=1))
             RETURNING {THREAD_COLS}"),
            params![id, generation, account, session, env, turn, status, error, now,
                serde_json::to_string(&settled)?, monitor.last_event, item.map(|it| it.id.as_str())], thread_row,
        ).context("Codex terminal no longer matches this turn")?;

        // A cutoff already moved its in-flight send to uncertain. A late
        // result is observable but must not acknowledge that send or replay it.
        let updated = if let Some(row) = item {
            let uncertain: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM thread_items WHERE id=?1 AND thread_id=?2 AND kind='user'
                    AND status='cloud_uncertain' AND json_extract(data,'$.session')=?3
                    AND json_extract(data,'$.account')=?4 AND json_extract(data,'$.env') IS ?5)",
                params![row.id, id, session, account, env], |r| r.get(0))?;
            if uncertain { None } else {
                Some(Self::cloud_transition_in(&tx, id, generation, &row.id, "cloud_sending", delivery)?)
            }
        } else { None };
        capture(&tx, &t, Some(turn))?;
        tx.commit()?;
        Ok(updated)
    }

    pub fn set_run_field(&self, id: &str, generation: i64, field: &str, value: &str) -> Result<bool> {
        let col = match field {
            "session_id" => "session_id",
            "plan" => "plan",
            "last_activity" => "last_activity",
            _ => bail!("Unknown run field"),
        };
        Ok(self.conn().execute(
            &format!("UPDATE threads SET {col}=?3, updated_at=?4 WHERE id=?1 AND generation=?2 AND (cloud=0 OR '{col}' != 'session_id')"),
            params![id, generation, value, now_ms()],
        )? == 1)
    }
    #[cfg(test)]
    pub fn set_thread_plan(&self, id: &str, plan: &serde_json::Value) -> Result<()> {
        self.set_thread(id, "plan", &plan.to_string())
    }
    pub fn set_thread_started(&self, id: &str) -> Result<()> {
        self.set_thread(id, "started_at", &now_ms())
    }
    /// Publish the reservation, first message and queue entry together.
    /// Neither launcher may run until claim_cloud_queue wins the status change.
    pub(crate) fn queue_cloud_launch(
        &self,
        t: &Thread,
        project: &Project,
        branch: &str,
        base: &str,
        env: Option<&str>,
        label: &str,
    ) -> Result<Item> {
        let mut c = self.conn();
        let tx = c.transaction()?;
        let now = now_ms();
        let changed = tx.execute(
            &format!(
                "UPDATE threads SET branch=?1, base=?5, reserved_repo=?3, reserved_path=?4,
                cloud_env=?7, cloud_phase='pending', status='queued', updated_at=?8
                WHERE id=?6 AND project_id=?2 AND branch IS NULL AND status='starting'
                AND cloud=1 AND generation=0 AND session_id IS NULL AND cloud_phase=''
                AND EXISTS (SELECT 1 FROM projects WHERE id=?2 AND github_repo IS ?3
                    AND repo_path IS ?4 AND coalesce(base_branch,'main')=?5)
                AND NOT EXISTS ({BRANCH_OWNER})"
            ),
            params![
                branch,
                project.id,
                project.github_repo,
                project.repo_path,
                base,
                t.id,
                env,
                now
            ],
        )?;
        if changed != 1 {
            bail!("Cannot reserve branch {branch}: another worker owns it or the project changed");
        }
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO thread_items(id,thread_id,kind,label,text,created_at)
            VALUES(?1,?2,'user',?3,?4,?5)",
            params![id, t.id, label, t.task, now],
        )?;
        let item = tx.query_row(
            &format!("SELECT {ITEM_COLS} FROM thread_items WHERE id=?"),
            [&id],
            item_row,
        )?;
        tx.commit()?;
        Ok(item)
    }

    /// Turn a waiting local worker into a pending Codex cloud launch (cloud overflow). Only a worker
    /// that has never run qualifies, and it keeps its reserved branch, base and repository, so
    /// nothing but its runner and placement change. `requeue` rewrites the worker's durable queue
    /// entry in the same transaction. Returns false when the worker changed since `from` was read.
    pub(crate) fn move_queued_to_cloud(
        &self,
        from: &Thread,
        account_id: &str,
        env: Option<&str>,
        requeue: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<()>,
    ) -> Result<bool> {
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let agent = |provider: &str| serde_json::json!(["agent", from.id, provider]).to_string();
        let changed = tx.execute(
            "UPDATE threads SET cloud=1, backend='codex', account_id=?2, model=NULL, worktree_path=NULL,
                cloud_env=?3, cloud_phase='pending', updated_at=?4
             WHERE id=?1 AND kind='worker' AND cloud=0 AND status='queued' AND cloud_phase=''
               AND generation=0 AND session_id IS NULL AND error IS NULL AND model IS NULL
               AND visual=0 AND cloud_monitor IS NULL AND profile IN ('edit_in_worktree','edit_and_push')
               AND backend=?5 AND account_id IS ?6 AND branch IS ?7 AND base IS ?8 AND worktree_path IS ?9
               AND length(trim(branch))>0 AND length(trim(base))>0 AND length(trim(reserved_repo))>0
               AND EXISTS (SELECT 1 FROM projects p WHERE p.id=threads.project_id
                   AND p.github_repo=threads.reserved_repo COLLATE NOCASE AND p.repo_path IS threads.reserved_path)
               AND NOT EXISTS (SELECT 1 FROM orchestration_runs r WHERE r.id=threads.id)
               AND NOT EXISTS (SELECT 1 FROM worker_devices d WHERE d.thread_id=threads.id)
               AND NOT EXISTS (SELECT 1 FROM orchestration_policy o WHERE o.scope IN (?10,?11,?12))
               AND NOT EXISTS (SELECT 1 FROM events e WHERE e.owner_kind='thread' AND e.owner_id=threads.id)
               AND NOT EXISTS (SELECT 1 FROM thread_items i WHERE i.thread_id=threads.id
                   AND i.kind IN ('assistant','tool'))",
            params![
                from.id, account_id, env, now_ms(), from.backend, from.account_id, from.branch,
                from.base, from.worktree_path, agent(""), agent("claude"), agent("codex")
            ],
        )?;
        if changed != 1 {
            return Ok(false);
        }
        requeue(&tx)?;
        tx.commit()?;
        Ok(true)
    }

    /// Give a web session that waits in the queue, and was never asked for, to another Claude account.
    /// `requeue` updates its queue entry in the same step.
    pub(crate) fn move_unsent_web(&self, t: &Thread, account: &str, requeue: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<()>) -> Result<bool> {
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            &format!("UPDATE threads SET account_id=?3, updated_at=?4
             WHERE id=?1 AND account_id=?2 AND cloud=1 AND backend='claude' AND status='queued' AND cloud_phase='pending' AND {UNSENT_LAUNCH}"),
            params![t.id, t.account_id, account, now_ms()],
        )?;
        if changed != 1 {
            return Ok(false);
        }
        requeue(&tx)?;
        tx.commit()?;
        Ok(true)
    }

    /// End a web session that waits in the queue and was never asked for.
    pub(crate) fn fail_unsent_web(&self, t: &Thread, message: &str) -> Result<bool> {
        Ok(self.status_write(&t.id, None, |c| c.execute(
            &format!("UPDATE threads SET status='failed', error=?3, updated_at=?4
             WHERE id=?1 AND account_id=?2 AND cloud=1 AND backend='claude' AND status='queued' AND cloud_phase='pending' AND {UNSENT_LAUNCH}"),
            params![t.id, t.account_id, message, now_ms()],
        ))? == 1)
    }

    /// A second supervisor (including another SQLite connection) cannot
    /// dispatch or report failure against the winner's launch.
    pub(crate) fn claim_cloud_queue(&self, id: &str) -> Result<Option<Thread>> {
        let mut c = self.conn();
        let tx = c.transaction()?;
        let changed = tx.execute(
            &format!("UPDATE threads SET status='starting', started_at=?2, updated_at=?2,
                cloud_phase=CASE backend WHEN 'codex' THEN 'configured' ELSE '' END
             WHERE id=?1 AND cloud=1 AND status='queued' AND cloud_phase='pending'
               AND {UNSENT_LAUNCH}
               AND NOT EXISTS (SELECT 1 FROM orchestration_runs WHERE id=?1)"),
            params![id, now_ms()],
        )?;
        if changed != 1 {
            tx.execute("UPDATE threads SET status='failed',error='Unverified cloud queue entry. Check provider before retrying.'
                WHERE id=?1 AND cloud=1 AND status='queued'", [id])?;
            tx.commit()?;
            return Ok(None);
        }
        let t = tx.query_row(
            &format!("SELECT {THREAD_COLS} FROM threads WHERE id=?"),
            [id],
            thread_row,
        )?;
        tx.commit()?;
        Ok(Some(t))
    }

    pub(crate) fn fail_cloud_start(&self, t: &Thread, message: &str) -> Result<bool> {
        Ok(self.status_write(&t.id, None, |c| c.execute(
            "UPDATE threads SET status='failed',error=?3,updated_at=?4
             WHERE id=?1 AND generation=?2 AND cloud=1 AND status='starting'",
            params![t.id, t.generation, message, now_ms()],
        ))? == 1)
    }

    /// SQLite serializes competing writes, including launches from another connection.
    /// Reserve before touching Git or a device. Keep ownership until thread removal.
    pub(crate) fn reserve_branch(&self, id: &str, project: &Project, branch: &str, base: &str) -> Result<()> {
        let changed = self.conn().execute(
            &format!("UPDATE threads SET branch=?1, base=?5, reserved_repo=?3, reserved_path=?4
             WHERE id=?6 AND project_id=?2 AND branch IS NULL AND status='starting'
             AND EXISTS (SELECT 1 FROM projects WHERE id=?2 AND github_repo IS ?3 AND repo_path IS ?4)
             AND NOT EXISTS ({BRANCH_OWNER})"),
            params![branch, project.id, project.github_repo, project.repo_path, base, id],
        )?;
        if changed != 1 {
            bail!("Cannot reserve branch {branch}: another worker owns it or the project changed");
        }
        Ok(())
    }

    /// Fail closed on legacy duplicates, project retargeting and stale thread snapshots.
    pub(crate) fn check_branch_owner(&self, project: &Project, id: &str, branch: &str) -> Result<()> {
        let unique: bool = self.conn().query_row(
            &format!("SELECT count(*)=1 AND count(CASE WHEN id=?5 AND project_id=?2
                    AND (reserved_repo IS NULL OR reserved_repo=?3 COLLATE NOCASE)
                    AND (reserved_path IS NULL OR reserved_path=?4) THEN 1 END)=1
                AND EXISTS (SELECT 1 FROM projects WHERE id=?2 AND github_repo IS ?3 COLLATE NOCASE AND repo_path IS ?4)
                FROM ({BRANCH_OWNER})"),
            params![branch, project.id, project.github_repo, project.repo_path, id], |r| r.get(0),
        )?;
        if !unique { bail!("Cannot verify exclusive ownership of branch {branch}"); }
        Ok(())
    }

    /// Reserve new workers before creating their worktree. Pre-upgrade rows
    /// can acquire a binding only after their Git identity has been verified.
    pub(crate) fn check_device_mapping(&self, id: &str, device: &str, host: &str, repo: &str, bind: bool) -> Result<()> {
        let conn = self.conn();
        let repo = repo.trim_end_matches('/');
        if bind {
            conn.execute(
                "INSERT INTO worker_devices(thread_id,device,host,repo) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(thread_id) DO NOTHING",
                params![id, device, host, repo],
            )?;
        }
        let matches: Option<bool> = conn.query_row(
            "SELECT device=?2 AND host=?3 AND repo=?4 FROM worker_devices WHERE thread_id=?1",
            params![id, device, host, repo], |r| r.get(0),
        ).optional()?;
        if matches == Some(false) || (bind && matches.is_none()) {
            bail!("This worker's device or repository mapping changed. Restore the original mapping in Settings → Devices.");
        }
        Ok(())
    }

    pub fn set_thread_worktree(&self, id: &str, path: &str, branch: Option<&str>, base: Option<&str>) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE threads SET worktree_path=?2, updated_at=?5 WHERE id=?1 AND cloud=0 AND branch IS ?3 AND base IS ?4",
            params![id, path, branch, base, now_ms()],
        )?;
        if n != 1 { bail!("Worker no longer owns its reserved branch"); }
        Ok(())
    }
    pub fn set_thread_runner(&self, id: &str, backend: &str, account_id: &str, model: Option<&str>) -> Result<()> {
        self.conn().execute(
            "UPDATE threads SET backend=?2, account_id=?3, model=?4, session_id=CASE WHEN backend=?2 AND account_id=?3 THEN session_id END, last_activity=NULL,
             plan=NULL, error=NULL, status='idle', generation=generation+1, updated_at=?5 WHERE id=?1",
            params![id, backend, account_id, model, now_ms()],
        )?;
        Ok(())
    }
    /// Give the project's coordinator another account and leave `summary` for its new session, all or
    /// nothing. The waiting note `stale` is about the old session, so it goes. None when the coordinator, or the account the user picked for it, isn't as in `seen`.
    pub(crate) fn move_coordinator(&self, seen: &Thread, to: &crate::backends::Account, model: Option<&str>, summary: &str, stale: &str) -> Result<Option<i64>> {
        let mut c = self.conn();
        let tx = c.transaction()?;
        let now = now_ms();
        let project = tx.execute(
            "UPDATE projects SET coordinator_account_id=?1, updated_at=?2 WHERE id=?3 AND coordinator_account_id=?4",
            params![to.id, now, seen.project_id, seen.account_id],
        )?;
        let thread = tx.execute(
            "UPDATE threads SET backend=?1, account_id=?2, model=?3, session_id=NULL, last_activity=NULL, plan=NULL, error=NULL,
             status='idle', generation=generation+1, updated_at=?4 WHERE id=?5 AND kind='coordinator' AND generation=?6",
            params![to.kind.as_str(), to.id, model, now, seen.id, seen.generation],
        )?;
        if (project, thread) != (1, 1) {
            return Ok(None);
        }
        // Worker news still waiting was addressed to the old account. A store that never had
        // automatic handoffs on has no such tables.
        for table in ["optimization_notice", "optimization_delivery"] {
            if tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)", [table], |r| r.get::<_, bool>(0))? {
                tx.execute(&format!("UPDATE {table} SET recipient=?1 WHERE project=?2 AND seat=?3 AND recipient=?4"),
                    params![to.id, seen.project_id, seen.id, seen.account_id])?;
            }
        }
        tx.execute("DELETE FROM coordinator_notes WHERE project_id=?1 AND text=?2", params![seen.project_id, stale])?;
        let seq = super::coordinator_notes::insert_coordinator_note(&tx, &seen.project_id, summary)?;
        tx.commit()?;
        Ok(Some(seq))
    }
    pub fn set_thread_issue(&self, id: &str, issue: i64) -> Result<()> {
        self.set_thread(id, "issue", &issue)
    }
    pub fn set_thread_extra_allow(&self, id: &str, rules: &[String]) -> Result<()> {
        self.set_thread(id, "extra_allow", &serde_json::to_string(rules)?)
    }
    pub fn set_thread_kind_status_queued(&self, id: &str) -> Result<()> {
        self.set_thread(id, "status", &"queued")
    }

    #[cfg(test)]
    pub fn queued_threads(&self) -> Result<Vec<Thread>> {
        Ok(self.queued_page(None, -1, false)?.into_iter().map(|(_, t)| t).collect())
    }

    /// Only initial launches. In particular, a pending follow-up is never a new job.
    pub(crate) fn queued_page(&self, after: Option<(i64, i64)>, limit: i64, legacy_only: bool) -> Result<Vec<(i64, Thread)>> {
        let c = self.conn();
        // A disabled fresh store has no queue tables.
        let filter = if legacy_only {
            "AND NOT EXISTS (SELECT 1 FROM optimization_work_queue q
                WHERE q.project=threads.project_id AND q.id=threads.id)"
        } else { "" };
        let mut st = c.prepare(&format!("SELECT {THREAD_COLS},rowid AS queue_row FROM threads
            WHERE status = 'queued' AND kind = 'worker'
            AND (cloud=1 OR (generation=0 AND session_id IS NULL
                 AND NOT EXISTS (SELECT 1 FROM orchestration_runs r WHERE r.id=threads.id)))
            {filter} AND (coalesce(updated_at,0),rowid) > (?1,?2)
            ORDER BY coalesce(updated_at,0),rowid LIMIT ?3"))?;
        let (at, row) = after.unwrap_or((i64::MIN, i64::MIN));
        let rows = st.query_map(params![at,row,limit], |r| Ok((r.get("queue_row")?, thread_row(r)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_thread(&self, id: &str) -> Result<()> {
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let project: Option<String> = tx.query_row("SELECT project_id FROM threads WHERE id=?1",
            params![id], |r| r.get(0)).optional()?;
        if let Some(project) = &project {
            crate::optimization::admission::retire_in(&tx, project, Some(id))?;
        }
        let n = tx.execute(
            "DELETE FROM threads WHERE id=?1 AND NOT (cloud=1 AND backend='claude' AND status='starting' AND branch IS NOT NULL)",
            params![id],
        )?;
        if n != 1 { bail!("Thread missing or Claude cloud launch still in progress"); }
        if let Some(project) = &project {
            crate::orchestration::review_outbox::retire_in(&tx, project)?;
        }
        tx.execute("DELETE FROM events WHERE owner_kind = 'thread' AND owner_id = ?1", params![id])?;
        tx.commit()?;
        Ok(())
    }

    /// Workers left running by a quit or crash are not running any more; they can be resumed.
    /// Mark threads that were running when Council closed as stopped. Returns their ids.
    pub fn mark_threads_interrupted(&self) -> Result<Vec<String>> {
        self.pause_cloud(None)?;
        // A replaced web session is put back before its thread can count as a failed launch.
        crate::projects::web_watch::recover(self)?;
        let c = self.conn();
        c.execute("UPDATE threads SET status='failed', error='Cloud launch interrupted. Check the provider manually. No automatic retry.'
                   WHERE cloud=1 AND status IN ('starting','working','waiting_for_you')
                     AND (cloud_phase!='sent' OR coalesce(trim(session_id),'')='' OR coalesce(trim(branch),'')=''
                       OR coalesce(trim(base),'')='' OR coalesce(trim(account_id),'')='' OR started_at IS NULL
                       OR coalesce(reserved_repo,'')='' OR (backend='claude' AND cloud_env IS NULL))", [])?;
        c.execute("UPDATE threads SET status='cloud_pending', error=NULL
                   WHERE cloud=1 AND backend='claude' AND status='starting' AND session_id IS NOT NULL", [])?;
        let ids = c.prepare("SELECT id FROM threads WHERE status IN ('starting', 'working', 'waiting_for_you')")?.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        c.execute(
            "UPDATE threads SET status = 'stopped', error = CASE
               WHEN cloud=1 AND backend='codex' AND profile='read_only'
                    AND created_by NOT IN ('autopilot','cloud-review') THEN NULL
               WHEN cloud=1 AND backend='codex' THEN ?1
               ELSE 'Council was closed while this worker was running. Resume to continue.' END
             WHERE status IN ('starting', 'working', 'waiting_for_you')",
            [CODEX_INTERRUPTED],
        )?;
        Ok(ids)
    }

    /// Give up a Codex turn that Council lost and then stopped watching, as a local Stop does while
    /// it still watches: no files stay reserved. The task itself may still run.
    pub(crate) fn release_lost_codex(&self, t: &Thread) -> Result<bool> {
        let Some(mut monitor) = t.cloud_monitor.clone().filter(|_| t.status == "stopped" && t.profile != "read_only" && t.codex_recovery_held()) else { return Ok(false) };
        monitor.recovery = None;
        Ok(self.conn().execute(
            "UPDATE threads SET cloud_monitor=?3,error='Council stopped waiting for this Codex task. It may still be running. Check chatgpt.com/codex.',updated_at=?4
             WHERE id=?1 AND generation=?2 AND status='stopped' AND kind='worker' AND cloud=1 AND backend='codex'",
            params![t.id, t.generation, serde_json::to_string(&monitor)?, now_ms()],
        )? == 1)
    }

    // Recovery may crash after the interruption scan, before registration.
    // Do not change the scan's return value or revive explicit local Stops.
    pub(crate) fn pending_codex_restores(&self) -> Result<Vec<String>> {
        let c = self.conn();
        let mut stmt = c.prepare("SELECT id FROM threads WHERE status='stopped' AND kind='worker'
            AND cloud=1 AND backend='codex' AND cloud_phase='sent' AND error=?1
            AND (profile IN ('edit_in_worktree','edit_and_push') OR (profile='read_only' AND backend='codex' AND created_by IN ('autopilot','cloud-review')))
            AND CASE WHEN json_valid(cloud_monitor) THEN json_extract(cloud_monitor,'$.recovery.timed_out') IS NOT 1 ELSE 1 END")?;
        let rows = stmt.query_map([CODEX_INTERRUPTED], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- timeline ----

    /// Every approval request still waiting for an answer: (thread id, item id).
    pub fn open_approvals(&self) -> Result<Vec<(String, String)>> {
        let c = self.conn();
        let mut q = c.prepare("SELECT thread_id, id FROM thread_items INDEXED BY timeline_open WHERE kind = 'approval' AND status = 'open' ORDER BY rowid")?;
        let v = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    pub fn add_item(&self, thread_id: &str, kind: &str, label: &str, text: &str, data: Option<&serde_json::Value>, status: Option<&str>, ref_: Option<&str>) -> Result<Item> {
        let id = uuid::Uuid::new_v4().to_string();
        self.add_item_with_id(&id, thread_id, kind, label, text, data, status, ref_)
    }

    /// Streamed assistant messages reserve their timeline ID before the first delta.
    pub(crate) fn add_item_with_id(&self, id: &str, thread_id: &str, kind: &str, label: &str, text: &str, data: Option<&serde_json::Value>, status: Option<&str>, ref_: Option<&str>) -> Result<Item> {
        self.conn().execute(
            &format!("INSERT INTO thread_items({ITEM_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"),
            params![id, thread_id, kind, label, text, data.map(|d| d.to_string()), status, ref_, now_ms()],
        )?;
        self.item(id)
    }

    pub fn assistant_item(&self, thread_id: &str, id: &str) -> Result<Option<Item>> {
        Ok(self.conn().query_row(
            &format!("SELECT {ITEM_COLS} FROM thread_items WHERE id = ?1 AND thread_id = ?2 AND kind = 'assistant'"),
            params![id, thread_id], item_row,
        ).optional()?)
    }

    pub fn item(&self, id: &str) -> Result<Item> {
        self.conn()
            .query_row(&format!("SELECT {ITEM_COLS} FROM thread_items WHERE id = ?1"), params![id], item_row)
            .optional()?
            .with_context(|| format!("no timeline item {id}"))
    }

    /// The newest item of a kind with this CLI ref (tool call id, approval request id).
    pub fn item_by_ref(&self, thread_id: &str, kind: &str, ref_: &str) -> Result<Option<Item>> {
        Ok(self
            .conn()
            .query_row(&format!("SELECT {ITEM_COLS} FROM thread_items WHERE thread_id = ?1 AND kind = ?2 AND ref = ?3 ORDER BY rowid DESC LIMIT 1"), params![thread_id, kind, ref_], item_row)
            .optional()?)
    }

    pub(crate) fn record_delivery(&self, item: &Item, status: &str) -> Result<Item> {
        if item.data.as_ref().and_then(|v| v["chat"].as_str()).is_none() {
            return self.update_item(&item.id, None, None, Some(status));
        }
        let role = self.thread(&item.thread_id)?.kind;
        let key = item.ref_.as_deref().context("Missing delivery receipt")?;
        self.conn().execute(
            "UPDATE thread_items SET status=CASE WHEN id=?1 THEN ?2 ELSE status END,
             data=json_set(data, '$.delivery.' || ?3, ?2) WHERE kind='user' AND ref=?4",
            params![item.id, status, role, key],
        )?;
        self.item(&item.id)
    }

    pub fn update_item(&self, id: &str, text: Option<&str>, data: Option<&serde_json::Value>, status: Option<&str>) -> Result<Item> {
        let c = self.conn();
        if let Some(t) = text {
            c.execute("UPDATE thread_items SET text = ?1 WHERE id = ?2", params![t, id])?;
        }
        if let Some(d) = data {
            c.execute("UPDATE thread_items SET data = ?1 WHERE id = ?2", params![d.to_string(), id])?;
        }
        if let Some(s) = status {
            c.execute("UPDATE thread_items SET status = ?1 WHERE id = ?2", params![s, id])?;
        }
        drop(c);
        self.item(id)
    }

    /// The whole timeline, or what came at `since` or later. For one kind of entry there are `items_of` and `newest_of`.
    pub fn items(&self, thread_id: &str, since: Option<i64>) -> Result<Vec<Item>> {
        #[cfg(test)]
        self.whole.fetch_add(since.is_none() as usize, std::sync::atomic::Ordering::Relaxed);
        let c = self.conn();
        let mut st = c.prepare(&format!("SELECT {ITEM_COLS} FROM thread_items WHERE thread_id = ?1 AND created_at >= ?2 ORDER BY rowid"))?;
        let rows = st.query_map(params![thread_id, since.unwrap_or(0)], item_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The latest messages of the user and of the seat itself in a chat, oldest first.
    pub fn chat_lines(&self, thread_id: &str, limit: u32) -> Result<Vec<Item>> {
        let c = self.conn();
        let mut st = c.prepare(&format!("SELECT {ITEM_COLS} FROM thread_items INDEXED BY timeline_time
            WHERE thread_id = ?1 AND created_at >= 0 AND kind IN ('user', 'assistant') ORDER BY created_at DESC, rowid DESC LIMIT ?2"))?;
        let mut items = st.query_map(params![thread_id, limit], item_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        items.reverse();
        Ok(items)
    }

    /// Its entries of one kind, oldest first. A timeline can have tens of thousands of entries, so whoever
    /// needs one kind must not read them all: reviews and sign-offs have an index of their own.
    pub fn items_of(&self, thread_id: &str, kind: &'static str) -> Result<Vec<Item>> {
        let c = self.conn();
        let mut st = c.prepare(&of_kind(kind, "ORDER BY rowid"))?;
        let rows = st.query_map([thread_id], item_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The newest entry of one kind.
    pub fn newest_of(&self, thread_id: &str, kind: &'static str) -> Result<Option<Item>> {
        Ok(self.conn().query_row(&of_kind(kind, "ORDER BY rowid DESC LIMIT 1"), [thread_id], item_row).optional()?)
    }

    /// When the newest entry came.
    pub fn last_item_at(&self, thread_id: &str) -> Option<i64> {
        self.conn().query_row("SELECT created_at FROM thread_items WHERE thread_id=?1 ORDER BY rowid DESC LIMIT 1", [thread_id], |r| r.get(0)).ok()
    }

    /// Latest items plus any earlier unanswered approvals. Worker timelines use insertion
    /// order. Seats use time, then insertion order, with coordinator copies taking precedence.
    pub fn timeline(&self, id: &str, limit: u32, seat: bool, coordinator: Option<&str>) -> Result<(Vec<Item>, bool)> {
        let c = self.conn();
        let order = if seat { "created_at DESC, rowid DESC" } else { "rowid DESC" };
        let index = if seat { "timeline_time" } else { "thread_items_thread" };
        let sql = format!("SELECT {ITEM_COLS} FROM thread_items AS t INDEXED BY {index}
            WHERE thread_id = ?1 AND created_at >= 0
            AND (?3 IS NULL OR kind != 'user' OR NOT EXISTS (
                SELECT 1 FROM thread_items AS other WHERE other.thread_id = ?3 AND other.kind = 'user'
                AND json_extract(CASE WHEN json_valid(other.data) THEN other.data END, '$.chat')
                    = json_extract(CASE WHEN json_valid(t.data) THEN t.data END, '$.chat')
            )) ORDER BY {order} LIMIT ?2");
        let mut st = c.prepare(&sql)?;
        let mut items = st.query_map(params![id, i64::from(limit) + 1, coordinator], item_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let more = items.len() > limit as usize;
        items.truncate(limit as usize);
        items.reverse();
        if more {
            // Two queries, each with its own index. As one, it reads the whole timeline each time.
            let mut found: Vec<(i64, Item)> = Vec::new();
            for open in ["kind = 'approval' AND status = 'open'", CLOUD_OPEN] {
                let mut pending = c.prepare(&format!("SELECT {ITEM_COLS}, rowid FROM thread_items WHERE thread_id = ?1 AND {open}"))?;
                for row in pending.query_map(params![id], |r| Ok((r.get(9)?, item_row(r)?)))? {
                    found.push(row?);
                }
            }
            found.sort_by_key(|f| f.0);
            let mut earlier: Vec<Item> = found.into_iter().map(|f| f.1).filter(|f| !items.iter().any(|i| i.id == f.id)).collect();
            earlier.append(&mut items);
            items = earlier;
        }
        Ok((items, more))
    }

    /// Open approvals left over when a process died can't be answered any more.
    pub fn close_open_approvals(&self, thread_id: &str) -> Result<()> {
        self.conn().execute("UPDATE thread_items SET status = 'expired' WHERE thread_id = ?1 AND kind = 'approval' AND status = 'open'", params![thread_id])?;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Decision {
    pub id: String,
    pub project_id: String,
    pub thread_id: String,
    pub asked_by: String,
    pub question: String,
    pub options: Vec<String>,
    pub recommended: Option<i64>,
    pub answer: Option<String>,
    pub ts: i64,
    /// Visual ids shown with the question.
    pub images: Vec<String>,
    /// A visual sign-off for this worker thread: "Approve" approves its visuals.
    pub signoff_for: Option<String>,
    pub signoff_sha: Option<String>,
    pub concept_only: bool,
    /// The looks to pick from (`projects::looks::Look`), and the worker that builds the pick.
    pub looks: Option<serde_json::Value>,
    pub looks_for: Option<String>,
}

impl Store {
    pub fn board_cache(&self, project_id: &str) -> Result<Option<(String, i64)>> {
        Ok(self.conn().query_row("SELECT data, fetched_at FROM board_cache WHERE project_id = ?1", params![project_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    pub fn set_board_cache(&self, project_id: &str, data: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO board_cache(project_id, data, fetched_at) VALUES (?1, ?2, ?3) ON CONFLICT(project_id) DO UPDATE SET data = excluded.data, fetched_at = excluded.fetched_at",
            params![project_id, data, now_ms()],
        )?;
        Ok(())
    }

    /// A cloud worker: no local folder; its branch (on GitHub) and base.
    pub fn set_thread_cloud(&self, id: &str, env: Option<&str>, branch: &str, base: &str) -> Result<()> {
        let n = self.conn().execute("UPDATE threads SET cloud_env=?1, cloud_phase='configured'
            WHERE id=?4 AND status='starting' AND branch=?2 AND base=?3 AND session_id IS NULL
            AND cloud=1 AND cloud_phase='' AND length(reserved_repo)>0
            AND EXISTS (SELECT 1 FROM projects p WHERE p.id=threads.project_id
                AND p.repo_path IS threads.reserved_path AND p.github_repo=threads.reserved_repo COLLATE NOCASE AND coalesce(p.base_branch,'main')=threads.base)
            AND (backend='codex' OR (backend='claude' AND substr(?1,1,instr(?1,'@')-1)=reserved_repo COLLATE NOCASE))", params![env, branch, base, id])?;
        if n != 1 { bail!("Cloud launch no longer owns this thread"); }
        Ok(())
    }

    /// Claude turned this launch down before it made a session, so it may be asked again. The worker's
    /// first launch pins its commit anew (`set_thread_cloud`), a takeover keeps its pin.
    pub(crate) fn take_back_cloud_dispatch(&self, id: &str, takeover: bool) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE threads SET cloud_phase=CASE WHEN ?2 THEN 'configured' ELSE '' END, cloud_env=CASE WHEN ?2 THEN cloud_env END
             WHERE id=?1 AND backend='claude' AND cloud=1 AND status='starting' AND cloud_phase='sent' AND session_id IS NULL",
            params![id, takeover],
        )?;
        if n != 1 { bail!("Cloud launch no longer owns this thread"); }
        Ok(())
    }

    /// Claude may not accept a checkout of this repository that lacks most files: until `until` (unix ms),
    /// launches download it whole.
    pub(crate) fn set_whole_checkout(&self, repo: &str, until: i64) -> Result<()> {
        self.conn().execute("INSERT OR REPLACE INTO meta(key, value) VALUES ('whole-checkout:' || lower(?1), ?2)", params![repo, until.to_string()])?;
        Ok(())
    }

    pub(crate) fn whole_checkout(&self, repo: &str) -> Result<bool> {
        Ok(self.conn().query_row("SELECT EXISTS(SELECT 1 FROM meta WHERE key='whole-checkout:' || lower(?1) AND CAST(value AS INTEGER)>?2)", params![repo, now_ms()], |r| r.get(0))?)
    }

    pub fn set_thread_visual(&self, id: &str, visual: bool) -> Result<()> {
        self.conn().execute("UPDATE threads SET visual = ?1 WHERE id = ?2", params![visual, id])?;
        Ok(())
    }

    /// Recheck the exact decisions and both immutable destinations in one SQLite snapshot.
    /// Final publication also writes the URL and timeline entry in this transaction.
    pub(crate) fn publication_checkpoint(&self, t: &Thread, repo: &str, review: &Item, signoff: Option<&Item>,
        finish: Option<(&str, &str)>) -> Result<Option<Item>> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let project = tx.query_row(&format!("SELECT {PROJECT_COLS} FROM projects WHERE id=?1"), [&t.project_id], project_row)?;
        let branch = t.branch.as_deref().context("Missing worker branch")?;
        // After a proven transfer the reservation keeps its original name while the project
        // uses the new one. No other worker may claim the branch under either name.
        let original = t.proven_original(repo)?;
        let mut unique: bool = tx.query_row(
            &format!("SELECT count(*)=1 AND count(CASE WHEN id=?5 AND project_id=?2
                    AND reserved_repo=?3 COLLATE NOCASE AND reserved_path IS ?4 THEN 1 END)=1
                FROM ({BRANCH_OWNER})"),
            params![branch, project.id, original.unwrap_or(repo), project.repo_path, t.id], |r| r.get(0),
        )?;
        if original.is_some() {
            unique &= tx.query_row(
                &format!("SELECT NOT EXISTS(SELECT 1 FROM ({BRANCH_OWNER}) WHERE id<>?5)"),
                params![branch, project.id, repo, project.repo_path, t.id], |r| r.get::<_, bool>(0),
            )?;
        }
        let now = tx.query_row(&format!("SELECT {THREAD_COLS} FROM threads WHERE id=?1"), [&t.id], thread_row)?;
        if !unique || project.github_repo.as_deref() != Some(repo) || t.base.as_deref() != Some(project.base_branch.as_deref().unwrap_or("main"))
            || now.generation != t.generation || now.account_id != t.account_id || now.kind != "worker" || now.project_id != t.project_id || now.branch != t.branch || now.base != t.base
            || now.issue != t.issue || now.visual != t.visual || now.profile != t.profile || now.worktree_path != t.worktree_path || now.pr_url != t.pr_url
            || now.backend != t.backend || now.cloud != t.cloud || now.session_id != t.session_id || now.cloud_env != t.cloud_env {
            bail!("The publication target or branch reservation changed. Review again.");
        }
        let latest = |kind: &str| tx.query_row(
            &format!("SELECT {ITEM_COLS} FROM thread_items WHERE thread_id=?1 AND kind=?2 ORDER BY rowid DESC LIMIT 1"),
            params![t.id, kind], item_row).optional();
        // A pending first request has no timeline verdict yet. Check both
        // sources, including on workers created before visual flags existed.
        if latest("review")?.as_ref() != Some(review) || latest("signoff")?.as_ref() != signoff
            || (signoff.is_none() && (now.visual || super::signoff::latest(&tx, &t.id)?.is_some())) {
            bail!("Review or visual sign-off changed during publication. Confirm again.");
        }
        if let Some(item) = signoff {
            let head = review.data.as_ref().and_then(|d| d["commit"].as_str()).context("Missing reviewed commit")?;
            super::signoff::verify_approval(&tx, t, head, item)?;
        }
        let item = if let Some((url, text)) = finish {
            let id = uuid::Uuid::new_v4().to_string();
            tx.execute("UPDATE threads SET pr_url=?2,updated_at=?3 WHERE id=?1", params![t.id, url, now_ms()])?;
            tx.execute("INSERT INTO thread_items(id,thread_id,kind,label,text,created_at) VALUES (?1,?2,'system','Council',?3,?4)",
                params![id, t.id, text, now_ms()])?;
            Some(tx.query_row(&format!("SELECT {ITEM_COLS} FROM thread_items WHERE id=?1"), [id], item_row)?)
        } else { None };
        tx.commit()?;
        Ok(item)
    }

    /// `publication_checkpoint` for a local worker in a project with no GitHub repository: the
    /// same reservation, base, thread and visual sign-off checks, with no destination.
    pub(crate) fn local_completion_checkpoint(&self, t: &Thread, review: &Item, signoff: Option<&Item>) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let project = tx.query_row(&format!("SELECT {PROJECT_COLS} FROM projects WHERE id=?1"), [&t.project_id], project_row)?;
        let branch = t.branch.as_deref().context("Missing worker branch")?;
        let unique: bool = tx.query_row(
            &format!("SELECT count(*)=1 AND count(CASE WHEN id=?5 AND project_id=?2
                    AND reserved_repo IS NULL AND reserved_path IS ?4 THEN 1 END)=1
                FROM ({BRANCH_OWNER})"),
            params![branch, project.id, project.github_repo, project.repo_path, t.id], |r| r.get(0),
        )?;
        let now = tx.query_row(&format!("SELECT {THREAD_COLS} FROM threads WHERE id=?1"), [&t.id], thread_row)?;
        if !unique || project.github_repo.is_some() || t.cloud || t.base.as_deref() != Some(project.base_branch.as_deref().unwrap_or("main"))
            || now.generation != t.generation || now.account_id != t.account_id || now.kind != "worker" || now.project_id != t.project_id || now.branch != t.branch || now.base != t.base
            || now.issue != t.issue || now.visual != t.visual || now.profile != t.profile || now.worktree_path != t.worktree_path
            || now.backend != t.backend || now.cloud != t.cloud || now.session_id != t.session_id || now.cloud_env != t.cloud_env {
            bail!("The worker destination or branch reservation changed. Review again.");
        }
        let latest = |kind: &str| tx.query_row(
            &format!("SELECT {ITEM_COLS} FROM thread_items WHERE thread_id=?1 AND kind=?2 ORDER BY rowid DESC LIMIT 1"),
            params![t.id, kind], item_row).optional();
        if latest("review")?.as_ref() != Some(review) || latest("signoff")?.as_ref() != signoff
            || (signoff.is_none() && (now.visual || super::signoff::latest(&tx, &t.id)?.is_some())) {
            bail!("Review or visual sign-off changed. Check again.");
        }
        if let Some(item) = signoff {
            let head = review.data.as_ref().and_then(|d| d["commit"].as_str()).context("Missing reviewed commit")?;
            super::signoff::verify_approval(&tx, t, head, item)?;
        }
        Ok(())
    }

    pub fn add_decision(&self, project_id: &str, thread_id: &str, asked_by: &str, question: &str, options: &[String], recommended: Option<i64>) -> Result<Decision> {
        self.add_decision_with_images(project_id, thread_id, asked_by, question, options, recommended, &[])
    }

    /// A question about media already shared in this project. Showing it approves nothing.
    #[allow(clippy::too_many_arguments)]
    pub fn add_decision_with_images(&self, project_id: &str, thread_id: &str, asked_by: &str, question: &str, options: &[String], recommended: Option<i64>, images: &[String]) -> Result<Decision> {
        let id = uuid::Uuid::new_v4().to_string();
        self.conn().execute(
            "INSERT INTO decisions(id, chat_id, project_id, thread_id, asked_by, question, options, recommended, ts, images) VALUES (?1, ?2, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![id, project_id, thread_id, asked_by, question, serde_json::to_string(options)?, recommended, now_ms(), serde_json::to_string(images)?],
        )?;
        self.decision(&id)
    }

    pub fn decision(&self, id: &str) -> Result<Decision> {
        self.conn()
            .query_row("SELECT id, project_id, thread_id, asked_by, question, options, recommended, answer, ts, images, signoff_for, signoff_sha, concept_workspace IS NOT NULL, looks, looks_for FROM decisions WHERE id = ?1", params![id], decision_row)
            .optional()?
            .with_context(|| format!("no decision {id}"))
    }

    pub fn decisions(&self, project_id: &str) -> Result<Vec<Decision>> {
        self.project_decisions(project_id, false)
    }

    pub fn project_decisions(&self, project_id: &str, pending: bool) -> Result<Vec<Decision>> {
        let c = self.conn();
        let filter = if pending { "AND answer IS NULL" } else { "" };
        let mut st = c.prepare(&format!("SELECT id, project_id, thread_id, asked_by, question, options, recommended, answer, ts, images, signoff_for, signoff_sha, concept_workspace IS NOT NULL, looks, looks_for FROM decisions WHERE project_id = ?1 {filter} ORDER BY ts"))?;
        let rows = st.query_map(params![project_id], decision_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A question from the assistant to a project's coordinator. It stays until it is answered.
    pub fn add_question(&self, id: &str, project_id: &str, text: &str) -> Result<()> {
        self.conn().execute("INSERT INTO meta(key, value) VALUES ('question:' || ?1 || ':' || ?2, ?3)", params![project_id, id, text])?;
        Ok(())
    }

    /// Takes an open question of this project, so that it has one answer. None: there is none with this id.
    pub fn take_question(&self, id: &str, project_id: &str) -> Result<Option<String>> {
        Ok(self.conn().query_row("DELETE FROM meta WHERE key = 'question:' || ?1 || ':' || ?2 RETURNING value", params![project_id, id], |r| r.get(0)).optional()?)
    }

    /// Every open question across projects (for the sidebar badge and thread views).
    pub fn open_decisions(&self) -> Result<Vec<Decision>> {
        let c = self.conn();
        let mut st = c.prepare("SELECT id, project_id, thread_id, asked_by, question, options, recommended, answer, ts, images, signoff_for, signoff_sha, concept_workspace IS NOT NULL, looks, looks_for FROM decisions WHERE answer IS NULL AND project_id IS NOT NULL ORDER BY ts")?;
        let rows = st.query_map([], decision_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// No-op today: open questions survive a restart and are answered as messages. Kept as the one
    /// place to change that policy.
    pub fn close_stale_decisions(&self) -> Result<()> {
        Ok(())
    }

    pub fn answer_decision(&self, id: &str, answer: &str) -> Result<Decision> {
        let n = self.conn().execute("UPDATE decisions SET answer = ?1 WHERE id = ?2 AND answer IS NULL AND signoff_for IS NULL", params![answer, id])?;
        if n == 0 {
            bail!("That question was already answered");
        }
        self.decision(id)
    }
}

fn decision_row(r: &Row) -> rusqlite::Result<Decision> {
    let opts: String = r.get(5)?;
    Ok(Decision {
        id: r.get(0)?,
        project_id: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        thread_id: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
        asked_by: r.get(3)?,
        question: r.get(4)?,
        options: serde_json::from_str(&opts).unwrap_or_default(),
        recommended: r.get(6)?,
        answer: r.get(7)?,
        ts: r.get(8)?,
        images: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
        signoff_for: r.get(10)?,
        signoff_sha: r.get(11)?,
        concept_only: r.get(12)?,
        looks: r.get::<_, Option<String>>(13)?.and_then(|l| serde_json::from_str(&l).ok()),
        looks_for: r.get(14)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_clock_survives_local_reconciliation_without_inventing_progress() {
        let start = 1_000_000;
        let now = start + 65 * 60_000;
        for progress in [None, Some(start)] {
            let mut m = CloudMonitor {
                last_activity: progress, since: now, last_check: Some(now),
                last_busy: Some(now), state: "live".into(), ..Default::default()
            };
            for generation in 1..=2 {
                m.restore_clock(Some(start), now);
                m.detach(now);
                let status = m.status(generation, now);
                assert_eq!(status.connectivity, "unknown");
                assert_eq!(status.provider_status, "stale");
                assert_eq!(status.inactivity_age_minutes, Some(65));
                assert_eq!(status.provider_progress_age_minutes, progress.map(|_| 65));
                assert_eq!(status.busy_age_minutes, Some(0));
                m = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
            }
        }
        let mut invalid = CloudMonitor {
            last_activity: Some(now + 1), since: -1, ..Default::default()
        };
        invalid.restore_clock(None, now);
        assert_eq!(invalid.inactivity_ms(now), None);
        assert_eq!(invalid.progress_age_minutes(now), None);
    }

    #[test]
    fn cloud_connectivity_needs_fresh_current_stream_evidence() {
        let now = 10_000_000;
        let mut m = CloudMonitor {
            state: "live".into(), last_event: Some(now), last_activity: Some(now),
            ..Default::default()
        };
        assert_eq!(m.status(3, now).connectivity, "unknown");
        m.stream_generation = Some(3);
        assert_eq!(m.status(3, now).connectivity, "confirmed");
        assert_eq!(m.status(4, now).connectivity, "unknown");
        assert_eq!(m.status(3, now + CloudMonitor::QUIET_MS).connectivity, "unknown");
        m.passive = true;
        assert_eq!(m.status(3, now).connectivity, "unknown");
        m.passive = false;
        m.detach(now);
        assert_eq!(m.status(3, now).connectivity, "unknown");
    }

    #[test]
    fn cloud_disconnect_storage_is_backward_compatible_and_holds_no_text() {
        use CloudDisconnectCause as Cause;
        // A snapshot from before the field, and one without any cause.
        let old = r#"{"state":"unknown","since":5,"transport_error":9,"disconnected":true}"#;
        let m: CloudMonitor = serde_json::from_str(old).unwrap();
        assert_eq!((m.transport_error, m.disconnect.clone()), (Some(9), None));
        assert!(!serde_json::to_string(&m).unwrap().contains("disconnect\""));
        assert!(serde_json::to_value(&m).unwrap().get("disconnect").is_none());

        let d = CloudDisconnect::new(Cause::LauncherExit, 100, Some("turn-1"), Some("item-1"),
            Some("cloud-thread-1"), Some(90), Some(3));
        let saved = CloudMonitor { disconnect: Some(d.clone()), last_activity: Some(90), ..m.clone() };
        let json = serde_json::to_value(&saved).unwrap();
        assert_eq!(json["disconnect"], serde_json::json!({"cause":"launcher_exit","at":100,"turn":"turn-1",
            "item":"item-1","task":"cloud-thread-1","last_progress":90,"exit_code":3}));
        assert_eq!(serde_json::from_value::<CloudMonitor>(json).unwrap(), saved);
        for (cause, label) in [(Cause::StreamError, "stream_error"), (Cause::EofWithoutTerminal, "eof_without_terminal"),
            (Cause::MalformedStream, "malformed_stream"), (Cause::AmbiguousStream, "ambiguous_stream"),
            (Cause::ReadFailure, "read_failure"), (Cause::OutcomeNotRecorded, "outcome_not_recorded")] {
            assert_eq!(serde_json::to_value(cause).unwrap(), label);
        }

        // Text can enter neither through the constructor nor through a stored row.
        let dirty = CloudDisconnect::new(Cause::StreamError, 100, Some("token=fixture-secret"),
            Some("/home/fixture/path"), Some("Bearer fixture-secret"), Some(101), Some(7));
        assert_eq!(dirty, CloudDisconnect { cause: Cause::StreamError, at: 100, turn: None, item: None,
            task: None, last_progress: None, exit_code: None, noticed: false });
        // Whether its notice was written travels with the record.
        let noticed = CloudMonitor { disconnect: Some(CloudDisconnect { noticed: true, ..d.clone() }), ..m.clone() };
        let json = serde_json::to_value(&noticed).unwrap();
        assert_eq!(json["disconnect"]["noticed"], true);
        assert_eq!(serde_json::from_value::<CloudMonitor>(json).unwrap(), noticed);
        let stored = r#"{"state":"unknown","last_activity":50,"disconnect":{"cause":"stream_error","at":100,
            "turn":"a b","task":"../x","item":"ok-1","message":"fixture-secret","stderr":"/home/fixture"}}"#;
        let m: CloudMonitor = serde_json::from_str(stored).unwrap();
        assert_eq!(m.disconnect.as_ref().unwrap().item.as_deref(), Some("ok-1"));
        assert!(m.disconnect.as_ref().unwrap().turn.is_none() && m.disconnect.as_ref().unwrap().task.is_none());
        assert!(!serde_json::to_string(&m).unwrap().contains("fixture"));

        // A newer cause is kept as unknown. A broken value never loses the monitor.
        let newer = r#"{"last_activity":50,"disconnect":{"cause":"something_new","at":100}}"#;
        let m: CloudMonitor = serde_json::from_str(newer).unwrap();
        assert_eq!(m.disconnect.unwrap().cause, Cause::Unknown);
        for broken in [r#""text""#, "7", "[]", r#"{"cause":"stream_error"}"#, r#"{"cause":5,"at":1}"#, "null"] {
            let m: CloudMonitor = serde_json::from_str(&format!(r#"{{"last_activity":50,"disconnect":{broken}}}"#)).unwrap();
            assert_eq!((m.last_activity, m.disconnect), (Some(50), None), "{broken}");
        }
    }

    fn input(name: &str) -> ProjectInput {
        ProjectInput {
            name: name.into(),
            short: "hw".into(),
            instructions: "Be careful.".into(),
            repo_path: None,
            base_branch: None,
            github_repo: Some("Indenex-Studio/Hearthwood".into()),
            coordinator_backend: Some("claude".into()),
            coordinator_account_id: None,
            default_worker_accounts: vec!["a1".into()],
            worker_tools: WorkerTools { mcp_off: vec!["rea".into()], ..Default::default() },
            coordinator_prompt: String::new(), coordinator_rules: String::new(),
            reviewer_account_id: None,
            both_reply: false,
            board: Some("Indenex-Studio/1".into()),
        }
    }

    #[test]
    fn checkout_and_github_reservations_each_exclude_competing_claims() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("checkout.db");
        let store = Store::open(&db).unwrap();
        let editor = Store::open(&db).unwrap();
        let mut first = input("First");
        first.repo_path = Some("/work".into());
        let a = store.create_project(&first).unwrap();
        let mut second = input("Second");
        second.short = "bb".into();
        second.repo_path = first.repo_path.clone();
        second.github_repo = Some("other/repo".into());
        let b = editor.create_project(&second).unwrap();
        let owner = store.create_thread(&a.id, "A", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        let other = editor.create_thread(&b.id, "B", "task", "codex", "b", None, "edit_in_worktree", "user").unwrap();
        store.reserve_branch(&owner.id, &a, "topic", "main").unwrap();
        assert!(editor.reserve_branch(&other.id, &b, "topic", "main").is_err());
        first.repo_path = Some("/moved".into());
        let moved = editor.update_project(&a.id, &first).unwrap();
        assert!(store.check_branch_owner(&moved, &owner.id, "topic").is_err());
        assert!(editor.reserve_branch(&other.id, &b, "topic", "main").is_err());

        // Moving B to a distinct checkout releases the collision, even when A's
        // mutable project settings now point there too.
        second.repo_path = Some("/moved".into());
        let distinct = editor.update_project(&b.id, &second).unwrap();
        editor.reserve_branch(&other.id, &distinct, "topic", "main").unwrap();
        store.check_branch_owner(&distinct, &other.id, "topic").unwrap();
        first.repo_path = Some("/work".into());
        let restored = editor.update_project(&a.id, &first).unwrap();
        store.check_branch_owner(&restored, &owner.id, "topic").unwrap();
    }

    #[test]
    fn local_path_reservation_survives_retarget_without_claiming_the_new_repo() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("ownership.db");
        let store = Store::open(&db).unwrap();
        let editor = Store::open(&db).unwrap();
        let mut first = input("Local");
        first.github_repo = None;
        first.repo_path = Some("/original".into());
        let local = store.create_project(&first).unwrap();
        let mut second = input("Cloud");
        second.short = "bb".into();
        second.repo_path = Some("/cloud".into());
        let cloud = store.create_project(&second).unwrap();
        let worker = |p: &Project, remote: bool| store.insert_thread(&p.id, "Task", "task", "codex", "a", None,
            "edit_in_worktree", "user", "worker", remote).unwrap();
        let original = worker(&local, false);
        let legitimate = worker(&cloud, true);
        store.reserve_branch(&original.id, &local, "shared", "main").unwrap();
        store.reserve_branch(&legitimate.id, &cloud, "shared", "main").unwrap();
        store.check_branch_owner(&cloud, &legitimate.id, "shared").unwrap();
        first.github_repo = cloud.github_repo.clone();
        first.repo_path = Some("/moved".into());
        let moved = editor.update_project(&local.id, &first).unwrap();
        store.check_branch_owner(&cloud, &legitimate.id, "shared").unwrap();
        assert!(store.check_branch_owner(&moved, &original.id, "shared").is_err());
        assert!(store.reserve_branch(&worker(&moved, true).id, &moved, "shared", "main").is_err());

        let mut third = input("Same checkout");
        third.short = "cc".into();
        third.repo_path = local.repo_path.clone();
        third.github_repo = None;
        let same = editor.create_project(&third).unwrap();
        assert!(store.reserve_branch(&worker(&same, false).id, &same, "shared", "main").is_err());

        // Only an old record with neither pin may inherit its project's current identity.
        let legacy = worker(&moved, false);
        store.conn().execute("UPDATE threads SET branch='legacy' WHERE id=?1", [&legacy.id]).unwrap();
        assert!(store.reserve_branch(&worker(&cloud, true).id, &cloud, "legacy", "main").is_err());
    }

    #[test]
    fn retargeting_does_not_steal_or_block_another_repos_branch() {
        let store = Store::in_memory().unwrap();
        let mut first = input("A");
        let a = store.create_project(&first).unwrap();
        let mut second = input("B");
        second.short = "bb".into();
        second.github_repo = Some("other/repo".into());
        let b = store.create_project(&second).unwrap();
        let claim = |p: &Project, branch: &str| {
            let t = store.create_thread(&p.id, "Task", "task", "codex", "a", None, "edit_in_worktree", "user").unwrap();
            store.reserve_branch(&t.id, p, branch, "main").unwrap();
            t.id
        };
        let original = claim(&a, "shared");
        let legitimate = claim(&b, "shared");
        claim(&a, "also-shared");
        first.github_repo = b.github_repo.clone();
        let moved = store.update_project(&a.id, &first).unwrap();
        store.check_branch_owner(&b, &legitimate, "shared").unwrap();
        assert!(store.check_branch_owner(&moved, &original, "shared").is_err());
        assert!(store.check_branch_owner(&a, &original, "shared").is_err());
        let new_owner = claim(&b, "also-shared");
        store.check_branch_owner(&b, &new_owner, "also-shared").unwrap();
        let duplicate = store.create_thread(&moved.id, "Task", "task", "claude", "a", None, "edit_in_worktree", "user").unwrap();
        assert!(store.reserve_branch(&duplicate.id, &moved, "shared", "main").is_err());
    }

    #[test]
    fn branch_claim_survives_retarget_between_check_and_pin() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("race.db");
        let a = Store::open(&db).unwrap();
        let b = Store::open(&db).unwrap();
        let mut first = input("A");
        let p = a.create_project(&first).unwrap();
        let mut second = input("B");
        second.short = "bb".into();
        second.github_repo = Some("indenex-studio/hearthwood".into());
        let q = b.create_project(&second).unwrap();
        let worker = a.insert_thread(&p.id, "A", "task", "claude", "a", None, "edit_in_worktree", "user", "worker", true).unwrap();
        let other = b.insert_thread(&q.id, "B", "task", "codex", "b", None, "edit_in_worktree", "user", "worker", true).unwrap();
        let branch = "shared/ticket";
        a.reserve_branch(&worker.id, &p, branch, "main").unwrap();
        a.check_branch_owner(&p, &worker.id, branch).unwrap();
        first.github_repo = Some("other/project".into());
        b.update_project(&p.id, &first).unwrap();
        assert!(b.reserve_branch(&other.id, &q, branch, "main").is_err());
        assert!(a.check_branch_owner(&p, &worker.id, branch).is_err());
        let pin = format!("{}@{}", p.github_repo.as_ref().unwrap(), "a".repeat(40));
        assert!(a.set_thread_cloud(&worker.id, Some(&pin), branch, "main").is_err());
        assert!(a.conn().execute("UPDATE threads SET reserved_repo='new/repo' WHERE id=?1", [&worker.id]).is_err());
        first.github_repo = p.github_repo.clone();
        b.update_project(&p.id, &first).unwrap();
        a.set_thread_cloud(&worker.id, Some(&pin), branch, "main").unwrap();
        assert!(b.reserve_branch(&other.id, &q, branch, "main").is_err());
    }

    #[test]
    fn timeline_preserves_pending_and_excludes_mirrored_prompts() {
        let s = Store::in_memory().unwrap();
        let p = s.create_project(&input("P")).unwrap();
        let a = s.create_thread(&p.id, "A", "-", "codex", "a1", None, "read_only", "user").unwrap();
        let b = s.create_thread(&p.id, "B", "-", "codex", "a2", None, "read_only", "user").unwrap();
        let shared = serde_json::json!({"chat": "shared"});
        s.add_item(&b.id, "approval", "", "allow?", None, Some("open"), None).unwrap();
        for text in ["one", "two", "three"] {
            s.add_item(&b.id, "assistant", "", text, None, None, None).unwrap();
        }
        for t in [&a, &b] {
            s.add_item(&t.id, "user", "", "both", Some(&shared), None, None).unwrap();
        }
        let before = s.thread_revision(&b.id).unwrap();
        s.close_open_approvals(&b.id).unwrap();
        assert_eq!(s.thread_revision(&b.id).unwrap(), before + 1);
        assert_eq!(s.thread_revision(&a.id).unwrap(), 1);
        s.conn().execute("UPDATE thread_items SET status = 'open' WHERE kind = 'approval'", []).unwrap();
        s.conn().execute("UPDATE thread_items SET created_at = 1", []).unwrap();
        let (tail, more) = s.timeline(&b.id, 2, true, Some(&a.id)).unwrap();
        assert!(more);
        assert_eq!(tail.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["allow?", "two", "three"]);
        let (worker, more) = s.timeline(&b.id, 5, false, None).unwrap();
        assert!(!more);
        assert_eq!(worker.len(), 5);
        assert_eq!(worker.last().unwrap().text, "both");
    }

    #[test]
    fn stale_run_cannot_change_a_reassigned_seat() {
        let s = Store::in_memory().unwrap();
        let mut config = input("P");
        config.coordinator_account_id = Some("a1".into());
        let p = s.create_project(&config).unwrap();
        let id = s.create_thread_kind(&p.id, "Coordinator", "-", "claude", "a1", None, "read_only", "user", "coordinator").unwrap().id;
        s.check_seat(&p.id, "coordinator", &id, "a1", 0, false).unwrap();
        assert!(s.check_seat(&p.id, "reviewer", &id, "a1", 0, false).is_err());
        config.coordinator_account_id = Some("a2".into());
        s.update_project(&p.id, &config).unwrap();
        assert!(s.check_seat(&p.id, "coordinator", &id, "a1", 0, false).is_err());
        // Only Stop can target the still-attached previous account.
        s.check_seat(&p.id, "coordinator", &id, "a1", 0, true).unwrap();
        assert!(s.check_seat(&p.id, "coordinator", &id, "a2", 0, true).is_err());
        assert!(s.begin_run(&id, "a1", 0).is_err());
        config.coordinator_account_id = None;
        s.update_project(&p.id, &config).unwrap();
        s.check_seat(&p.id, "coordinator", &id, "a1", 0, true).unwrap();
        assert!(s.check_seat(&p.id, "coordinator", &id, "a1", 0, false).is_err());
        config.coordinator_account_id = Some("a1".into());
        s.update_project(&p.id, &config).unwrap();
        assert!(s.begin_run(&id, "a2", 0).is_err());
        let old = s.begin_run(&id, "a1", 0).unwrap().generation;
        assert_eq!(old, 1);
        assert!(s.check_seat(&p.id, "coordinator", &id, "a1", 0, true).is_err());
        assert!(s.check_seat(&p.id, "coordinator", &id, "a1", 0, false).is_err());
        s.check_seat(&p.id, "coordinator", &id, "a1", old, false).unwrap();
        assert!(s.set_run_field(&id, old, "last_activity", "old").unwrap());
        s.set_thread_runner(&id, "codex", "a2", None).unwrap();
        s.set_thread_runner(&id, "claude", "a1", None).unwrap();
        assert!(s.begin_run(&id, "a1", old).is_err());
        let latest = s.thread(&id).unwrap().generation;
        assert_eq!(latest, old + 2);
        let current = s.begin_run(&id, "a1", latest).unwrap().generation;
        assert!(current > old);
        assert!(!s.set_run_field(&id, old, "session_id", "obsolete").unwrap());
        assert!(!s.set_run_status(&id, old, "failed", None).unwrap());
        assert!(s.set_run_field(&id, current, "last_activity", "current").unwrap());
        assert!(!s.set_run_field(&id, old, "last_activity", "late").unwrap());
        assert_eq!(s.thread(&id).unwrap().last_activity.as_deref(), Some("current"));
        assert!(s.set_run_status(&id, current, "idle", None).unwrap());
        assert!(s.thread(&id).unwrap().last_activity.is_none());
    }

    #[test]
    fn decisions_and_seat_threads() {
        let s = Store::in_memory().unwrap();
        let p = s.create_project(&input("P")).unwrap();
        let c = s.create_thread_kind(&p.id, "Coordinator", "-", "claude", "a1", None, "read_only", "user", "coordinator").unwrap();
        assert_eq!(c.number, 0);
        let w = s.create_thread(&p.id, "W", "task", "codex", "a2", None, "edit_in_worktree", "coordinator").unwrap();
        assert_eq!(w.number, 1, "workers numbered on their own");
        assert_eq!(s.seat_thread(&p.id, "coordinator").unwrap().unwrap().id, c.id);
        assert!(s.seat_thread(&p.id, "reviewer").unwrap().is_none());
        let d = s.add_decision(&p.id, &c.id, "Coordinator", "Tabs or spaces?", &["Tabs".into(), "Spaces".into()], Some(1)).unwrap();
        assert_eq!(s.decisions(&p.id).unwrap().len(), 1);
        assert_eq!(s.answer_decision(&d.id, "Spaces").unwrap().answer.as_deref(), Some("Spaces"));
        assert!(s.answer_decision(&d.id, "Tabs").is_err(), "answered once");
        s.set_thread_kind_status_queued(&w.id).unwrap();
        assert_eq!(s.queued_threads().unwrap().len(), 1);
    }

    #[test]
    fn streamed_messages_keep_their_reserved_ids_even_with_identical_text() {
        let s = Store::in_memory().unwrap();
        let p = s.create_project(&input("P")).unwrap();
        let t = s.create_thread(&p.id, "W", "task", "codex", "a2", None, "read_only", "user").unwrap();
        for id in ["first", "second"] {
            let item = s.add_item_with_id(id, &t.id, "assistant", "Worker", "same", None, None, None).unwrap();
            assert_eq!(item.id, id);
        }
        assert_eq!(s.items(&t.id, None).unwrap().len(), 2);
        assert_eq!(s.assistant_item(&t.id, "second").unwrap().unwrap().id, "second");
        assert!(s.assistant_item("other", "second").unwrap().is_none());
        assert!(s.assistant_item(&t.id, "missing").unwrap().is_none());
        let note = s.add_item(&t.id, "note", "Worker", "private", None, None, None).unwrap();
        assert!(s.assistant_item(&t.id, &note.id).unwrap().is_none());
    }

    #[test]
    fn projects_threads_items() {
        let s = Store::in_memory().unwrap();
        let p = s.create_project(&input("Hearthwood")).unwrap();
        assert_eq!(p.default_worker_accounts, ["a1"]);
        assert_eq!(p.worker_tools.mcp_off, ["rea"]);
        assert!(p.worker_tools.codex_browser && !p.worker_tools.account_connectors);
        let mut bad = input("x");
        bad.short = "Bad Short".into();
        assert!(s.create_project(&bad).is_err());
        let mut bad = input("x");
        bad.github_repo = Some("not a repo".into());
        assert!(s.create_project(&bad).is_err());

        let t1 = s.create_thread(&p.id, "Fix login", "Fix the login bug", "claude", "a1", None, "edit_in_worktree", "user").unwrap();
        let t2 = s.create_thread(&p.id, "Docs", "Write docs", "codex", "a2", Some("gpt-x"), "read_only", "user").unwrap();
        assert_eq!((t1.number, t2.number), (1, 2));
        assert!(s.create_thread(&p.id, "x", "y", "claude", "a1", None, "god_mode", "user").is_err());
        s.set_thread_status(&t1.id, "working", None).unwrap();
        s.set_thread_plan(&t1.id, &serde_json::json!([{"text": "a", "status": "pending"}])).unwrap();
        s.set_thread_extra_allow(&t1.id, &["Bash(curl https://x)".into()]).unwrap();
        let t = s.thread(&t1.id).unwrap();
        assert_eq!(t.status, "working");
        assert_eq!(t.extra_allow, ["Bash(curl https://x)"]);
        assert!(t.plan.is_some());

        let it = s.add_item(&t1.id, "tool", "Bash", "git status", Some(&serde_json::json!({"command": "git status"})), Some("running"), Some("toolu_1")).unwrap();
        assert_eq!(s.item_by_ref(&t1.id, "tool", "toolu_1").unwrap().unwrap().id, it.id);
        s.update_item(&it.id, None, Some(&serde_json::json!({"output": "clean"})), Some("ok")).unwrap();
        s.add_item(&t1.id, "approval", "Bash", "touch x", None, Some("open"), Some("r1")).unwrap();
        s.close_open_approvals(&t1.id).unwrap();
        let items = s.items(&t1.id, None).unwrap();
        assert_eq!(items[0].status.as_deref(), Some("ok"));
        assert_eq!(items[1].status.as_deref(), Some("expired"));

        assert_eq!(s.mark_threads_interrupted().unwrap().len(), 2, "working + starting");
        assert_eq!(s.threads(Some(&p.id)).unwrap().len(), 2);
        s.delete_thread(&t2.id).unwrap();
        s.delete_project(&p.id).unwrap();
        assert!(s.threads(None).unwrap().is_empty(), "threads cascade");
    }
}
