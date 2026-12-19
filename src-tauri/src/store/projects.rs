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
    pub(crate) fn reserve_worktree(&self, id: &str, p: &Project, path: &str, branch: &str, base: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE threads SET worktree_path=?1,branch=?2,base=?3,updated_at=?4
             WHERE id=?5 AND project_id=?6 AND branch IS NULL AND cloud=0 AND kind='worker' AND status='starting'",
            params![path, branch, base, now_ms(), id, p.id],
        )?;
        if changed != 1 { bail!("Cannot reassign a worker branch"); }
        tx.execute(
            "INSERT INTO worktree_reservations(thread_id,project_id,reserved_repo,reserved_path,branch,base,worktree)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![id, p.id, p.github_repo, p.repo_path, branch, base, path],
        )?;
        // The write lock covers both the tentative claim and the same
        // ownership check used at publication. A loser rolls back both rows.
        let valid: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM publication_targets WHERE thread_id=?1 AND cloud=0)",
            [id], |r| r.get(0),
        )?;
        if !valid { bail!("Worktree destination changed or the branch is already reserved"); }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn publication_repo(&self, t: &Thread) -> Result<Option<String>> {
        self.conn().query_row(
            "SELECT reserved_repo FROM publication_targets WHERE thread_id=?1 AND project_id=?2
             AND branch=?3 AND base=?4 AND worktree IS ?5 AND cloud=?6",
            params![t.id, t.project_id, t.branch, t.base, t.worktree_path, t.cloud], |row| row.get(0),
        ).optional()?.context("Cannot verify this worker's original repository reservation")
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

    /// Bind only a new worker, in the same transaction that assigns its branch.
    pub fn set_thread_cloud(&self, id: &str, project: &Project, branch: &str, base: &str) -> Result<()> {
        let env = project.worker_tools.codex_cloud_env.trim();
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let n = tx.execute(
            "UPDATE threads SET cloud=1, cloud_env=nullif(?1,''), branch=?2, base=?3, worktree_path=NULL
             WHERE id=?4 AND project_id=?5 AND cloud=0 AND session_id IS NULL AND branch IS NULL
               AND status='starting' AND backend='codex' AND kind='worker'",
            params![env, branch, base, id, project.id],
        )?;
        if n != 1 { bail!("Cannot reassign a cloud worker"); }
        tx.execute(
            "INSERT INTO codex_reservations(thread_id,project_id,reserved_repo,reserved_path,branch,base,account_id,cloud_env)
             SELECT id,project_id,?2,?3,branch,base,account_id,cloud_env FROM threads WHERE id=?1",
            params![id, project.github_repo, project.repo_path],
        )?;
        let valid: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM valid_codex_reservations WHERE thread_id=?1)", [id], |r| r.get(0))?;
        if !valid { bail!("Cloud destination changed or the branch is already reserved"); }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn check_cloud_binding(&self, t: &Thread, project: &Project, initial: bool) -> Result<()> {
        let valid: bool = self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM valid_codex_reservations
             WHERE thread_id=?1 AND project_id=?2 AND reserved_repo=?3 AND reserved_path IS ?4
               AND account_id=?5 AND cloud_env IS ?6 AND session_id IS ?7
               AND ((?8 AND sent=0 AND session_id IS NULL)
                 OR (NOT ?8 AND sent=1 AND length(trim(session_id))>0)))",
            params![t.id, project.id, project.github_repo, project.repo_path, t.account_id, t.cloud_env, t.session_id, initial],
            |r| r.get(0),
        )?;
        if !valid {
            bail!("Cannot verify this cloud session's original repository, environment or account. Check the provider before starting a new worker.");
        }
        Ok(())
    }

    /// A crash between dispatch and receiving a session ID is ambiguous.
    /// Never replay that initial prompt automatically.
    pub(crate) fn mark_codex_sent(&self, id: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let n = tx.execute(
            "UPDATE codex_reservations SET sent=1 WHERE thread_id=?1 AND sent=0 AND session_id IS NULL
             AND EXISTS(SELECT 1 FROM valid_codex_reservations WHERE thread_id=?1)", [id],
        )?;
        if n != 1 { bail!("Cloud worker changed or was already dispatched"); }
        tx.execute("UPDATE threads SET started_at=?2 WHERE id=?1", params![id, now_ms()])?;
        tx.commit()?;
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

    fn claimant(s: &Store, p: &Project) -> String {
        s.create_thread(&p.id, "Worker", "Task", "codex", "a", None, "edit_in_worktree", "user").unwrap().id
    }

    fn claim(s: &Store, p: &Project, id: &str, cloud: bool) -> Result<()> {
        if cloud {
            s.set_thread_cloud(id, p, "shared", "main")
        } else {
            s.reserve_worktree(id, p, "/worktree", "shared", "main")
        }
    }

    fn assert_single_owner(s: &Store, p: &Project, winner: &str, loser: &str, cloud: bool) {
        let other = s.thread(loser).unwrap();
        assert!(other.branch.is_none() && other.worktree_path.is_none() && !other.cloud);
        assert!(s.publication_repo(&other).is_err());
        let count: i64 = s.conn().query_row("SELECT count(*) FROM worker_branch_claims", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 1);
        if cloud {
            s.check_cloud_binding(&s.thread(winner).unwrap(), p, false).unwrap();
        }
        assert_eq!(s.publication_repo(&s.thread(winner).unwrap()).unwrap(), p.github_repo);
    }

    #[test]
    fn branch_collision_preserves_first_owner_in_both_orders() {
        for cloud_first in [true, false] {
            for same_path in [true, false] {
                let s = Store::in_memory().unwrap();
                let mut a = input("First");
                a.repo_path = Some("/first".into());
                let first = s.create_project(&a).unwrap();
                let mut b = input("Second");
                b.short = "bb".into();
                if same_path {
                    b.github_repo = Some("other/repo".into());
                    b.repo_path = a.repo_path.clone();
                } else {
                    b.github_repo = Some("indenex-studio/hearthwood".into());
                    b.repo_path = Some("/second".into());
                }
                let second = s.create_project(&b).unwrap();
                let winner = claimant(&s, &first);
                let loser = claimant(&s, &second);
                claim(&s, &first, &winner, cloud_first).unwrap();
                if cloud_first {
                    s.mark_codex_sent(&winner).unwrap();
                    s.set_thread_session(&winner, Some("receipt")).unwrap();
                }
                let err = claim(&s, &second, &loser, !cloud_first).unwrap_err();
                assert!(err.to_string().contains("already reserved"), "{err}");
                assert_single_owner(&s, &first, &winner, &loser, cloud_first);

                // Simulate a conflicting legacy thread without a reservation.
                // Publication must recheck uniqueness even after a valid claim.
                s.conn().execute("UPDATE threads SET branch='shared' WHERE id=?1", [&loser]).unwrap();
                let pinned = s.thread(&winner).unwrap();
                assert!(s.publication_repo(&pinned).is_err());
                if cloud_first {
                    assert!(s.check_cloud_binding(&pinned, &first, false).is_err());
                }
            }
        }
    }

    #[test]
    fn concurrent_worktree_and_cloud_claims_serialize_across_connections() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("race.db");
        let a = Store::open(&path).unwrap();
        let b = Store::open(&path).unwrap();
        let p = a.create_project(&input("Shared")).unwrap();
        let local = claimant(&a, &p);
        let cloud = claimant(&a, &p);
        let ready = std::sync::Barrier::new(2);
        let (left, right) = std::thread::scope(|scope| {
            let left = scope.spawn(|| {
                ready.wait();
                claim(&a, &p, &local, false)
            });
            ready.wait();
            let right = claim(&b, &p, &cloud, true);
            (left.join().unwrap(), right)
        });
        let (winner, loser, err) = match (left, right) {
            (Ok(()), Err(e)) => (&local, &cloud, e),
            (Err(e), Ok(())) => (&cloud, &local, e),
            results => panic!("expected exactly one owner: {results:?}"),
        };
        assert!(err.to_string().contains("already reserved"), "{err}");
        if winner == &cloud {
            a.mark_codex_sent(winner).unwrap();
            a.set_thread_session(winner, Some("receipt")).unwrap();
        }
        assert_single_owner(&b, &p, winner, loser, winner == &cloud);
    }

    #[test]
    fn moved_worktree_keeps_its_original_claim_and_legacy_conflicts_block_publication() {
        let s = Store::in_memory().unwrap();
        let mut settings = input("Local");
        let local = s.create_project(&settings).unwrap();
        let pinned = claimant(&s, &local);
        claim(&s, &local, &pinned, false).unwrap();
        settings.github_repo = Some("new/repo".into());
        let moved = s.update_project(&local.id, &settings).unwrap();
        assert!(s.publication_repo(&s.thread(&pinned).unwrap()).is_err());
        let mut original = input("Original");
        original.short = "bb".into();
        let old = s.create_project(&original).unwrap();
        assert!(claim(&s, &old, &claimant(&s, &old), true).is_err());
        let fresh = claimant(&s, &moved);
        claim(&s, &moved, &fresh, true).unwrap();
        s.mark_codex_sent(&fresh).unwrap();
        s.set_thread_session(&fresh, Some("receipt")).unwrap();
        let t = s.thread(&fresh).unwrap();
        s.check_cloud_binding(&t, &moved, false).unwrap();
        let legacy = claimant(&s, &moved);
        s.conn().execute("UPDATE threads SET branch='shared' WHERE id=?1", [&legacy]).unwrap();
        assert!(s.check_cloud_binding(&t, &moved, false).is_err());
        assert!(s.publication_repo(&t).is_err());
    }

    #[test]
    fn cloud_binding_survives_reopen_and_rejects_retarget_or_legacy_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("store.db");
        let s = Store::open(&db).unwrap();
        let mut settings = input("Cloud");
        settings.worker_tools.codex_cloud_env = "env-a".into();
        let p = s.create_project(&settings).unwrap();
        let new = |title| s.create_thread(&p.id, title, "task", "codex", "a", None, "edit_in_worktree", "user").unwrap();
        let worker = new("Reserved");
        let legacy = new("Legacy");
        s.conn().execute("UPDATE threads SET cloud=1,branch='legacy',base='main',cloud_env='env-a',session_id='old' WHERE id=?1", [&legacy.id]).unwrap();
        s.set_thread_cloud(&worker.id, &p, "codex/task", "main").unwrap();
        s.mark_codex_sent(&worker.id).unwrap();
        assert!(s.mark_codex_sent(&worker.id).is_err());
        assert!(s.check_cloud_binding(&s.thread(&worker.id).unwrap(), &p, false).is_err());
        s.set_thread_session(&worker.id, Some("receipt")).unwrap();
        s.set_thread_status(&worker.id, "stopped", None).unwrap();
        drop(s);

        let s = Store::open(&db).unwrap();
        let t = s.thread(&worker.id).unwrap();
        s.check_cloud_binding(&t, &p, false).unwrap();
        assert!(s.check_cloud_binding(&s.thread(&legacy.id).unwrap(), &p, false).is_err());
        assert!(s.set_thread_cloud(&legacy.id, &p, "legacy", "main").is_err());
        for field in ["repo", "path", "base", "env"] {
            let mut edit = input("Cloud");
            edit.worker_tools.codex_cloud_env = "env-a".into();
            match field {
                "repo" => edit.github_repo = Some("other/project".into()),
                "path" => edit.repo_path = Some("/different".into()),
                "base" => edit.base_branch = Some("other".into()),
                _ => edit.worker_tools.codex_cloud_env = "env-b".into(),
            }
            let changed = s.update_project(&p.id, &edit).unwrap();
            assert!(s.check_cloud_binding(&t, &changed, false).is_err(), "{field}");
            assert!(s.check_cloud_binding(&t, &p, false).is_err(), "stale snapshot");
        }
        settings.github_repo = Some("indenex-studio/hearthwood".into());
        let restored = s.update_project(&p.id, &settings).unwrap();
        s.check_cloud_binding(&t, &restored, false).unwrap();
        s.set_thread_session(&t.id, Some("wrong")).unwrap();
        assert!(s.check_cloud_binding(&s.thread(&t.id).unwrap(), &restored, false).is_err());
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
