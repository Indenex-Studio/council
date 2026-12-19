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
    /// Codex cloud environment id for this project (empty = the CLI's default for the repo).
    pub codex_cloud_env: String,
    /// Repo folders (besides the root's .md files, docs/ and wiki/) whose Markdown goes into Knowledge.
    pub knowledge_paths: Vec<String>,
}

impl Default for WorkerTools {
    fn default() -> Self {
        Self { mcp_off: vec![], account_connectors: false, codex_browser: true, codex_computer_use: false, coordinator_approves: false, repo_settings: false, cloud_default: false, codex_cloud_env: String::new(), knowledge_paths: vec![] }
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
    pub generation: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Item {
    pub reply_source: Option<crate::replies::Quote>,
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
        generation: r.get(27)?,
    })
}
const THREAD_COLS: &str = "id, project_id, number, title, task, backend, account_id, model, profile, status, session_id, worktree_path, branch, base, issue, pr_url, started_at, updated_at, last_activity, created_by, error, plan, extra_allow, kind, visual, cloud, cloud_env, generation";

fn item_row(r: &Row) -> rusqlite::Result<Item> {
    let data: Option<String> = r.get(5)?;
    let mut row = Item {
        reply_source: None,
        id: r.get(0)?,
        thread_id: r.get(1)?,
        kind: r.get(2)?,
        label: r.get(3)?,
        text: r.get(4)?,
        data: data.and_then(|d| serde_json::from_str(&d).ok()),
        status: r.get(6)?,
        ref_: r.get(7)?,
        created_at: r.get(8)?,
    };
    if matches!(row.kind.as_str(), "user" | "assistant") {
        row.reply_source = Some(crate::replies::snapshot(&row.id, &row.label, &row.text));
    }
    Ok(row)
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
        if self.conn().execute("DELETE FROM projects WHERE id = ?1", params![id])? == 0 {
            bail!("no project with id {id}");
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
            "INSERT INTO threads(id, project_id, number, title, task, backend, account_id, model, profile, status, created_by, updated_at, kind) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'starting', ?10, ?11, ?12)",
            params![id, project_id, number, t, task, backend, account_id, model, profile, created_by, now_ms(), kind],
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

    // Publish a fully initialized seat in one write. A racing first send
    // reads the winner without resetting its session, path, status or run.
    pub(crate) fn acquire_seat(&self, project: &str, kind: &str, account: &str, dir: &str) -> Result<Thread> {
        let title = match kind {
            "coordinator" => "Coordinator",
            "reviewer" => "Reviewer",
            _ => bail!("Unknown project seat"),
        };
        let mut db = self.conn();
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO threads(id, project_id, number, title, task, backend, account_id, profile,
                                 status, created_by, updated_at, kind, worktree_path)
             SELECT ?1, p.id, 0, ?2, 'Project chat', a.kind, a.id, 'read_only',
                    'stopped', 'user', ?3, ?4, ?5
             FROM projects p JOIN accounts a ON a.id=?6
             WHERE p.id=?7 AND (CASE ?4 WHEN 'reviewer' THEN p.reviewer_account_id
                                        ELSE p.coordinator_account_id END)=a.id
             AND NOT EXISTS (SELECT 1 FROM threads WHERE project_id=p.id AND kind=?4)",
            params![uuid::Uuid::new_v4().to_string(), title, now_ms(), kind, dir, account, project],
        )?;
        let seat = tx.query_row(
            &format!("SELECT {THREAD_COLS} FROM threads WHERE project_id=?1 AND kind=?2 ORDER BY rowid DESC LIMIT 1"),
            params![project, kind], thread_row,
        ).optional()?.context("Seat changed during creation. Refresh before sending.")?;
        tx.commit()?;
        Ok(seat)
    }

    // Caller holds the worker registry lock and verified the old process
    // has detached. Never apply a stale reassignment over a newer session.
    pub(crate) fn reassign_seat(&self, seat: &Thread, account: &str) -> Result<Thread> {
        let db = self.conn();
        db.query_row(
            &format!("UPDATE threads SET account_id=?1, backend=(SELECT kind FROM accounts WHERE id=?1),
                model=NULL, session_id=NULL, generation=generation+1, updated_at=?2, status='stopped'
                WHERE id=?3 AND generation=?4 AND EXISTS (
                    SELECT 1 FROM projects p JOIN accounts a ON a.id=?1 WHERE p.id=threads.project_id
                    AND CASE threads.kind WHEN 'reviewer' THEN p.reviewer_account_id
                                          WHEN 'coordinator' THEN p.coordinator_account_id END=a.id)
                RETURNING {THREAD_COLS}"),
            params![account, now_ms(), seat.id, seat.generation], thread_row,
        ).context("Seat changed. Refresh before sending.")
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
    // Reserve the exact snapshot used to prepare the launch. A newer run or
    // account switch during asynchronous setup invalidates that snapshot.
    pub fn begin_run(&self, expected: &Thread, account: &str) -> Result<Thread> {
        let db = self.conn();
        let changed = db.execute(
            "UPDATE threads SET generation=generation+1, last_activity=NULL
             WHERE id=?1 AND generation=?2 AND account_id=?3 AND session_id IS ?4",
            params![expected.id, expected.generation, account, expected.session_id],
        )?;
        anyhow::ensure!(changed == 1, "Runner changed before launch");
        Ok(db.query_row(&format!("SELECT {THREAD_COLS} FROM threads WHERE id=?1"), [&expected.id], thread_row)?)
    }

    pub fn set_run_session(&self, id: &str, generation: i64, account: &str, session: &str) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE threads SET session_id=?4, updated_at=?5
             WHERE id=?1 AND generation=?2 AND account_id=?3
             AND EXISTS (SELECT 1 FROM accounts WHERE id=?3)
             AND (kind='worker' OR EXISTS (
                 SELECT 1 FROM projects p WHERE p.id=threads.project_id AND
                 ((threads.kind='coordinator' AND p.coordinator_account_id=?3) OR
                  (threads.kind='reviewer' AND p.reviewer_account_id=?3))))",
            params![id, generation, account, session, now_ms()],
        )? == 1)
    }

    #[cfg(test)]
    pub fn set_thread_session(&self, id: &str, session: Option<&str>) -> Result<()> {
        self.set_thread(id, "session_id", &session)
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
    pub fn set_thread_worktree(&self, id: &str, path: &str, branch: Option<&str>, base: Option<&str>) -> Result<()> {
        self.set_thread(id, "worktree_path", &path)?;
        self.set_thread(id, "branch", &branch)?;
        self.set_thread(id, "base", &base)
    }
    pub fn set_thread_runner(&self, id: &str, backend: &str, account_id: &str, model: Option<&str>) -> Result<()> {
        self.conn().execute(
            "UPDATE threads SET backend=?2, account_id=?3, model=?4, session_id=NULL,
             generation=generation+1, updated_at=?5 WHERE id=?1",
            params![id, backend, account_id, model, now_ms()],
        )?;
        Ok(())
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
        let c = self.conn();
        c.execute("DELETE FROM events WHERE owner_kind = 'thread' AND owner_id = ?1", params![id])?;
        c.execute("DELETE FROM threads WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Workers left running by a quit or crash are not running any more; they can be resumed.
    /// Mark threads that were running when Council closed as stopped. Returns their ids.
    pub fn mark_threads_interrupted(&self) -> Result<Vec<String>> {
        let c = self.conn();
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

    // T22 can omit the reviewer mirror before the view receives its page.
    // Persist each outcome on the primary row too, in the same SQLite update.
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
        self.conn().execute("UPDATE threads SET cloud = 1, cloud_env = ?1, branch = ?2, base = ?3, worktree_path = NULL WHERE id = ?4", params![env, branch, base, id])?;
        Ok(())
    }

    pub fn set_thread_visual(&self, id: &str, visual: bool) -> Result<()> {
        self.conn().execute("UPDATE threads SET visual = ?1 WHERE id = ?2", params![visual, id])?;
        Ok(())
    }

    pub fn set_thread_pr(&self, id: &str, url: &str) -> Result<()> {
        self.set_thread(id, "pr_url", &url)
    }

    pub fn add_decision(&self, project_id: &str, thread_id: &str, asked_by: &str, question: &str, options: &[String], recommended: Option<i64>) -> Result<Decision> {
        let id = uuid::Uuid::new_v4().to_string();
        self.conn().execute(
            "INSERT INTO decisions(id, chat_id, project_id, thread_id, asked_by, question, options, recommended, ts) VALUES (?1, ?2, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![id, project_id, thread_id, asked_by, question, serde_json::to_string(options)?, recommended, now_ms()],
        )?;
        self.decision(&id)
    }

    /// A sign-off question with images, for a worker's visuals.
    pub fn add_signoff(&self, project_id: &str, thread_id: &str, asked_by: &str, question: &str, images: &[String], worker_id: &str) -> Result<Decision> {
        let d = self.add_decision(project_id, thread_id, asked_by, question, &["Approve".to_string(), "Request changes".to_string()], Some(0))?;
        self.conn().execute("UPDATE decisions SET images = ?1, signoff_for = ?2 WHERE id = ?3", params![serde_json::to_string(images)?, worker_id, d.id])?;
        self.decision(&d.id)
    }

    pub fn decision(&self, id: &str) -> Result<Decision> {
        self.conn()
            .query_row("SELECT id, project_id, thread_id, asked_by, question, options, recommended, answer, ts, images, signoff_for FROM decisions WHERE id = ?1", params![id], decision_row)
            .optional()?
            .with_context(|| format!("no decision {id}"))
    }

    pub fn decisions(&self, project_id: &str) -> Result<Vec<Decision>> {
        let c = self.conn();
        let mut st = c.prepare("SELECT id, project_id, thread_id, asked_by, question, options, recommended, answer, ts, images, signoff_for FROM decisions WHERE project_id = ?1 ORDER BY ts")?;
        let rows = st.query_map(params![project_id], decision_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Every open question across projects (for the sidebar badge and thread views).
    pub fn open_decisions(&self) -> Result<Vec<Decision>> {
        let c = self.conn();
        let mut st = c.prepare("SELECT id, project_id, thread_id, asked_by, question, options, recommended, answer, ts, images, signoff_for FROM decisions WHERE answer IS NULL AND project_id IS NOT NULL ORDER BY ts")?;
        let rows = st.query_map([], decision_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// No-op today: open questions survive a restart and are answered as messages. Kept as the one
    /// place to change that policy.
    pub fn close_stale_decisions(&self) -> Result<()> {
        Ok(())
    }

    pub fn answer_decision(&self, id: &str, answer: &str) -> Result<Decision> {
        let n = self.conn().execute("UPDATE decisions SET answer = ?1 WHERE id = ?2 AND answer IS NULL", params![answer, id])?;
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
    fn concurrent_first_sends_acquire_one_initialized_seat_and_keep_its_session() {
        use crate::backends::BackendKind;
        let s = Store::in_memory().unwrap();
        let a = s.add_account(BackendKind::Claude, "First", None).unwrap();
        let b = s.add_account(BackendKind::Codex, "Second", None).unwrap();
        let mut config = input("Concurrent");
        config.coordinator_account_id = Some(a.id.clone());
        config.reviewer_account_id = Some(b.id.clone());
        let p = s.create_project(&config).unwrap();
        for (kind, account) in [("coordinator", &a.id), ("reviewer", &b.id)] {
            let gate = std::sync::Barrier::new(8);
            let first = || {
                assert!(s.seat_thread(&p.id, kind).unwrap().is_none());
                gate.wait();
                s.acquire_seat(&p.id, kind, account, "/fixture").unwrap()
            };
            let seats = std::thread::scope(|scope| {
                let jobs: Vec<_> = (0..8).map(|_| scope.spawn(&first)).collect();
                jobs.into_iter().map(|job| job.join().unwrap()).collect::<Vec<_>>()
            });
            let seat = &seats[0];
            assert!(seats.iter().all(|t| t == seat));
            assert_eq!(seat.worktree_path.as_deref(), Some("/fixture"));
            assert_eq!(seat.status, "stopped");
            assert_eq!(s.threads(Some(&p.id)).unwrap().iter().filter(|t| t.kind == kind).count(), 1);
            let run = s.begin_run(seat, account).unwrap();
            assert!(s.set_run_session(&run.id, run.generation, account, "keep").unwrap());
            assert!(s.create_thread_kind(&p.id, "Duplicate", "-", "claude", account, None, "read_only", "user", kind).is_err());
            let again = s.acquire_seat(&p.id, kind, account, "/other").unwrap();
            assert_eq!(again, s.thread(&run.id).unwrap());
            assert_eq!(again.session_id.as_deref(), Some("keep"));
            assert_eq!(again.worktree_path.as_deref(), Some("/fixture"));
        }
    }

    #[test]
    fn project_settings_invalidate_only_changed_runners_without_reopening_seats() {
        use crate::backends::BackendKind;
        let s = Store::in_memory().unwrap();
        let a = s.add_account(BackendKind::Claude, "First", None).unwrap();
        let b = s.add_account(BackendKind::Codex, "Second", None).unwrap();
        let mut config = input("Settings");
        config.coordinator_account_id = Some(a.id.clone());
        config.reviewer_account_id = Some(b.id.clone());
        let p = s.create_project(&config).unwrap();
        let launch = |kind, backend, account: &str| {
            let t = s.create_thread_kind(&p.id, kind, "-", backend, account, None, "read_only", "user", kind).unwrap();
            let t = s.begin_run(&t, account).unwrap();
            assert!(s.set_run_session(&t.id, t.generation, account, "initial").unwrap());
            t
        };
        let c = launch("coordinator", "claude", &a.id);
        let r = launch("reviewer", "codex", &b.id);
        let w = launch("worker", "claude", &a.id);
        config.both_reply = true;
        s.update_project(&p.id, &config).unwrap();
        assert_eq!(s.thread(&c.id).unwrap().generation, c.generation);
        for id in [&b.id, &a.id] {
            config.coordinator_account_id = Some(id.clone());
            s.update_project(&p.id, &config).unwrap();
        }
        let current = s.thread(&c.id).unwrap();
        assert_eq!(current.generation, c.generation + 2);
        assert!(current.session_id.is_none());
        assert!(!s.set_run_session(&c.id, c.generation, &a.id, "late").unwrap());
        assert!(s.begin_run(&c, &a.id).is_err());
        assert!(s.set_run_session(&r.id, r.generation, &b.id, "still current").unwrap());
        for id in [None, Some(b.id.clone())] {
            config.reviewer_account_id = id;
            s.update_project(&p.id, &config).unwrap();
        }
        assert_eq!(s.thread(&r.id).unwrap().generation, r.generation + 2);
        assert!(!s.set_run_session(&r.id, r.generation, &b.id, "late").unwrap());
        assert!(s.set_run_session(&w.id, w.generation, &a.id, "unaffected").unwrap());
    }

    #[test]
    fn sessions_require_original_owner_and_current_runner_even_after_switching_back() {
        use crate::backends::BackendKind;
        let s = Store::in_memory().unwrap();
        let a = s.add_account(BackendKind::Claude, "First", None).unwrap();
        let b = s.add_account(BackendKind::Codex, "Second", None).unwrap();
        let mut config = input("Owners");
        config.coordinator_account_id = Some(a.id.clone());
        let p = s.create_project(&config).unwrap();
        let c = s.create_thread_kind(&p.id, "C", "-", "claude", &a.id, None, "read_only", "user", "coordinator").unwrap();
        let old = s.begin_run(&c, &a.id).unwrap();
        let write = |g, owner: &str, sid: &str| s.set_run_session(&c.id, g, owner, sid).unwrap();
        assert!(write(old.generation, &a.id, "original"));
        config.coordinator_account_id = Some(b.id.clone());
        s.update_project(&p.id, &config).unwrap();
        assert!(!write(old.generation, &a.id, "late"));
        s.set_thread_runner(&c.id, "codex", &b.id, None).unwrap();
        let moved = s.thread(&c.id).unwrap();
        assert!(moved.session_id.is_none());
        assert!(!write(moved.generation, &a.id, "wrong owner"));
        assert!(write(moved.generation, &b.id, "second"));
        config.coordinator_account_id = Some(a.id.clone());
        s.update_project(&p.id, &config).unwrap();
        s.set_thread_runner(&c.id, "claude", &a.id, None).unwrap();
        assert!(s.begin_run(&c, &a.id).is_err());
        let fresh = s.begin_run(&s.thread(&c.id).unwrap(), &a.id).unwrap();
        let restart = s.begin_run(&fresh, &a.id).unwrap();
        assert!(write(restart.generation, &a.id, "current"));
        assert!(!write(old.generation, &a.id, "old"));
        assert!(!write(fresh.generation, &a.id, "previous"));
        assert_eq!(s.thread(&c.id).unwrap().session_id.as_deref(), Some("current"));
    }

    #[tokio::test]
    async fn retry_failed_worker_and_partial_project_without_duplicate_history_or_delivery() {
        use crate::outgoing::Attempt;
        let s = Store::in_memory().unwrap();
        let p = s.create_project(&input("P")).unwrap();
        let seat = |kind| s.create_thread_kind(&p.id, "seat", "-", "claude", "a1", None, "read_only", "user", kind).unwrap();
        let (c, r, w) = (seat("coordinator"), seat("reviewer"), seat("worker"));
        let sink: crate::chats::Sink = std::sync::Arc::new(|_, _| {});
        let token = uuid::Uuid::new_v4().to_string();
        let retry = || Attempt::begin(Some(&token), ("project", &p.id, "hello")).unwrap();
        let mut calls = [0; 3];
        for pass in 0..3 {
            let send = retry();
            for (index, thread) in [&c, &r, &w].into_iter().enumerate() {
                let result = send.deliver(&s, &sink, &thread.id, "Me", "hello", None, async {
                    calls[index] += 1;
                    if pass == 0 && index != 0 { anyhow::bail!("offline"); }
                    Ok(())
                }).await;
                assert_eq!(result.is_err(), pass == 0 && index != 0);
                let rows = s.items(&thread.id, None).unwrap();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].status.as_deref(), Some(if result.is_err() { "failed" } else { "sent" }));
            }
        }
        assert_eq!(calls, [1, 2, 2]);
    }

    #[test]
    fn retries_cannot_silently_switch_workers_or_ask_accounts() {
        use crate::{backends::BackendKind, outgoing::{Attempt, authorize}};
        let s = Store::in_memory().unwrap();
        let a = s.add_account(BackendKind::Claude, "First", None).unwrap();
        let b = s.add_account(BackendKind::Codex, "Second", None).unwrap();
        let p = s.create_project(&input("P")).unwrap();
        let w = s.create_thread(&p.id, "W", "task", "claude", &a.id, None, "read_only", "user").unwrap();
        let attempt = Attempt::begin(None, "worker").unwrap();
        attempt.bind_worker(&s, &w).unwrap();
        s.set_thread_runner(&w.id, "codex", &b.id, None).unwrap();
        assert!(attempt.bind_worker(&s, &s.thread(&w.id).unwrap()).is_err());
        assert!(authorize(&s, &w.id, &a.id).is_err(), "stale live process");
        let ask = Attempt::begin(None, "ask").unwrap();
        let chat = s.create_chat("ask", "fixture").unwrap();
        ask.bind_chat(&s, &chat.id, [&a.id, &b.id]).unwrap();
        assert!(ask.bind_chat(&s, &chat.id, [&a.id]).is_err());
        ask.bind_chat(&s, &chat.id, [&a.id, &b.id]).unwrap();
        s.remove_account(&b.id).unwrap();
        assert!(authorize(&s, &w.id, &b.id).is_err());
    }

    #[test]
    fn replies_stay_in_their_project_and_thread() {
        use crate::replies::{resolve, Conversation};
        let s = Store::in_memory().unwrap();
        let p = s.create_project(&input("P")).unwrap();
        let c = s.create_thread_kind(&p.id, "C", "-", "claude", "a1", None, "read_only", "user", "coordinator").unwrap();
        let w = s.create_thread(&p.id, "W", "task", "codex", "a2", None, "read_only", "user").unwrap();
        let i = s.add_item(&c.id, "assistant", "C", "hello", None, None, None).unwrap();
        let target = crate::replies::Target { id: i.id.clone(), revision: i.reply_source.unwrap().revision };
        let source = Some(&target);
        assert!(resolve(&s, Conversation::Project("another"), source).is_err());
        assert!(resolve(&s, Conversation::Thread(&w.id), source).is_err());
        let q = resolve(&s, Conversation::Project(&p.id), source).unwrap().unwrap();
        let data = serde_json::json!({"reply": q});
        let sent = s.add_item(&c.id, "user", "Me", "why", Some(&data), None, None).unwrap();
        assert_eq!(s.item(&sent.id).unwrap().data, Some(data));
        let tool = s.add_item(&w.id, "approval", "tool", "allow?", None, None, None).unwrap();
        assert!(resolve(&s, Conversation::Thread(&w.id), Some(&crate::replies::Target { id: tool.id, revision: String::new() })).is_err());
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
