//! Projects, threads (one per worker) and their timeline items.

use super::{now_ms, Store};
use anyhow::{bail, Context, Result};
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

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
    /// Codex cloud environment id for this project (empty = the CLI's default for the repo).
    pub codex_cloud_env: String,
    /// Repo folders (besides the root's .md files, docs/ and wiki/) whose Markdown goes into Knowledge.
    pub knowledge_paths: Vec<String>,
}

impl Default for WorkerTools {
    fn default() -> Self {
        Self { mcp_off: vec![], account_connectors: false, codex_browser: true, codex_computer_use: false, coordinator_approves: false, repo_settings: false, cloud_default: false, claude_cloud_default: false, codex_cloud_env: String::new(), knowledge_paths: vec![] }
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

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Thread {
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
    /// Codex cloud environment id (empty = the CLI's default for the repo).
    pub cloud_env: Option<String>,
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
    })
}
const THREAD_COLS: &str = "id, project_id, number, title, task, backend, account_id, model, profile, status, session_id, worktree_path, branch, base, issue, pr_url, started_at, updated_at, last_activity, created_by, error, plan, extra_allow, kind, visual, cloud, cloud_env";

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
        validate_project(p)?;
        let id = uuid::Uuid::new_v4().to_string();
        let t = now_ms();
        self.conn().execute(
            &format!("INSERT INTO projects({PROJECT_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12, ?13, ?14, ?15, ?16, ?17)"),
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
        self.project(&id)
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
        if self.conn().execute(
            "DELETE FROM projects WHERE id=?1 AND NOT EXISTS (
                SELECT 1 FROM threads WHERE project_id=?1 AND cloud=1 AND backend='claude' AND status='starting'
            )", params![id])? == 0 {
            bail!("Project missing or Claude cloud launch still in progress");
        }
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
        let c = self.conn();
        // Workers are numbered 1, 2, 3…; the coordinator and reviewer get 0.
        let number: i64 = if kind == "worker" { c.query_row("SELECT COALESCE(MAX(number), 0) + 1 FROM threads WHERE project_id = ?1 AND kind = 'worker'", params![project_id], |r| r.get(0))? } else { 0 };
        c.execute(
            "INSERT INTO threads(id, project_id, number, title, task, backend, account_id, model, profile, status, created_by, updated_at, kind, cloud) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'starting', ?10, ?11, ?12, ?13)",
            params![id, project_id, number, t, task, backend, account_id, model, profile, created_by, now_ms(), kind, cloud],
        )?;
        drop(c);
        self.thread(&id)
    }

    pub fn thread(&self, id: &str) -> Result<Thread> {
        self.conn()
            .query_row(&format!("SELECT {THREAD_COLS} FROM threads WHERE id = ?1"), params![id], thread_row)
            .optional()?
            .with_context(|| format!("no thread with id {id}"))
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
        let mut st = c.prepare(&format!("SELECT {THREAD_COLS} FROM threads WHERE (?1 IS NULL OR project_id = ?1) ORDER BY number"))?;
        let rows = st.query_map(params![project_id], thread_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Set one column on a thread. `col` comes from this module's callers only.
    fn set_thread(&self, id: &str, col: &str, v: &dyn rusqlite::ToSql) -> Result<()> {
        debug_assert!(col.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        self.conn().execute(&format!("UPDATE threads SET {col} = ?1, updated_at = ?2 WHERE id = ?3"), params![v, now_ms(), id])?;
        Ok(())
    }
    pub fn set_thread_status(&self, id: &str, status: &str, error: Option<&str>) -> Result<()> {
        self.set_thread(id, "status", &status)?;
        self.set_thread(id, "error", &error)
    }
    /// Consume the only permission to create a cloud session. A crash after this
    /// update is ambiguous, so recovery always requires an existing session ID.
    pub(crate) fn begin_cloud_dispatch(&self, id: &str) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE threads SET cloud_phase='sent'
             WHERE id=?1 AND cloud=1 AND status='starting' AND cloud_phase='configured'
               AND profile IN ('edit_in_worktree','edit_and_push')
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

    /// Match the saved reservation, including absent fields, and reject collisions
    /// in the same SQLite snapshot. Never infer a worker's destination from edits.
    pub(crate) fn check_worker_target(&self, t: &Thread, repo: Option<&str>) -> Result<()> {
        let project = self.project(&t.project_id)?;
        if repo.is_some() && repo != project.github_repo.as_deref() {
            bail!("Worker reservation no longer matches the requested repository");
        }
        let valid: bool = self.conn().query_row(
            &format!("SELECT (SELECT count(*) FROM ({BRANCH_OWNER}))=1 AND EXISTS(
                SELECT 1 FROM threads w JOIN projects p ON p.id=w.project_id
                WHERE w.id=?5 AND w.project_id=?2 AND w.kind='worker' AND w.branch=?1
                AND w.reserved_repo IS ?3 COLLATE NOCASE AND w.reserved_path IS ?4
                AND p.github_repo IS ?3 COLLATE NOCASE AND p.repo_path IS ?4
                AND w.base=?6 AND coalesce(p.base_branch,'main')=w.base
                AND w.backend=?7 AND w.issue IS ?8 AND w.cloud=?9 AND w.account_id IS ?10)"),
            params![t.branch, t.project_id, project.github_repo, project.repo_path, t.id,
                t.base, t.backend, t.issue, t.cloud, t.account_id], |r| r.get(0),
        )?;
        if !valid { bail!("Worker reservation no longer matches this destination"); }
        Ok(())
    }

    pub(crate) fn require_cloud_session(&self, t: &Thread) -> Result<()> {
        self.check_cloud_turn(t, false)
    }

    pub(crate) fn check_cloud_turn(&self, t: &Thread, initial: bool) -> Result<()> {
        self.check_worker_target(t, None)?;
        let valid: bool = self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM threads t JOIN projects p ON p.id=t.project_id
             WHERE t.id=?1 AND t.cloud=1 AND t.cloud_phase='sent' AND t.backend=?2 AND t.session_id IS ?3
               AND t.profile IN ('edit_in_worktree','edit_and_push')
               AND ((?5 AND t.session_id IS NULL) OR (NOT ?5 AND length(trim(t.session_id))>0))
               AND length(trim(t.account_id))>0 AND t.started_at IS NOT NULL
               AND length(trim(t.branch))>0 AND length(trim(t.base))>0 AND length(t.reserved_repo)>0
               AND t.cloud_env IS ?4 AND p.repo_path IS t.reserved_path AND p.github_repo=t.reserved_repo COLLATE NOCASE
               AND coalesce(p.base_branch,'main')=t.base AND (t.backend='codex' OR t.cloud_env IS NOT NULL))",
            params![t.id, t.backend, t.session_id, t.cloud_env, initial], |r| r.get(0),
        )?;
        if !valid { bail!("Unconfirmed cloud session or incomplete launch metadata. Check the provider manually. Council will not relaunch."); }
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
        let n = self.conn().execute(
            "UPDATE threads SET status=CASE WHEN ?3 IS NULL THEN 'cloud_pending' ELSE 'failed' END,
                error=?3, updated_at=?4
             WHERE id=?1 AND cloud=1 AND backend='claude' AND status='starting'
             AND (?3 IS NOT NULL OR (session_id=?2 AND ?2 IS NOT NULL))",
            params![id, session, error, now_ms()],
        )?;
        if n != 1 { bail!("Cannot confirm Claude launch persistence. Check claude.ai/code before retrying"); }
        Ok(())
    }

    pub(crate) fn mark_worker_done(&self, id: &str) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE threads SET status='done', error=NULL, updated_at=?2
             WHERE id=?1 AND NOT (cloud=1 AND backend='claude' AND status='starting')",
            params![id, now_ms()],
        )?;
        if n != 1 { bail!("Thread missing or Claude cloud launch still in progress"); }
        Ok(())
    }

    /// A second identity invalidates the stream, including the first event after reconnect.
    /// Commit the quarantine before returning an error so restart cannot reuse either ID.
    pub(crate) fn pin_codex_session(&self, id: &str, reported: &str) -> Result<()> {
        let mut c = self.conn();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let saved: Option<String> = tx.query_row(
            "SELECT session_id FROM threads WHERE id=?1 AND cloud=1 AND backend='codex' AND cloud_phase='sent'",
            [id], |r| r.get(0),
        )?;
        let valid = !reported.is_empty() && reported.len() <= 256 && !reported.starts_with('-')
            && reported.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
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

    pub fn set_thread_session(&self, id: &str, session: Option<&str>) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE threads SET session_id=?2,updated_at=?3 WHERE id=?1 AND NOT (cloud=1 AND backend='codex')",
            params![id, session, now_ms()],
        )?;
        if n != 1 { bail!("Missing thread or protected Codex cloud identity"); }
        Ok(())
    }
    pub fn set_thread_activity(&self, id: &str, text: &str) -> Result<()> {
        let t: String = text.chars().take(200).collect();
        self.set_thread(id, "last_activity", &t)
    }
    pub fn set_thread_plan(&self, id: &str, plan: &serde_json::Value) -> Result<()> {
        self.set_thread(id, "plan", &plan.to_string())
    }
    pub fn set_thread_started(&self, id: &str) -> Result<()> {
        self.set_thread(id, "started_at", &now_ms())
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

    pub fn set_thread_worktree(&self, id: &str, path: &str, branch: Option<&str>, base: Option<&str>) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE threads SET worktree_path=?2, updated_at=?5 WHERE id=?1 AND cloud=0 AND branch IS ?3 AND base IS ?4",
            params![id, path, branch, base, now_ms()],
        )?;
        if n != 1 { bail!("Worker no longer owns its reserved branch"); }
        Ok(())
    }
    pub fn set_thread_runner(&self, id: &str, backend: &str, account_id: &str, model: Option<&str>) -> Result<()> {
        self.set_thread(id, "backend", &backend)?;
        self.set_thread(id, "account_id", &account_id)?;
        self.set_thread(id, "model", &model)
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

    /// Workers waiting for a free slot, oldest first.
    pub fn queued_threads(&self) -> Result<Vec<Thread>> {
        let c = self.conn();
        let mut st = c.prepare(&format!("SELECT {THREAD_COLS} FROM threads WHERE status = 'queued' AND kind = 'worker' ORDER BY updated_at, rowid"))?;
        let rows = st.query_map([], thread_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_thread(&self, id: &str) -> Result<()> {
        let mut c = self.conn();
        let tx = c.transaction()?;
        let n = tx.execute(
            "DELETE FROM threads WHERE id=?1 AND NOT (cloud=1 AND backend='claude' AND status='starting' AND branch IS NOT NULL)",
            params![id],
        )?;
        if n != 1 { bail!("Thread missing or Claude cloud launch still in progress"); }
        tx.execute("DELETE FROM events WHERE owner_kind = 'thread' AND owner_id = ?1", params![id])?;
        tx.commit()?;
        Ok(())
    }

    /// Workers left running by a quit or crash are not running any more; they can be resumed.
    /// Mark threads that were running when Council closed as stopped. Returns their ids.
    pub fn mark_threads_interrupted(&self) -> Result<Vec<String>> {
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
            "UPDATE threads SET status = 'stopped', error = 'Council was closed while this worker was running. Resume to continue.' WHERE status IN ('starting', 'working', 'waiting_for_you')",
            [],
        )?;
        Ok(ids)
    }

    // ---- timeline ----

    pub fn add_item(&self, thread_id: &str, kind: &str, label: &str, text: &str, data: Option<&serde_json::Value>, status: Option<&str>, ref_: Option<&str>) -> Result<Item> {
        let id = uuid::Uuid::new_v4().to_string();
        self.conn().execute(
            &format!("INSERT INTO thread_items({ITEM_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"),
            params![id, thread_id, kind, label, text, data.map(|d| d.to_string()), status, ref_, now_ms()],
        )?;
        self.item(&id)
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

    pub fn items(&self, thread_id: &str, since: Option<i64>) -> Result<Vec<Item>> {
        let c = self.conn();
        let mut st = c.prepare(&format!("SELECT {ITEM_COLS} FROM thread_items WHERE thread_id = ?1 AND created_at >= ?2 ORDER BY rowid"))?;
        let rows = st.query_map(params![thread_id, since.unwrap_or(0)], item_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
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
        let unique: bool = tx.query_row(
            &format!("SELECT count(*)=1 AND count(CASE WHEN id=?5 AND project_id=?2
                    AND reserved_repo=?3 COLLATE NOCASE AND reserved_path IS ?4 THEN 1 END)=1
                FROM ({BRANCH_OWNER})"),
            params![branch, project.id, repo, project.repo_path, t.id], |r| r.get(0),
        )?;
        let now = tx.query_row(&format!("SELECT {THREAD_COLS} FROM threads WHERE id=?1"), [&t.id], thread_row)?;
        if !unique || project.github_repo.as_deref() != Some(repo) || t.base.as_deref() != Some(project.base_branch.as_deref().unwrap_or("main"))
            || now.kind != "worker" || now.project_id != t.project_id || now.branch != t.branch || now.base != t.base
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

    pub fn add_decision(&self, project_id: &str, thread_id: &str, asked_by: &str, question: &str, options: &[String], recommended: Option<i64>) -> Result<Decision> {
        let id = uuid::Uuid::new_v4().to_string();
        self.conn().execute(
            "INSERT INTO decisions(id, chat_id, project_id, thread_id, asked_by, question, options, recommended, ts) VALUES (?1, ?2, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![id, project_id, thread_id, asked_by, question, serde_json::to_string(options)?, recommended, now_ms()],
        )?;
        self.decision(&id)
    }

    pub fn decision(&self, id: &str) -> Result<Decision> {
        self.conn()
            .query_row("SELECT id, project_id, thread_id, asked_by, question, options, recommended, answer, ts, images, signoff_for, signoff_sha, concept_workspace IS NOT NULL FROM decisions WHERE id = ?1", params![id], decision_row)
            .optional()?
            .with_context(|| format!("no decision {id}"))
    }

    pub fn decisions(&self, project_id: &str) -> Result<Vec<Decision>> {
        let c = self.conn();
        let mut st = c.prepare("SELECT id, project_id, thread_id, asked_by, question, options, recommended, answer, ts, images, signoff_for, signoff_sha, concept_workspace IS NOT NULL FROM decisions WHERE project_id = ?1 ORDER BY ts")?;
        let rows = st.query_map(params![project_id], decision_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Every open question across projects (for the sidebar badge and thread views).
    pub fn open_decisions(&self) -> Result<Vec<Decision>> {
        let c = self.conn();
        let mut st = c.prepare("SELECT id, project_id, thread_id, asked_by, question, options, recommended, answer, ts, images, signoff_for, signoff_sha, concept_workspace IS NOT NULL FROM decisions WHERE answer IS NULL AND project_id IS NOT NULL ORDER BY ts")?;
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
