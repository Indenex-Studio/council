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
}

impl Default for WorkerTools {
    fn default() -> Self {
        Self { mcp_off: vec![], account_connectors: false, codex_browser: true, codex_computer_use: false }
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
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Deserialize)]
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
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
    })
}
const PROJECT_COLS: &str = "id, name, short, instructions, repo_path, base_branch, github_repo, coordinator_backend, coordinator_account_id, default_worker_accounts, created_at, updated_at, worker_tools";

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
    })
}
const THREAD_COLS: &str = "id, project_id, number, title, task, backend, account_id, model, profile, status, session_id, worktree_path, branch, base, issue, pr_url, started_at, updated_at, last_activity, created_by, error, plan, extra_allow";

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
    if p.instructions.len() > 100_000 {
        bail!("Instructions are too long");
    }
    if let Some(g) = p.github_repo.as_deref().filter(|g| !g.is_empty()) {
        let ok = g.split('/').count() == 2 && g.split('/').all(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)));
        if !ok {
            bail!("GitHub repo must look like owner/repo");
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
            &format!("INSERT INTO projects({PROJECT_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12)"),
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
                serde_json::to_string(&p.worker_tools)?
            ],
        )?;
        self.project(&id)
    }

    pub fn update_project(&self, id: &str, p: &ProjectInput) -> Result<Project> {
        validate_project(p)?;
        let n = self.conn().execute(
            "UPDATE projects SET name=?1, short=?2, instructions=?3, repo_path=?4, base_branch=?5, github_repo=?6, coordinator_backend=?7, coordinator_account_id=?8, default_worker_accounts=?9, updated_at=?10, worker_tools=?12 WHERE id=?11",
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
                serde_json::to_string(&p.worker_tools)?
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
        let number: i64 = c.query_row("SELECT COALESCE(MAX(number), 0) + 1 FROM threads WHERE project_id = ?1", params![project_id], |r| r.get(0))?;
        c.execute(
            "INSERT INTO threads(id, project_id, number, title, task, backend, account_id, model, profile, status, created_by, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'starting', ?10, ?11)",
            params![id, project_id, number, t, task, backend, account_id, model, profile, created_by, now_ms()],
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
    pub fn set_thread_runner(&self, id: &str, backend: &str, account_id: &str, model: Option<&str>) -> Result<()> {
        self.set_thread(id, "backend", &backend)?;
        self.set_thread(id, "account_id", &account_id)?;
        self.set_thread(id, "model", &model)
    }
    pub fn set_thread_extra_allow(&self, id: &str, rules: &[String]) -> Result<()> {
        self.set_thread(id, "extra_allow", &serde_json::to_string(rules)?)
    }
    pub fn delete_thread(&self, id: &str) -> Result<()> {
        let c = self.conn();
        c.execute("DELETE FROM events WHERE owner_kind = 'thread' AND owner_id = ?1", params![id])?;
        c.execute("DELETE FROM threads WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Workers left running by a quit or crash are not running any more; they can be resumed.
    pub fn mark_threads_interrupted(&self) -> Result<usize> {
        Ok(self.conn().execute(
            "UPDATE threads SET status = 'stopped', error = 'Council was closed while this worker was running. Resume to continue.' WHERE status IN ('starting', 'working', 'waiting_for_you')",
            [],
        )?)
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
        }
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

        assert_eq!(s.mark_threads_interrupted().unwrap(), 2, "working + starting");
        assert_eq!(s.threads(Some(&p.id)).unwrap().len(), 2);
        s.delete_thread(&t2.id).unwrap();
        s.delete_project(&p.id).unwrap();
        assert!(s.threads(None).unwrap().is_empty(), "threads cascade");
    }
}
