//! Removing the work folders (git worktrees) of finished local workers, which otherwise pile up
//! until the disk is full.
//!
//! Only the folder goes. The worker, its history and its branch stay, and a worker that is resumed
//! gets its folder back from the branch ([`restore`]). A folder is removed only when nothing in it
//! could be missed: its worker is done, nobody waits for it, and everything it made is merged. What
//! can't be established counts as a reason to keep it. A copy of unapproved commits (a ref under
//! `refs/council/`) is no approval, so it never makes a folder removable.
//!
//! By itself Council does this only for workers that started after it learned to. The folders that
//! were there before ([`draw_line`]) go only when the user picks them in Settings → Workers.
use super::{clear_sweep, delivery, git, instructions, launch, note, pause, reopen, worker, workspace, Sink};
use crate::github::clearance;
use crate::state::AppState;
use crate::store::{now_ms, Store, Thread};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const DAY_MS: i64 = 24 * 60 * 60_000;
/// Folders removed in one heartbeat pass (every 30 seconds), and folders looked at.
const REMOVED_PER_PASS: usize = 2;
const LOOKED_PER_PASS: usize = 5;
/// When a folder that had to stay is looked at again. Looking reads the whole folder.
const AGAIN_MS: i64 = 6 * 60 * 60_000;

/// What a build or a tool made and makes again. Anything else that Git ignores may be the only copy.
const REBUILT: &[&str] = &[
    "target", "node_modules", "dist", "build", "coverage", ".godot", ".svelte-kit", ".vite", ".next", ".turbo", ".parcel-cache",
    ".gradle", ".nuget", ".venv", "venv", "__pycache__", ".pytest_cache", ".mypy_cache", ".ruff_cache", ".council-tmp", ".council-proof",
    ".DS_Store", "Thumbs.db",
];

pub(crate) fn init(c: &Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS removed_worktrees(
            thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            head TEXT NOT NULL, bytes INTEGER NOT NULL, removed_at INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS older_worktrees(
            thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE);",
    )?;
    Ok(())
}

/// Note which workers were here before Council removed folders by itself. Once, at the first start
/// with this version, before any new worker can start.
pub(crate) fn draw_line(c: &Connection) -> Result<()> {
    init(c)?;
    let tx = c.unchecked_transaction()?;
    if tx.execute("INSERT OR IGNORE INTO meta(key,value) VALUES('worktree_cleanup_since',?1)", [now_ms().to_string()])? == 1 {
        tx.execute("INSERT OR IGNORE INTO older_worktrees(thread_id) SELECT id FROM threads", [])?;
    }
    Ok(tx.commit()?)
}

fn older(store: &Store, thread: &str) -> Result<bool> {
    Ok(store.conn().query_row("SELECT EXISTS(SELECT 1 FROM older_worktrees WHERE thread_id=?1)", [thread], |r| r.get(0))?)
}

/// The commit this worker's branch was at when Council removed its folder, if it did and the folder is still gone.
pub(crate) fn removed(st: &AppState, t: &Thread) -> Result<Option<String>> {
    let here = t.worktree_path.as_deref().is_some_and(|w| crate::devices::split(w).is_some() || Path::new(w).symlink_metadata().is_ok());
    if here {
        return Ok(None);
    }
    Ok(st.store.conn().query_row("SELECT head FROM removed_worktrees WHERE thread_id=?1", [&t.id], |r| r.get(0)).optional()?)
}

/// Put back the folder of a worker that goes on after all. Nothing to do when Council didn't remove it.
pub(super) fn restore(st: &AppState, t: &Thread, repo: &Path, cwd: &Path) -> Result<()> {
    let Some(head) = removed(st, t)? else { return Ok(()) };
    let branch = t.branch.as_deref().context("Missing branch")?;
    workspace::restore_local(repo, cwd, branch, &head).with_context(|| format!("Council removed this worker's folder when its work was merged, and couldn't make it again from its branch {branch}"))?;
    st.store.conn().execute("DELETE FROM removed_worktrees WHERE thread_id=?1", [&t.id])?;
    Ok(())
}

/// Why a folder stays. `key` groups them for the user.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Keep {
    pub key: &'static str,
    pub why: String,
}

fn keep(key: &'static str, why: impl Into<String>) -> Keep {
    Keep { key, why: why.into() }
}

fn unclear(e: anyhow::Error) -> Keep {
    keep("unclear", format!("Council couldn't check it: {e:#}"))
}

/// A local worker with a worktree on this computer.
fn has_folder(t: &Thread) -> bool {
    t.kind == "worker" && !t.cloud && t.branch.is_some()
        && t.worktree_path.as_deref().is_some_and(|w| crate::devices::split(w).is_none() && Path::new(w).symlink_metadata().is_ok())
}

/// Workers that unfinished ones depend on or review.
fn needed(st: &AppState, threads: &[Thread]) -> Result<HashSet<String>> {
    let mut out = HashSet::new();
    for t in threads.iter().filter(|t| t.kind == "worker" && t.status != "done") {
        let facts = crate::orchestration::dispatch::facts(&st.store, &t.id)?;
        out.extend(facts["review_of"].as_str().map(String::from));
        out.extend(facts["dependencies"].as_array().into_iter().flatten().filter_map(|d| d.as_str().map(String::from)));
    }
    Ok(out)
}

/// What Council's own records say.
fn settled(st: &AppState, t: &Thread, needed: &HashSet<String>, rest_ms: i64) -> Result<Result<(), Keep>> {
    if t.status != "done" {
        return Ok(Err(keep("unfinished", "its worker isn't marked done")));
    }
    let waits = {
        let c = st.store.conn();
        let asks = |sql: &str| c.query_row(sql, [&t.id], |r| r.get::<_, bool>(0));
        asks("SELECT EXISTS(SELECT 1 FROM decisions WHERE answer IS NULL AND (thread_id=?1 OR signoff_for=?1))")?
            || asks("SELECT EXISTS(SELECT 1 FROM thread_items WHERE thread_id=?1 AND kind='approval' AND status='open')")?
            || asks("SELECT EXISTS(SELECT 1 FROM visuals WHERE thread_id=?1 AND status='new')")?
    };
    if waits {
        return Ok(Err(keep("waiting", "something of it still waits for your answer")));
    }
    if needed.contains(&t.id) || instructions::waiting(&st.store, &t.id)? || reopen::under_way(st, &t.id)?
        || st.publishing.lock().unwrap_or_else(|p| p.into_inner()).contains(&t.id)
        || delivery::part(&st.store, &t.id)?.is_some_and(|p| p.open())
        || delivery::parts_of(&st.store, &t.id)?.iter().any(|p| p.open()) {
        return Ok(Err(keep("needed", "other work still needs it")));
    }
    if now_ms() - t.updated_at.or(t.started_at).unwrap_or(i64::MAX) < rest_ms {
        return Ok(Err(keep("recent", "it finished only recently")));
    }
    Ok(Ok(()))
}

struct Looked {
    checkout: workspace::Checkout,
    head: String,
    /// It made no commits, or they are all in the base branch on GitHub.
    merged: bool,
    /// Untracked files that Council or the agents' tools put there.
    tooling: Vec<String>,
}

/// What the folder itself says. Reads only.
fn look(t: &Thread, cwd: &Path, repo: &Path) -> Result<Result<Looked, Keep>> {
    let branch = t.branch.as_deref().context("Missing branch")?;
    // Also refuses a detached HEAD and another branch.
    let checkout = workspace::inspect_local(cwd, repo, branch)?;
    for state in ["rebase-merge", "rebase-apply", "MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG", "locked"] {
        if checkout.own.join(state).symlink_metadata().is_ok() {
            return Ok(Err(keep("uncommitted", "a merge, rebase or lock is open in it")));
        }
    }
    let run = |args: &[&str]| workspace::git(cwd, args);
    let mut tooling = vec![];
    // Whatever the user's own Git settings hide is asked for here.
    let status = run(&["status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=normal", "--ignored=matching", "--ignore-submodules=none"])?;
    for entry in status.split('\0').filter(|e| !e.is_empty()) {
        if let Some(path) = entry.strip_prefix("!! ") {
            if !rebuilt(path) && !git::managed(path) {
                return Ok(Err(keep("ignored", format!("it has a file that Git ignores and that may be the only copy: {path}"))));
            }
        } else if let Some(path) = entry.strip_prefix("?? ").filter(|p| git::managed(p)) {
            tooling.push(path.to_owned());
        } else {
            return Ok(Err(keep("uncommitted", format!("it has uncommitted changes: {}", entry.get(3..).unwrap_or(entry)))));
        }
    }
    // Files that Git was told not to look at: `status` is silent about changes to them.
    for line in run(&["ls-files", "-v", "-z"])?.split('\0') {
        let Some((tag, path)) = line.split_once(' ') else { continue };
        let hidden = tag.starts_with(|c: char| c.is_ascii_lowercase()) || tag == "S" && cwd.join(path).symlink_metadata().is_ok();
        if hidden {
            return Ok(Err(keep("uncommitted", format!("Git was told to ignore changes to {path}"))));
        }
    }
    let head = run(&["rev-parse", "--verify", "HEAD^{commit}"])?;
    let began = run(&["reflog", "show", "--format=%H %gs", &format!("refs/heads/{branch}"), "--"])?;
    let untouched = began.lines().last().and_then(|l| l.split_once(' ')).is_some_and(|(sha, how)| sha == head && how.starts_with("branch: Created from"));
    let base = format!("refs/remotes/origin/{}", t.base.as_deref().context("Missing base branch")?);
    let merged = untouched || run(&["merge-base", "--is-ancestor", &head, &base]).is_ok();
    Ok(Ok(Looked { checkout, head, merged, tooling }))
}

fn rebuilt(path: &str) -> bool {
    let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or(path);
    REBUILT.contains(&name) || [".pyc", ".pyo", ".tsbuildinfo"].iter().any(|end| name.ends_with(end))
}

/// A program that works in the folder, such as an editor or a terminal.
fn in_use(cwd: &Path) -> bool {
    std::fs::read_dir("/proc").into_iter().flatten().flatten()
        .filter(|e| e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
        .any(|e| std::fs::read_link(e.path().join("cwd")).is_ok_and(|dir| dir.starts_with(cwd)))
}

/// Whether GitHub merged this worker's pull request with everything up to `head` in it.
async fn merged_on_github(st: &AppState, t: &Thread, cwd: &Path, head: &str) -> Result<Result<(), Keep>> {
    let Some(url) = t.pr_url.as_deref() else {
        return Ok(Err(keep("unmerged", "its commits aren't merged, and it has no pull request")));
    };
    let repo = url.strip_prefix("https://github.com/").and_then(|r| r.split_once("/pull/")).map(|(r, _)| r).context("Unknown pull request address")?;
    let pr = clearance::look(st, repo, url).await?;
    if !pr.merged {
        return Ok(Err(keep("unmerged", format!("its pull request isn't merged: {url}"))));
    }
    // GitHub may have merged the main branch into it first.
    if pr.head != head && workspace::git(cwd, &["merge-base", "--is-ancestor", head, &pr.head]).is_err() {
        return Ok(Err(keep("unmerged", format!("it has commits that weren't part of its merged pull request: {url}"))));
    }
    Ok(Ok(()))
}

fn place(st: &AppState, t: &Thread) -> Result<(PathBuf, PathBuf)> {
    let project = st.store.project(&t.project_id)?;
    let repo = PathBuf::from(project.repo_path.context("Missing project repository")?);
    let stored = Path::new(t.worktree_path.as_deref().context("Missing folder")?);
    Ok((launch::local_worktree(st, &t.project_id, t.branch.as_deref().context("Missing branch")?, stored)?, repo))
}

/// Everything that has to hold before a folder may go. `proven`: a head already known to be merged.
async fn check(st: &AppState, t: &Thread, needed: &HashSet<String>, rest_ms: i64, proven: Option<&str>) -> Result<Looked, Keep> {
    settled(st, t, needed, rest_ms).map_err(unclear)??;
    if super::is_running(st, &t.id).await {
        return Err(keep("unfinished", "its worker is running"));
    }
    let (cwd, repo) = place(st, t).map_err(unclear)?;
    let found = {
        let (t, cwd) = (t.clone(), cwd.clone());
        tokio::task::spawn_blocking(move || {
            if in_use(&cwd) {
                return Ok(Err(keep("needed", "a program is open in it")));
            }
            look(&t, &cwd, &repo)
        }).await.map_err(|e| unclear(e.into()))?
    };
    let found = found.map_err(unclear)??;
    if !found.merged && proven != Some(found.head.as_str()) {
        merged_on_github(st, t, &cwd, &found.head).await.map_err(unclear)??;
    }
    Ok(found)
}

/// About what deleting `dir` frees. Never follows a link.
fn size(dir: &Path) -> i64 {
    let mut total = 0;
    let mut open = vec![dir.to_owned()];
    while let Some(d) = open.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let Ok(m) = e.path().symlink_metadata() else { continue };
            if m.is_dir() {
                open.push(e.path());
            } else if m.nlink() == 1 {
                total += m.blocks() as i64 * 512;
            }
        }
    }
    total
}

/// Remove one folder after checking everything again, while the worker can't start. Returns what that freed.
async fn remove(st: &AppState, sink: &Sink, id: &str, rest_ms: i64, proven: Option<&str>) -> Result<i64, Keep> {
    let _removal = worker::claim_removal(st, id).await.map_err(unclear)?;
    let t = st.store.thread(id).map_err(unclear)?;
    if !has_folder(&t) {
        return Err(keep("unclear", "its folder is already gone"));
    }
    let needed = st.store.threads(None).and_then(|all| needed(st, &all)).map_err(unclear)?;
    let found = check(st, &t, &needed, rest_ms, proven).await?;
    // Written first: if Council is closed halfway, a folder that is gone is known to be Council's doing.
    let head = found.head.clone();
    let bytes = {
        let cwd = found.checkout.cwd.clone();
        tokio::task::spawn_blocking(move || size(&cwd)).await.map_err(|e| unclear(e.into()))?
    };
    st.store.conn().execute("INSERT OR REPLACE INTO removed_worktrees(thread_id,head,bytes,removed_at) VALUES(?1,?2,?3,?4)", params![t.id, head, bytes, now_ms()])
        .map_err(|e| unclear(e.into()))?;
    let done = tokio::task::spawn_blocking(move || -> Result<()> {
        found.checkout.recheck()?;
        for path in &found.tooling {
            let path = found.checkout.cwd.join(path.trim_end_matches('/'));
            if path.symlink_metadata()?.is_dir() { std::fs::remove_dir_all(path)? } else { std::fs::remove_file(path)? }
        }
        // Without force, Git itself refuses when a file was changed or added since.
        found.checkout.remove_local(false)
    }).await.map_err(anyhow::Error::from).and_then(|r| r);
    if let Err(e) = done {
        if has_folder(&t) {
            let _ = st.store.conn().execute("DELETE FROM removed_worktrees WHERE thread_id=?1", [&t.id]);
        }
        return Err(unclear(e));
    }
    note(st, sink, &t.id, &format!(
        "Council removed this worker's folder to free {}. Its work is merged, and its branch `{}` stays. If the worker is resumed, Council makes the folder again.",
        human(bytes), t.branch.as_deref().unwrap_or_default(),
    ));
    Ok(bytes)
}

fn human(bytes: i64) -> String {
    let gb = bytes as f64 / 1e9;
    if gb >= 1.0 { format!("about {gb:.1} GB") } else { format!("about {} MB", (bytes as f64 / 1e6).ceil()) }
}

/// The heartbeat's pass: only workers that started since Council does this by itself.
pub(super) async fn run(st: &Arc<AppState>, sink: &Sink) {
    let days = st.settings().worktree_keep_days as i64;
    if days == 0 {
        return;
    }
    let Ok(threads) = st.store.threads(None) else { return };
    let Ok(needed) = needed(st, &threads) else { return };
    let (mut looked, mut gone) = (0, 0);
    for t in threads.iter().filter(|t| t.status == "done" && has_folder(t)) {
        if older(&st.store, &t.id).unwrap_or(true) || pause::is(st, &t.project_id)
            || !matches!(settled(st, t, &needed, days * DAY_MS), Ok(Ok(())))
            || !clear_sweep::due_every(st, format!("worktree:{}", t.id), AGAIN_MS) {
            continue;
        }
        match remove(st, sink, &t.id, days * DAY_MS, None).await {
            Ok(_) => gone += 1,
            Err(why) if why.key == "unclear" => eprintln!("council: kept the folder of thread {}: {}", t.number, why.why),
            Err(_) => {}
        }
        looked += 1;
        if gone == REMOVED_PER_PASS || looked == LOOKED_PER_PASS {
            return;
        }
    }
}

/// A folder in the list that Settings shows.
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub id: String,
    pub number: i64,
    pub title: String,
    pub project: String,
    /// Measured only for those that can go.
    pub bytes: i64,
    /// Why it stays. None: it can go.
    pub keep: Option<Keep>,
    #[serde(skip)]
    head: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Survey {
    /// "" | "looking" | "looked" | "removing" | "removed"
    pub phase: &'static str,
    pub done: usize,
    pub total: usize,
    pub rows: Vec<Row>,
    /// Folders beside them that no worker here belongs to. Council leaves those alone.
    pub unknown: usize,
    pub removed: usize,
    pub freed: i64,
    pub error: Option<String>,
}

fn survey(st: &AppState) -> std::sync::MutexGuard<'_, Survey> {
    st.worktree_survey.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn current(st: &AppState) -> Survey {
    survey(st).clone()
}

/// For folders the user removes by hand: one day, so that nothing goes from under work that has just ended.
const REST_BY_HAND_MS: i64 = DAY_MS;

/// Look at every worker's folder, in the background. Changes nothing.
pub fn start_survey(st: &Arc<AppState>) -> Result<Survey> {
    {
        let mut s = survey(st);
        ensure!(!matches!(s.phase, "looking" | "removing"), "Council is already at work on the folders");
        *s = Survey { phase: "looking", ..Default::default() };
    }
    let st2 = st.clone();
    tokio::spawn(async move {
        let st = st2;
        let ended = look_at_all(&st).await;
        let mut s = survey(&st);
        s.phase = "looked";
        s.error = ended.err().map(|e| format!("{e:#}"));
    });
    Ok(current(st))
}

async fn look_at_all(st: &AppState) -> Result<()> {
    let threads = st.store.threads(None)?;
    let needed = needed(st, &threads)?;
    let names: std::collections::HashMap<String, String> = st.store.projects()?.into_iter().map(|p| (p.id, p.name)).collect();
    let here: Vec<&Thread> = threads.iter().filter(|t| has_folder(t)).collect();
    let unknown = {
        let known: HashSet<PathBuf> = here.iter().filter_map(|t| Path::new(t.worktree_path.as_deref()?).canonicalize().ok()).collect();
        let root = st.paths.projects();
        tokio::task::spawn_blocking(move || strangers(&root, &known)).await?
    };
    {
        let mut s = survey(st);
        s.total = here.len();
        s.unknown = unknown;
    }
    for t in here {
        let (head, bytes, keep) = match check(st, t, &needed, REST_BY_HAND_MS, None).await {
            Ok(found) => {
                let cwd = found.checkout.cwd.clone();
                (found.head, tokio::task::spawn_blocking(move || size(&cwd)).await?, None)
            }
            Err(why) => (String::new(), 0, Some(why)),
        };
        let row = Row { id: t.id.clone(), number: t.number, title: t.title.clone(), project: names.get(&t.project_id).cloned().unwrap_or_default(), bytes, keep, head };
        let mut s = survey(st);
        s.rows.push(row);
        s.done += 1;
    }
    Ok(())
}

/// Worktrees in Council's folder that none of `known` is.
fn strangers(projects: &Path, known: &HashSet<PathBuf>) -> usize {
    let mut count = 0;
    let mut open: Vec<(PathBuf, usize)> = std::fs::read_dir(projects).into_iter().flatten().flatten().map(|p| (p.path().join("worktrees"), 0)).collect();
    while let Some((dir, depth)) = open.pop() {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
            let path = e.path();
            if path.join(".git").symlink_metadata().is_ok() {
                count += usize::from(!path.canonicalize().is_ok_and(|p| known.contains(&p)));
            } else if depth < 3 {
                // Branch names have slashes.
                open.push((path, depth + 1));
            }
        }
    }
    count
}

/// Remove the folders that the user picked from the last look. Each is checked again first.
pub fn remove_picked(st: &Arc<AppState>, ids: &[String]) -> Result<Survey> {
    let picked: Vec<(String, String)> = {
        let mut s = survey(st);
        ensure!(s.phase == "looked", "Look for folders first");
        let picked: Vec<_> = s.rows.iter().filter(|r| r.keep.is_none() && ids.contains(&r.id)).map(|r| (r.id.clone(), r.head.clone())).collect();
        ensure!(!picked.is_empty() && picked.len() == ids.len(), "The list has changed. Look again");
        (s.phase, s.done, s.total, s.error) = ("removing", 0, picked.len(), None);
        picked
    };
    let st2 = st.clone();
    tokio::spawn(async move {
        let st = st2;
        let sink = st.sink();
        for (id, head) in picked {
            let result = remove(&st, &sink, &id, REST_BY_HAND_MS, Some(&head)).await;
            let mut s = survey(&st);
            s.done += 1;
            match result {
                Ok(bytes) => {
                    s.removed += 1;
                    s.freed += bytes;
                    s.rows.retain(|r| r.id != id);
                }
                Err(why) => {
                    if let Some(r) = s.rows.iter_mut().find(|r| r.id == id) {
                        r.keep = Some(why);
                    }
                }
            }
        }
        survey(&st).phase = "removed";
    });
    Ok(current(st))
}
