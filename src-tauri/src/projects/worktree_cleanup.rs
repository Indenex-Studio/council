//! Removing the work folders (git worktrees) of finished local workers, which otherwise pile up
//! until the disk is full.
//!
//! Only the folder goes. The worker, its history and its branch stay, and a worker that is resumed
//! gets its folder back from the branch ([`restore`]). A folder is removed only when nothing in it
//! could be missed: its worker is done, nobody waits for it, and everything it made is merged. What
//! can't be established counts as a reason to keep it. A copy of unapproved commits (a ref under
//! `refs/council/`) is no approval, so it never makes a folder removable.
//!
//! By itself Council does this only for folders made since this computer learned to. Those that
//! were there before ([`Line`]) go only when the user picks them in Settings → Workers. There the user
//! can also pick folders of workers that stopped without being marked done, if they hold nothing either.
//!
//! A folder is first renamed, then checked once more where nobody finds it, and only then taken out
//! of Git and deleted. So it is either all there or gone, whatever stops Council in between.
use super::{autopilot, clear_sweep, delivery, instructions, launch, note, pause, reopen, worker, workspace, Sink};
use crate::github::clearance;
use crate::state::AppState;
use crate::store::{now_ms, Thread};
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

/// Beside the folder, so that links between it and the project keep working. A branch name can't start with a dot.
const CHECKING: &str = ".council-checking-";
const REMOVED: &str = ".council-removed-";

/// Held while folders are moved.
static MOVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) fn init(c: &Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS removed_worktrees(
            thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
            head TEXT NOT NULL, bytes INTEGER NOT NULL, removed_at INTEGER NOT NULL);",
    )?;
    Ok(())
}

/// The folders that were on this computer when Council first ran here with this feature. A file of this
/// computer's own: the database travels to other computers, where other folders are.
struct Line(HashSet<PathBuf>);

impl Line {
    fn file(st: &AppState) -> PathBuf {
        st.paths.data.join("worktrees-before-cleanup.json")
    }

    /// Draws it the first time. What can't be read or written is an error, and then nothing is removed.
    fn read(st: &AppState) -> Result<Self> {
        let file = Self::file(st);
        match std::fs::read(&file) {
            Ok(text) => Ok(Self(serde_json::from_slice(&text).context("The list of older folders is damaged")?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let here: HashSet<PathBuf> = folders(&st.paths.projects())?.into_iter().collect();
                let tmp = file.with_extension("tmp");
                std::fs::write(&tmp, serde_json::to_vec(&here)?)?;
                std::fs::File::open(&tmp)?.sync_all()?;
                std::fs::rename(&tmp, &file)?;
                Ok(Self(here))
            }
            Err(e) => Err(e.into()),
        }
    }

    fn older(&self, t: &Thread) -> bool {
        t.worktree_path.as_deref().and_then(|w| Path::new(w).canonicalize().ok()).is_none_or(|w| self.0.contains(&w))
    }
}

/// Every worktree in Council's folder, with the ones that are being removed, as real paths.
fn folders(projects: &Path) -> Result<Vec<PathBuf>> {
    let list = |dir: &Path| -> Result<Vec<PathBuf>> {
        match std::fs::read_dir(dir) {
            Ok(entries) => Ok(entries.map(|e| Ok(e?.path())).collect::<std::io::Result<Vec<_>>>()?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(e).with_context(|| format!("reading {}", dir.display())),
        }
    };
    let mut out = vec![];
    let mut open: Vec<(PathBuf, usize)> = list(projects)?.into_iter().filter(|p| p.is_dir()).map(|p| (p.join("worktrees"), 0)).collect();
    while let Some((dir, depth)) = open.pop() {
        for path in list(&dir)? {
            if !path.symlink_metadata()?.is_dir() {
                continue;
            }
            if path.join(".git").symlink_metadata().is_ok() || aside(&path, CHECKING).is_some() || aside(&path, REMOVED).is_some() {
                out.push(path.canonicalize()?);
            } else if depth < 5 {
                // Branch names have slashes.
                open.push((path, depth + 1));
            }
        }
    }
    Ok(out)
}

/// The name a folder that was put aside had before.
fn aside<'a>(path: &'a Path, mark: &str) -> Option<&'a str> {
    path.file_name()?.to_str()?.strip_prefix(mark)
}

/// The commit this worker's branch was at when Council removed its folder, if it did and the folder is still gone.
pub(crate) fn removed(st: &AppState, t: &Thread) -> Result<Option<String>> {
    let here = t.worktree_path.as_deref().is_some_and(|w| crate::devices::split(w).is_some() || Path::new(w).join(".git").symlink_metadata().is_ok());
    if here {
        return Ok(None);
    }
    Ok(st.store.conn().query_row("SELECT head FROM removed_worktrees WHERE thread_id=?1", [&t.id], |r| r.get(0)).optional()?)
}

/// For a worker whose folder Council removed: the commit that its branch is at, as when the folder went. An
/// error if the branch is gone or has moved. None: it has its folder, or somebody else removed that.
pub(crate) fn head_without_folder(st: &AppState, t: &Thread) -> Result<Option<String>> {
    let Some(head) = removed(st, t)? else { return Ok(None) };
    let repo = st.store.project(&t.project_id)?.repo_path.context("Missing project repository")?;
    let branch = format!("refs/heads/{}^{{commit}}", t.branch.as_deref().context("Missing branch")?);
    let now = workspace::git(Path::new(&repo), &["rev-parse", "--verify", "--end-of-options", &branch])?;
    ensure!(now == head, "The worker's branch has moved since Council removed its folder");
    Ok(Some(head))
}

/// The name `dir` gets while it is put aside.
fn beside(dir: &Path, mark: &str) -> Result<PathBuf> {
    Ok(dir.with_file_name(format!("{mark}{}", dir.file_name().and_then(|n| n.to_str()).context("Unusual folder name")?)))
}

/// A build that was still running may have made the folder again, for its output only. That goes out of the way.
fn output_aside(cwd: &Path) -> Result<()> {
    let output = std::fs::read_dir(cwd).is_ok_and(|mut all| all.all(|e| e.is_ok_and(|e| e.file_name().to_str().is_some_and(rebuilt))));
    if output {
        let mut gone = beside(cwd, REMOVED)?.into_os_string();
        gone.push(format!("-{}", uuid::Uuid::new_v4()));
        std::fs::rename(cwd, gone)?;
    }
    Ok(())
}

/// Give a folder that was being checked its own name again.
fn put_back(checking: &Path, cwd: &Path) -> Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(checking, cwd) {
            Ok(()) => return Ok(()),
            // The build may be quicker than this once or twice.
            Err(e) if tries == 20 => return Err(e).with_context(|| format!("couldn't put the folder back: all of it is at {}", checking.display())),
            Err(_) => {}
        }
        tries += 1;
        let _ = output_aside(cwd);
    }
}

/// Say once in the worker's thread where its folder is, when it couldn't be put back.
fn tell_where(st: &AppState, sink: &Sink, t: &Thread, checking: &Path) {
    let Ok(m) = checking.symlink_metadata() else { return };
    let step = format!("folder-aside:{}", m.ino());
    if autopilot::completed_at(st, &t.id, "", &step).is_some() {
        return;
    }
    autopilot::record(st, &t.id, "", &step);
    note(st, sink, &t.id, &format!(
        "Council was checking whether this worker's folder can be removed, and couldn't give it its name back, because something else is at `{}` now. Nothing was deleted: the whole folder is at `{}`. Move away what is in its place, and Council puts it back within about an hour, or when the worker is resumed.",
        t.worktree_path.as_deref().unwrap_or_default(), checking.display(),
    ));
}

/// Put back the folder of a worker that goes on after all. Nothing to do when Council didn't remove it.
pub(super) fn restore(st: &AppState, t: &Thread, repo: &Path, cwd: &Path) -> Result<()> {
    // Council ended while it was checking the folder: that one is still whole.
    let checking = beside(cwd, CHECKING)?;
    if checking.symlink_metadata().is_ok() && cwd.join(".git").symlink_metadata().is_err() {
        return put_back(&checking, cwd);
    }
    let Some(head) = removed(st, t)? else { return Ok(()) };
    let branch = t.branch.as_deref().context("Missing branch")?;
    output_aside(cwd)?;
    workspace::restore_local(repo, cwd, branch, &head).with_context(|| format!("Council removed this worker's folder, which held no work of its own any more, and couldn't make it again from its branch {branch}"))?;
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
        && t.worktree_path.as_deref().is_some_and(|w| crate::devices::split(w).is_none() && Path::new(w).join(".git").symlink_metadata().is_ok())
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

/// Who wants a folder gone.
#[derive(Clone, Copy)]
enum By {
    /// Council itself: only of workers marked done, this long ago.
    Itself(i64),
    /// The user, in Settings → Workers.
    Hand,
}

impl By {
    /// How long this worker must have rested. None: its folder stays.
    fn rest_ms(self, t: &Thread) -> Option<i64> {
        match (self, t.status.as_str()) {
            (By::Itself(ms), "done") => Some(ms),
            // So that nothing goes from under work that has just ended.
            (By::Hand, "done") => Some(DAY_MS),
            // Nobody said that these have ended. Going on with one makes its folder again.
            (By::Hand, "idle" | "stopped" | "failed" | "usage_limit") => Some(3 * DAY_MS),
            _ => None,
        }
    }
}

/// What Council's own records say.
fn settled(st: &AppState, t: &Thread, needed: &HashSet<String>, by: By) -> Result<Result<(), Keep>> {
    let Some(rest_ms) = by.rest_ms(t) else {
        return Ok(Err(keep("unfinished", "its worker hasn't ended")));
    };
    let waits = {
        let c = st.store.conn();
        let asks = |sql: &str| c.query_row(sql, [&t.id], |r| r.get::<_, bool>(0));
        asks("SELECT EXISTS(SELECT 1 FROM decisions WHERE answer IS NULL AND (thread_id=?1 OR signoff_for=?1 OR looks_for=?1))")?
            || asks("SELECT EXISTS(SELECT 1 FROM thread_items WHERE thread_id=?1 AND kind='approval' AND status='open')")?
            // A look that the user saw on a card and passed over keeps the status it had.
            || asks("SELECT EXISTS(SELECT 1 FROM visuals v WHERE thread_id=?1 AND status='new'
                AND NOT EXISTS(SELECT 1 FROM decisions d WHERE d.looks_for=?1 AND d.answer IS NOT NULL AND instr(d.images,v.id)))")?
    };
    if waits {
        return Ok(Err(keep("waiting", "something of it still waits for your answer")));
    }
    // As soon as the connection is back, or its project isn't paused any more.
    if autopilot::reconnects(st, t) {
        return Ok(Err(keep("needed", "Council is about to go on with its worker")));
    }
    if needed.contains(&t.id) || instructions::waiting(&st.store, &t.id)? || reopen::under_way(st, &t.id)?
        || st.publishing.lock().unwrap_or_else(|p| p.into_inner()).contains(&t.id)
        || delivery::part(&st.store, &t.id)?.is_some_and(|p| p.open())
        || delivery::parts_of(&st.store, &t.id)?.iter().any(|p| p.open()) {
        return Ok(Err(keep("needed", "other work still needs it")));
    }
    if now_ms() - t.updated_at.or(t.started_at).unwrap_or(i64::MAX) < rest_ms {
        return Ok(Err(keep("recent", "its worker ended only recently")));
    }
    Ok(Ok(()))
}

struct Looked {
    checkout: workspace::Checkout,
    head: String,
    /// It made no commits, or they are all in the base branch on GitHub.
    merged: bool,
    bytes: i64,
}

/// What the folder itself says. Reads only.
fn look(t: &Thread, cwd: &Path, repo: &Path) -> Result<Result<Looked, Keep>> {
    let branch = t.branch.as_deref().context("Missing branch")?;
    // Also refuses a detached HEAD and another branch.
    let checkout = workspace::inspect_local(cwd, repo, branch)?;
    if let Some(why) = contents(cwd, &checkout.own)? {
        return Ok(Err(why));
    }
    let run = |args: &[&str]| workspace::git(cwd, args);
    let head = run(&["rev-parse", "--verify", "HEAD^{commit}"])?;
    let began = run(&["reflog", "show", "--format=%H %gs", &format!("refs/heads/{branch}"), "--"])?;
    let untouched = began.lines().last().and_then(|l| l.split_once(' ')).is_some_and(|(sha, how)| sha == head && how.starts_with("branch: Created from"));
    if let Some(why) = only_here(cwd, &checkout.own, branch)? {
        return Ok(Err(why));
    }
    let base = format!("refs/remotes/origin/{}", t.base.as_deref().context("Missing base branch")?);
    let merged = untouched || run(&["merge-base", "--is-ancestor", &head, &base]).is_ok();
    let bytes = match measure(cwd)? {
        Ok(bytes) => bytes,
        Err(why) => return Ok(Err(why)),
    };
    Ok(Ok(Looked { checkout, head, merged, bytes }))
}

/// Anything in the files that no commit has. Also works for a folder that was put aside.
fn contents(cwd: &Path, own: &Path) -> Result<Option<Keep>> {
    for state in ["rebase-merge", "rebase-apply", "MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG", "locked"] {
        if own.join(state).symlink_metadata().is_ok() {
            return Ok(Some(keep("uncommitted", "a merge, rebase or lock is open in it")));
        }
    }
    let run = |args: &[&str]| workspace::git(cwd, args);
    // Whatever the user's own Git settings hide is asked for here.
    let status = run(&["status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=normal", "--ignored=matching", "--ignore-submodules=none"])?;
    for entry in status.split('\0').filter(|e| !e.is_empty()) {
        if let Some(path) = entry.strip_prefix("!! ") {
            if !rebuilt(path) {
                return Ok(Some(keep("ignored", format!("it has a file that Git ignores and that may be the only copy: {path}"))));
            }
        } else {
            // Also AGENTS.md and the like, which don't count as uncommitted work elsewhere: a worker may have written them.
            return Ok(Some(keep("uncommitted", format!("it has uncommitted changes: {}", entry.get(3..).unwrap_or(entry)))));
        }
    }
    // Files that Git was told not to look at: `status` is silent about changes to them.
    for line in run(&["ls-files", "-v", "-z"])?.split('\0') {
        let Some((tag, path)) = line.split_once(' ') else { continue };
        let hidden = tag.starts_with(|c: char| c.is_ascii_lowercase()) || tag == "S" && cwd.join(path).symlink_metadata().is_ok();
        if hidden {
            return Ok(Some(keep("uncommitted", format!("Git was told to ignore changes to {path}"))));
        }
    }
    Ok(None)
}

/// Commits that go with the folder: Git keeps its HEAD log and some refs for this worktree alone.
fn only_here(cwd: &Path, own: &Path, branch: &str) -> Result<Option<Keep>> {
    let run = |args: &[&str]| workspace::git(cwd, args);
    let why = || Some(keep("unmerged", "it has commits that are on no branch, from work that was tried or rewritten there"));
    if own.join("modules").symlink_metadata().is_ok() || !run(&["for-each-ref", "--count=1", "refs/worktree", "refs/bisect", "refs/rewritten"])?.is_empty() {
        return Ok(why());
    }
    ensure!(own.join("logs/HEAD").is_file(), "Git kept no log of what was done in it");
    let been = run(&["reflog", "show", "--format=%H", "HEAD", "--"])?;
    let shared = run(&["reflog", "show", "--format=%H", &format!("refs/heads/{branch}"), "--"])?;
    let mut been: Vec<&str> = been.lines().collect();
    been.sort_unstable();
    been.dedup();
    let mut shared: HashSet<&str> = shared.lines().collect();
    shared.retain(|s| !s.is_empty());
    // A few at a time, so that a long log fits on the command line.
    for some in been.chunks(500) {
        let fresh: Vec<&str> = some.iter().filter(|s| !shared.contains(*s)).copied().collect();
        if fresh.is_empty() {
            continue;
        }
        let args: Vec<&str> = ["rev-list", "--ignore-missing"].into_iter().chain(fresh).chain(["--not", "--branches", "--tags", "--remotes"]).collect();
        // What the branch's own log has stays with the branch, and so do the commits before it.
        let mut left: HashSet<String> = run(&args)?.lines().map(String::from).collect();
        if left.is_empty() {
            continue;
        }
        for start in shared.iter().collect::<Vec<_>>().chunks(500) {
            let args: Vec<&str> = ["rev-list", "--ignore-missing"].into_iter().chain(start.iter().map(|s| **s)).chain(["--not", "--branches", "--tags", "--remotes"]).collect();
            for known in run(&args)?.lines() {
                left.remove(known);
            }
        }
        if !left.is_empty() {
            return Ok(why());
        }
    }
    Ok(None)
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
async fn check(st: &AppState, t: &Thread, needed: &HashSet<String>, by: By, proven: Option<&str>) -> Result<Looked, Keep> {
    settled(st, t, needed, by).map_err(unclear)??;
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

/// About what deleting `dir` frees. Never follows a link. Another Git repository in it, such as a clone
/// below `target`, may have commits of its own.
fn measure(dir: &Path) -> Result<Result<i64, Keep>> {
    let mut total = 0;
    let mut open = vec![dir.to_owned()];
    while let Some(d) = open.pop() {
        if d != dir && (d.join(".git").symlink_metadata().is_ok() || ["HEAD", "objects", "refs"].iter().all(|f| d.join(f).symlink_metadata().is_ok())) {
            return Ok(Err(keep("ignored", format!("it has another Git repository in it: {}", d.strip_prefix(dir).unwrap_or(&d).display()))));
        }
        for e in std::fs::read_dir(&d).with_context(|| format!("reading {}", d.display()))? {
            let path = e?.path();
            let m = match path.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                m => m?,
            };
            if m.is_dir() {
                open.push(path);
            } else if m.nlink() == 1 {
                total += m.blocks() as i64 * 512;
            }
        }
    }
    Ok(Ok(total))
}

/// Delete a folder that was put aside for good. What can't be deleted now is tried again later.
fn delete(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if std::fs::remove_dir_all(dir).is_ok() {
        return Ok(());
    }
    // A build may have left folders without write permission.
    let mut open = vec![dir.to_owned()];
    while let Some(d) = open.pop() {
        let mode = d.symlink_metadata()?.permissions().mode();
        let _ = std::fs::set_permissions(&d, std::fs::Permissions::from_mode(mode | 0o700));
        open.extend(std::fs::read_dir(&d)?.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()));
    }
    std::fs::remove_dir_all(dir)
}

/// Finish what was cut off: a folder that was still being checked goes back, one that was settled is deleted.
async fn finish_cut_off(st: &AppState, sink: &Sink) -> Result<()> {
    let _moving = MOVING.lock().await;
    let root = st.paths.projects();
    let stuck = tokio::task::spawn_blocking(move || -> Result<Vec<(PathBuf, PathBuf)>> {
        let mut stuck = vec![];
        for path in folders(&root)? {
            if let Some(name) = aside(&path, CHECKING) {
                let back = path.with_file_name(name);
                if let Err(e) = put_back(&path, &back) {
                    eprintln!("council: {e:#}");
                    stuck.push((path, back));
                }
            } else if aside(&path, REMOVED).is_some() {
                if let Err(e) = delete(&path) {
                    eprintln!("council: couldn't delete {}: {e}", path.display());
                }
            }
        }
        Ok(stuck)
    }).await??;
    if stuck.is_empty() {
        return Ok(());
    }
    let threads = st.store.threads(None)?;
    for (path, back) in stuck {
        // The folder itself may be gone, so only what is above it can be resolved.
        let at = |w: &str| Some(Path::new(w).parent()?.canonicalize().ok()?.join(Path::new(w).file_name()?));
        if let Some(t) = threads.iter().find(|t| t.kind == "worker" && !t.cloud && t.worktree_path.as_deref().and_then(at).as_ref() == Some(&back)) {
            tell_where(st, sink, t, &path);
        }
    }
    Ok(())
}

/// Remove one folder after checking everything again, while the worker can't start. Returns what that freed.
async fn remove(st: &AppState, sink: &Sink, id: &str, by: By, proven: Option<&str>) -> Result<i64, Keep> {
    let _removal = worker::claim_removal(st, id).await.map_err(unclear)?;
    let t = st.store.thread(id).map_err(unclear)?;
    if !has_folder(&t) {
        return Err(keep("unclear", "its folder is already gone"));
    }
    let needed = st.store.threads(None).and_then(|all| needed(st, &all)).map_err(unclear)?;
    let found = check(st, &t, &needed, by, proven).await?;
    let _moving = MOVING.lock().await;
    let (bytes, head) = (found.bytes, found.head.clone());
    let (cwd, repo) = (found.checkout.cwd.clone(), found.checkout.repo.clone());
    let (checking, gone) = (beside(&cwd, CHECKING).map_err(unclear)?, beside(&cwd, REMOVED).map_err(unclear)?);
    // What an earlier removal of the same worker left.
    if gone.symlink_metadata().is_ok() {
        let gone = gone.clone();
        tokio::task::spawn_blocking(move || delete(&gone)).await.map_err(|e| unclear(e.into()))?.map_err(|e| unclear(e.into()))?;
    }
    let last = {
        let checking = checking.clone();
        tokio::task::spawn_blocking(move || -> Result<Result<(), Keep>> {
            let cwd = found.checkout.cwd.clone();
            found.checkout.recheck()?;
            ensure!(checking.symlink_metadata().is_err(), "an earlier removal wasn't finished");
            std::fs::rename(&cwd, &checking)?;
            // From here on nobody finds it by its name. Whoever was in it still is.
            let look = || -> Result<Option<Keep>> {
                if in_use(&checking) {
                    return Ok(Some(keep("needed", "a program is open in it")));
                }
                if let Some(why) = contents(&checking, &found.checkout.own)? {
                    return Ok(Some(why));
                }
                ensure!(workspace::git(&checking, &["rev-parse", "HEAD"])? == found.head, "its commit has changed");
                Ok(measure(&checking)?.err())
            };
            let back = || put_back(&checking, &cwd);
            match look() {
                Ok(None) => Ok(Ok(())),
                Ok(Some(why)) => { back()?; Ok(Err(why)) }
                Err(e) => { back()?; Err(e) }
            }
        }).await.map_err(|e| unclear(e.into()))?
    };
    if !matches!(last, Ok(Ok(()))) {
        // Only there if it couldn't be put back.
        tell_where(st, sink, &t, &checking);
    }
    last.map_err(unclear)??;
    // Written down first: from the second rename on, the folder is gone for good, also if Council ends here.
    let written = st.store.conn().execute("INSERT OR REPLACE INTO removed_worktrees(thread_id,head,bytes,removed_at) VALUES(?1,?2,?3,?4)", params![t.id, head, bytes, now_ms()])
        .map_err(anyhow::Error::from).and_then(|_| Ok(std::fs::rename(&checking, &gone)?));
    if let Err(e) = written {
        let back = put_back(&checking, &cwd);
        tell_where(st, sink, &t, &checking);
        back.map_err(unclear)?;
        return Err(unclear(e));
    }
    let forgotten = tokio::task::spawn_blocking(move || workspace::forget_missing(&repo, &cwd)).await.map_err(anyhow::Error::from).and_then(|r| r);
    if let Err(e) = forgotten {
        // `restore` does it otherwise.
        eprintln!("council: Git still lists the removed folder of thread {}: {e:#}", t.number);
    }
    let deleted = {
        let gone = gone.clone();
        tokio::task::spawn_blocking(move || delete(&gone)).await.map_err(|e| unclear(e.into()))?
    };
    if let Err(e) = deleted {
        eprintln!("council: couldn't delete all of {} yet: {e}", gone.display());
    }
    note(st, sink, &t.id, &format!(
        "Council removed this worker's folder to free {}. It held no work that isn't in the project already, and its branch `{}` stays. If the worker is resumed, Council makes the folder again.",
        human(bytes), t.branch.as_deref().unwrap_or_default(),
    ));
    Ok(bytes)
}

fn human(bytes: i64) -> String {
    let gb = bytes as f64 / 1e9;
    if gb >= 1.0 { format!("about {gb:.1} GB") } else { format!("about {} MB", (bytes as f64 / 1e6).ceil()) }
}

/// The heartbeat's pass: only folders made since this computer does this by itself.
pub(super) async fn run(st: &Arc<AppState>, sink: &Sink) {
    if clear_sweep::due_every(st, "worktrees-cut-off".into(), 60 * 60_000) {
        if let Err(e) = finish_cut_off(st, sink).await {
            eprintln!("council: couldn't finish removing folders: {e:#}");
        }
    }
    // Drawn whatever the setting says, so that turning it on later doesn't sweep what was there before.
    let line = match Line::read(st) {
        Ok(line) => line,
        Err(e) => {
            eprintln!("council: removes no folders by itself: {e:#}");
            return;
        }
    };
    let days = st.settings().worktree_keep_days as i64;
    if days == 0 {
        return;
    }
    let Ok(threads) = st.store.threads(None) else { return };
    let Ok(needed) = needed(st, &threads) else { return };
    let (mut looked, mut gone) = (0, 0);
    for t in threads.iter().filter(|t| t.status == "done" && has_folder(t)) {
        if line.older(t) || pause::is(st, &t.project_id)
            || !matches!(settled(st, t, &needed, By::Itself(days * DAY_MS)), Ok(Ok(())))
            || !clear_sweep::due_every(st, format!("worktree:{}", t.id), AGAIN_MS) {
            continue;
        }
        match remove(st, sink, &t.id, By::Itself(days * DAY_MS), None).await {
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
    /// Whether the worker is marked done.
    pub done: bool,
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
        tokio::task::spawn_blocking(move || folders(&root)).await??.iter()
            .filter(|p| !known.contains(*p) && aside(p, CHECKING).is_none() && aside(p, REMOVED).is_none()).count()
    };
    {
        let mut s = survey(st);
        s.total = here.len();
        s.unknown = unknown;
    }
    for t in here {
        let (head, bytes, keep) = match check(st, t, &needed, By::Hand, None).await {
            Ok(found) => (found.head, found.bytes, None),
            Err(why) => (String::new(), 0, Some(why)),
        };
        let row = Row { id: t.id.clone(), number: t.number, title: t.title.clone(), project: names.get(&t.project_id).cloned().unwrap_or_default(), done: t.status == "done", bytes, keep, head };
        let mut s = survey(st);
        s.rows.push(row);
        s.done += 1;
    }
    Ok(())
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
            let result = remove(&st, &sink, &id, By::Hand, Some(&head)).await;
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
