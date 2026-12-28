//! Shared verification runs: Council runs builds, tests and lints for its
//! sessions, once per exact source tree, and hands the result to everyone who
//! asks for the same thing.
//!
//! - **Identity.** A run's key binds the source tree (a git tree id of the
//!   worktree including uncommitted and untracked, non-ignored files, or of a
//!   pinned commit), the folder, the exact argument list, the toolchain's
//!   version output, the platform and the key format. Anything else Council
//!   controls (environment, build folder) is fixed per project.
//! - **Reuse.** A passing run whose tree didn't change while it ran is reused
//!   for the same key. Failures are never reused, so a flaky failure is
//!   always tried again.
//! - **No duplicates.** A request for a key that is already queued or running
//!   joins that run instead of starting another.
//! - **Lanes.** Compilers run one at a time on this computer (the heavy lane,
//!   `COUNCIL_VERIFY_HEAVY` to change); formatters, linters and script checks
//!   run several at once (`COUNCIL_VERIFY_LIGHT`). Runs on the same tree are
//!   grouped back to back. All Cargo runs of a project share one build folder,
//!   so dependencies compiled once are reused across worktrees and commits.
//! - **Logs.** Every run's full output is kept under the data folder's
//!   `verification/logs`, and every run and reuse is recorded in
//!   `verification/runs.sqlite`, separate from Council's main database.
//! - **Restart.** Runs that were queued or running when Council stopped are
//!   recorded as interrupted and never reused.

pub mod command;
pub mod lanes;
pub mod tool;
#[cfg(test)]
mod tests;

use anyhow::{bail, Context, Result};
use command::Lane;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::watch;

const KEY_VERSION: &str = "council-verify-v1";
pub const HEAVY_TIMEOUT: Duration = Duration::from_secs(45 * 60);
pub const LIGHT_TIMEOUT: Duration = Duration::from_secs(15 * 60);

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// What to verify.
#[derive(Clone, Debug)]
pub enum Source {
    /// A session's own worktree, as it is on disk now.
    Worktree(PathBuf),
    /// A pinned commit of the project's repository, checked out in Council's own folder.
    Commit { repo: PathBuf, sha: String },
}

#[derive(Clone, Debug)]
pub struct Request {
    pub project_id: String,
    pub thread_id: String,
    pub command: String,
    /// Folder inside the checkout, relative ("" for the top).
    pub dir: String,
    pub source: Source,
    /// Run again even if a passing result exists (still joins a run in progress).
    pub fresh: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Record {
    pub id: String,
    pub key: String,
    pub project_id: String,
    pub thread_id: String,
    pub command: String,
    pub dir: String,
    pub tree: String,
    pub source: String,
    pub lane: String,
    /// queued, running, passed, failed, timed_out, error, interrupted
    pub state: String,
    pub exit_code: Option<i32>,
    pub queued_ms: i64,
    pub started_ms: Option<i64>,
    pub finished_ms: Option<i64>,
    pub log_path: String,
    /// Passing and the tree didn't change while it ran.
    pub reusable: bool,
    pub note: Option<String>,
}

impl Record {
    pub fn finished(&self) -> bool {
        !matches!(self.state.as_str(), "queued" | "running")
    }
    pub fn duration_ms(&self) -> Option<i64> {
        Some(self.finished_ms? - self.started_ms?)
    }
}

/// How a request was served.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Served {
    /// A new run started for this request.
    Started,
    /// Joined an identical run already queued or running.
    Joined,
    /// Reused an earlier passing result.
    Reused,
}

#[derive(Clone, Debug, Serialize)]
pub struct Ticket {
    pub id: String,
    pub served: Served,
}

struct Running {
    rx: watch::Receiver<Option<Record>>,
}

pub struct Service {
    root: PathBuf,
    db: Mutex<Connection>,
    lanes: Arc<lanes::Lanes>,
    /// Key → the run queued or in progress for it.
    inflight: Mutex<HashMap<String, (String, Arc<Running>)>>,
    /// Run id → watcher, for runs still in progress.
    by_id: Mutex<HashMap<String, Arc<Running>>>,
    /// One Council checkout per project, used by one run at a time.
    checkouts: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Tests: run programs from this folder instead of PATH.
    #[cfg(test)]
    bin: Option<PathBuf>,
}

fn env_cap(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).filter(|n| *n > 0).unwrap_or(default)
}

static SERVICES: OnceLock<Mutex<HashMap<PathBuf, Arc<Service>>>> = OnceLock::new();

/// The service for a data folder, opened on first use (which also records
/// interrupted runs from an earlier start).
pub fn service(data: &Path) -> Result<Arc<Service>> {
    let all = SERVICES.get_or_init(Default::default);
    let mut all = all.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(s) = all.get(data) {
        return Ok(s.clone());
    }
    let light = env_cap("COUNCIL_VERIFY_LIGHT", 3);
    let s = Service::open(&data.join("verification"), env_cap("COUNCIL_VERIFY_HEAVY", 1), light)?;
    all.insert(data.to_path_buf(), s.clone());
    Ok(s)
}

/// Build and test slots in use, without opening the service: opening it creates folders and
/// closes interrupted runs. None until something has used it since Council started.
pub fn lanes_in_use(data: &Path) -> Option<serde_json::Value> {
    let all = SERVICES.get()?.lock().unwrap_or_else(|p| p.into_inner());
    all.get(data).map(|s| s.lanes())
}

const COLUMNS: &str = "id, key, project_id, thread_id, command, dir, tree, source, lane, state, exit_code, queued_ms, started_ms, finished_ms, log_path, reusable, note";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Record> {
    Ok(Record {
        id: r.get(0)?,
        key: r.get(1)?,
        project_id: r.get(2)?,
        thread_id: r.get(3)?,
        command: r.get(4)?,
        dir: r.get(5)?,
        tree: r.get(6)?,
        source: r.get(7)?,
        lane: r.get(8)?,
        state: r.get(9)?,
        exit_code: r.get(10)?,
        queued_ms: r.get(11)?,
        started_ms: r.get(12)?,
        finished_ms: r.get(13)?,
        log_path: r.get(14)?,
        reusable: r.get::<_, i64>(15)? != 0,
        note: r.get(16)?,
    })
}

fn git(dir: &Path, args: &[&str], index: Option<&Path>) -> Result<String> {
    let mut c = std::process::Command::new("git");
    c.arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null());
    for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE"] {
        c.env_remove(k);
    }
    if let Some(i) = index {
        c.env("GIT_INDEX_FILE", i);
    }
    let out = c.output().context("could not run git")?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The git tree id of a worktree as it is on disk: committed, staged,
/// unstaged and untracked (not ignored) files. Uses a throwaway index, so the
/// session's own index is untouched.
pub fn worktree_tree(wt: &Path) -> Result<String> {
    let tmp = tempfile::Builder::new().prefix("council-verify-index").tempdir().context("temp folder")?;
    let index = tmp.path().join("index");
    let head = git(wt, &["rev-parse", "--verify", "-q", "HEAD"], None).ok();
    match head {
        Some(_) => git(wt, &["read-tree", "HEAD"], Some(&index))?,
        None => git(wt, &["read-tree", "--empty"], Some(&index))?,
    };
    git(wt, &["add", "-A", "--", "."], Some(&index))?;
    git(wt, &["write-tree"], Some(&index))
}

pub fn commit_tree(repo: &Path, sha: &str) -> Result<String> {
    git(repo, &["rev-parse", "--verify", "-q", &format!("{sha}^{{tree}}")], None)
        .with_context(|| format!("Commit {sha} isn't in the project's local repository. Push it or commit it in a worktree first"))
}

fn toolchain(argv: &[String], cwd: &Path) -> String {
    let Some((prog, args)) = command::toolchain_probe(argv) else { return String::new() };
    std::process::Command::new(prog)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
        .map(|o| format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
        .unwrap_or_else(|_| format!("{prog} unavailable"))
}

/// The toolchain a pinned commit selects, probed before its checkout exists:
/// only the commit's toolchain files are laid out (at the top and along `dir`),
/// so rustup resolves them as it will in the checkout. The run probes again in
/// the real checkout and refuses reuse if they differ.
fn commit_toolchain(repo: &Path, sha: &str, dir: &str, argv: &[String]) -> Result<String> {
    if command::toolchain_probe(argv).is_none() {
        return Ok(String::new());
    }
    let tmp = tempfile::Builder::new().prefix("council-verify-probe").tempdir().context("temp folder")?;
    let mut prefix = PathBuf::new();
    let parts: Vec<&str> = if dir.is_empty() { vec![] } else { dir.split('/').collect() };
    for i in 0..=parts.len() {
        if i > 0 {
            prefix.push(parts[i - 1]);
        }
        std::fs::create_dir_all(tmp.path().join(&prefix))?;
        for name in ["rust-toolchain.toml", "rust-toolchain"] {
            let rel = prefix.join(name);
            let spec = format!("{sha}:{}", rel.display());
            if git(repo, &["cat-file", "-e", &spec], None).is_ok() {
                let out = std::process::Command::new("git").arg("-C").arg(repo).args(["show", &spec]).stdin(Stdio::null()).output()?;
                std::fs::write(tmp.path().join(&rel), out.stdout)?;
            }
        }
    }
    Ok(toolchain(argv, &tmp.path().join(dir)))
}

pub fn key(project: &str, tree: &str, dir: &str, argv: &[String], toolchain: &str) -> String {
    let mut h = Sha256::new();
    // Per project: results, logs and build folders never cross projects.
    for part in [KEY_VERSION, std::env::consts::OS, std::env::consts::ARCH, project, tree, dir, toolchain] {
        h.update(part.as_bytes());
        h.update([0]);
    }
    for a in argv {
        h.update(a.as_bytes());
        h.update([1]);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// A relative folder inside the checkout.
pub fn clean_dir(dir: &str) -> Result<String> {
    let d = dir.trim().trim_matches('/');
    if d.is_empty() || d == "." {
        return Ok(String::new());
    }
    if dir.trim().starts_with('/') || d.split('/').any(|p| p == ".." || p.is_empty()) || d.chars().any(|c| c.is_control() || c == '\\') {
        bail!("`dir` must be a folder inside the checkout, e.g. \"src-tauri\"");
    }
    Ok(d.to_string())
}

impl Service {
    pub fn open(root: &Path, heavy: usize, light: usize) -> Result<Arc<Self>> {
        std::fs::create_dir_all(root.join("logs")).with_context(|| format!("create {}", root.display()))?;
        let db = Connection::open(root.join("runs.sqlite"))?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS runs (
                id TEXT PRIMARY KEY, key TEXT NOT NULL, project_id TEXT NOT NULL, thread_id TEXT NOT NULL,
                command TEXT NOT NULL, dir TEXT NOT NULL, tree TEXT NOT NULL, source TEXT NOT NULL, lane TEXT NOT NULL,
                state TEXT NOT NULL, exit_code INTEGER, queued_ms INTEGER NOT NULL, started_ms INTEGER, finished_ms INTEGER,
                log_path TEXT NOT NULL, reusable INTEGER NOT NULL DEFAULT 0, note TEXT);
             CREATE INDEX IF NOT EXISTS runs_key ON runs(key, reusable, finished_ms);
             CREATE INDEX IF NOT EXISTS runs_project ON runs(project_id, queued_ms);
             CREATE TABLE IF NOT EXISTS uses (
                run_id TEXT NOT NULL, project_id TEXT NOT NULL, thread_id TEXT NOT NULL,
                served TEXT NOT NULL, at_ms INTEGER NOT NULL, saved_ms INTEGER NOT NULL DEFAULT 0);
             CREATE INDEX IF NOT EXISTS uses_project ON uses(project_id, at_ms);",
        )?;
        // Nothing from an earlier start is still running.
        db.execute(
            "UPDATE runs SET state='interrupted', reusable=0, finished_ms=COALESCE(finished_ms, ?1), note='Council stopped before this run finished' WHERE state IN ('queued','running')",
            params![now_ms()],
        )?;
        Ok(Arc::new(Self {
            root: root.to_path_buf(),
            db: Mutex::new(db),
            lanes: lanes::Lanes::new(heavy, light),
            inflight: Default::default(),
            by_id: Default::default(),
            checkouts: Default::default(),
            #[cfg(test)]
            bin: None,
        }))
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn record(&self, id: &str) -> Result<Option<Record>> {
        Ok(self.db().query_row(&format!("SELECT {COLUMNS} FROM runs WHERE id=?1"), params![id], row).optional()?)
    }

    fn reusable(&self, key: &str) -> Result<Option<Record>> {
        Ok(self
            .db()
            .query_row(&format!("SELECT {COLUMNS} FROM runs WHERE key=?1 AND reusable=1 ORDER BY finished_ms DESC LIMIT 1"), params![key], row)
            .optional()?)
    }

    fn write(&self, r: &Record) -> Result<()> {
        self.db().execute(
            &format!("INSERT OR REPLACE INTO runs ({COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)"),
            params![
                r.id, r.key, r.project_id, r.thread_id, r.command, r.dir, r.tree, r.source, r.lane, r.state, r.exit_code,
                r.queued_ms, r.started_ms, r.finished_ms, r.log_path, r.reusable as i64, r.note
            ],
        )?;
        Ok(())
    }

    fn used(&self, run: &Record, req: &Request, served: Served) -> Result<()> {
        let saved = if served == Served::Reused { run.duration_ms().unwrap_or(0) } else { 0 };
        let served = match served {
            Served::Started => "started",
            Served::Joined => "joined",
            Served::Reused => "reused",
        };
        self.db().execute(
            "INSERT INTO uses (run_id, project_id, thread_id, served, at_ms, saved_ms) VALUES (?1,?2,?3,?4,?5,?6)",
            params![run.id, req.project_id, req.thread_id, served, now_ms(), saved],
        )?;
        Ok(())
    }

    /// Start, join or reuse a run for this request.
    pub async fn submit(self: &Arc<Self>, req: Request) -> Result<Ticket> {
        let argv = command::parse(&req.command)?;
        let lane = command::classify(&argv)?;
        let dir = clean_dir(&req.dir)?;
        let (tree, probe, source) = {
            let (source, dir, argv) = (req.source.clone(), dir.clone(), argv.clone());
            tokio::task::spawn_blocking(move || -> Result<(String, String, String)> {
                Ok(match &source {
                    Source::Worktree(wt) => (worktree_tree(wt)?, toolchain(&argv, &wt.join(&dir)), "worktree".to_string()),
                    Source::Commit { repo, sha } => (commit_tree(repo, sha)?, commit_toolchain(repo, sha, &dir, &argv)?, format!("commit {sha}")),
                })
            })
            .await??
        };
        let key = key(&req.project_id, &tree, &dir, &argv, &probe);
        if !req.fresh {
            if let Some(hit) = self.reusable(&key)? {
                self.used(&hit, &req, Served::Reused)?;
                return Ok(Ticket { id: hit.id, served: Served::Reused });
            }
        }
        let mut inflight = self.inflight.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((id, _)) = inflight.get(&key) {
            let id = id.clone();
            drop(inflight);
            if let Some(r) = self.record(&id)? {
                self.used(&r, &req, Served::Joined)?;
            }
            return Ok(Ticket { id, served: Served::Joined });
        }
        let id = format!("v{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let log_dir = self.root.join("logs").join(&req.project_id);
        std::fs::create_dir_all(&log_dir)?;
        let record = Record {
            id: id.clone(),
            key: key.clone(),
            project_id: req.project_id.clone(),
            thread_id: req.thread_id.clone(),
            command: argv.join(" "),
            dir: dir.clone(),
            tree: tree.clone(),
            source,
            lane: lane.as_str().into(),
            state: "queued".into(),
            exit_code: None,
            queued_ms: now_ms(),
            started_ms: None,
            finished_ms: None,
            log_path: log_dir.join(format!("{id}.log")).display().to_string(),
            reusable: false,
            note: None,
        };
        self.write(&record)?;
        let (tx, rx) = watch::channel(None);
        let running = Arc::new(Running { rx });
        inflight.insert(key.clone(), (id.clone(), running.clone()));
        self.by_id.lock().unwrap_or_else(|p| p.into_inner()).insert(id.clone(), running);
        drop(inflight);
        self.used(&record, &req, Served::Started)?;
        let me = self.clone();
        let source = req.source.clone();
        tokio::spawn(async move {
            let done = me.run(record, argv, lane, source, probe).await;
            me.inflight.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
            me.by_id.lock().unwrap_or_else(|p| p.into_inner()).remove(&done.id);
            let _ = tx.send(Some(done));
        });
        Ok(Ticket { id, served: Served::Started })
    }

    /// Wait up to `max` for a run to finish; returns its record either way.
    pub async fn wait(&self, id: &str, max: Duration) -> Result<Record> {
        let running = self.by_id.lock().unwrap_or_else(|p| p.into_inner()).get(id).cloned();
        if let Some(r) = running {
            let mut rx = r.rx.clone();
            let got = tokio::time::timeout(max, async {
                loop {
                    if let Some(done) = rx.borrow().clone() {
                        return Some(done);
                    }
                    if rx.changed().await.is_err() {
                        return None;
                    }
                }
            })
            .await;
            if let Ok(Some(done)) = got {
                return Ok(done);
            }
        }
        self.record(id)?.with_context(|| format!("No verification run {id}"))
    }

    async fn run(&self, mut r: Record, argv: Vec<String>, lane: Lane, source: Source, probe: String) -> Record {
        let permit = self.lanes.acquire(lane, lanes::Group { project: r.project_id.clone(), tree: r.tree.clone() }).await;
        let checkout_lock = match &source {
            Source::Commit { .. } => {
                let lock = self.checkouts.lock().unwrap_or_else(|p| p.into_inner()).entry(r.project_id.clone()).or_default().clone();
                Some(lock.lock_owned().await)
            }
            Source::Worktree(_) => None,
        };
        r.state = "running".into();
        r.started_ms = Some(now_ms());
        let _ = self.write(&r);
        let outcome = self.execute(&r, &argv, lane, &source, &probe).await;
        drop(checkout_lock);
        drop(permit);
        r.finished_ms = Some(now_ms());
        match outcome {
            Ok((code, timed_out, unstable)) => {
                r.exit_code = code;
                r.state = if timed_out {
                    "timed_out"
                } else if code == Some(0) {
                    "passed"
                } else {
                    "failed"
                }
                .into();
                r.reusable = r.state == "passed" && unstable.is_none();
                if r.state == "passed" {
                    r.note = unstable;
                }
            }
            Err(e) => {
                r.state = "error".into();
                r.note = Some(format!("{e:#}"));
                let _ = append(Path::new(&r.log_path), &format!("\n[council] could not run: {e:#}\n"));
            }
        }
        let _ = self.write(&r);
        r
    }

    /// Prepare the folder, run the command with its output in the log, and
    /// check that the tree and toolchain still match the key. Returns (exit
    /// code, timed out, why the result can't be reused).
    async fn execute(&self, r: &Record, argv: &[String], lane: Lane, source: &Source, probe: &str) -> Result<(Option<i32>, bool, Option<String>)> {
        let base = match source {
            Source::Worktree(wt) => wt.clone(),
            Source::Commit { repo, sha } => {
                let (root, repo, sha, project) = (self.root.clone(), repo.clone(), sha.clone(), r.project_id.clone());
                tokio::task::spawn_blocking(move || prepare_checkout(&root, &project, &repo, &sha)).await??
            }
        };
        let cwd = base.join(&r.dir);
        if !cwd.is_dir() {
            bail!("No folder {:?} in the checkout", r.dir);
        }
        let log = std::fs::File::create(&r.log_path).with_context(|| format!("create {}", r.log_path))?;
        {
            use std::io::Write;
            let mut l = &log;
            writeln!(l, "$ {}\n[council] folder: {}  tree: {}  source: {}  lane: {}\n", r.command, if r.dir.is_empty() { "." } else { &r.dir }, r.tree, r.source, lane.as_str())?;
        }
        #[cfg(not(test))]
        let program = PathBuf::from(&argv[0]);
        #[cfg(test)]
        let program = self.bin.as_ref().map(|b| b.join(&argv[0])).unwrap_or_else(|| PathBuf::from(&argv[0]));
        let mut c = tokio::process::Command::new(program);
        c.args(&argv[1..])
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .kill_on_drop(true)
            .process_group(0);
        // Builds and tests are background work: the desktop and Council's window go first.
        crate::priority::lower(&mut c, crate::priority::verify_nice(lane == Lane::Heavy));
        for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"] {
            c.env_remove(k);
        }
        c.env("CARGO_TERM_COLOR", "never").env("NO_COLOR", "1");
        if argv[0] == "cargo" {
            // One build folder per project: dependencies built once serve every worktree and commit.
            c.env("CARGO_TARGET_DIR", self.root.join("target").join(&r.project_id));
        }
        let mut child = c.spawn().with_context(|| format!("could not start {}", argv[0]))?;
        let pid = child.id();
        let limit = if lane == Lane::Heavy { HEAVY_TIMEOUT } else { LIGHT_TIMEOUT };
        let (code, timed_out) = match tokio::time::timeout(limit, child.wait()).await {
            Ok(status) => (status?.code(), false),
            Err(_) => {
                if let Some(pid) = pid {
                    // SAFETY: plain syscall on the process group this run created.
                    unsafe {
                        libc::killpg(pid as libc::pid_t, libc::SIGKILL);
                    }
                }
                let _ = child.wait().await;
                (None, true)
            }
        };
        let unstable = {
            let (source, tree, argv, cwd, probe) = (source.clone(), r.tree.clone(), argv.to_vec(), cwd.clone(), probe.to_string());
            tokio::task::spawn_blocking(move || {
                if let Source::Worktree(wt) = &source {
                    if worktree_tree(wt).map(|t| t != tree).unwrap_or(true) {
                        return Some("Files changed while it ran, so this result isn't reused".to_string());
                    }
                }
                // The compiler that ran must be the one the key names (directory overrides, toolchain files).
                (toolchain(&argv, &cwd) != probe).then(|| "The toolchain in the checkout differs from the one this result was keyed by, so it isn't reused".to_string())
            })
            .await
            .unwrap_or_else(|_| Some("Could not recheck the tree".into()))
        };
        let end = match (timed_out, code) {
            (true, _) => format!("\n[council] stopped after {} minutes\n", limit.as_secs() / 60),
            (false, Some(c)) => format!("\n[council] exit code {c}\n"),
            (false, None) => "\n[council] ended by a signal\n".into(),
        };
        let _ = append(Path::new(&r.log_path), &end);
        Ok((code, timed_out, unstable))
    }

    /// Queued and running runs, all projects (the lanes are shared).
    pub fn active(&self) -> Result<Vec<Record>> {
        let db = self.db();
        let mut q = db.prepare(&format!("SELECT {COLUMNS} FROM runs WHERE state IN ('queued','running') ORDER BY queued_ms"))?;
        let rows = q.query_map([], row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn recent(&self, project: &str, limit: usize) -> Result<Vec<Record>> {
        let db = self.db();
        let mut q = db.prepare(&format!("SELECT {COLUMNS} FROM runs WHERE project_id=?1 ORDER BY queued_ms DESC LIMIT ?2"))?;
        let rows = q.query_map(params![project, limit as i64], row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// A finished run, for tests of what Council makes of it. "killed" is one that failed without an exit code.
    #[cfg(test)]
    pub fn note_run(&self, thread: &str, sha: &str, command: &str, state: &str) {
        let (dir, command) = command.strip_prefix("cd ").and_then(|c| c.split_once(" && ")).unwrap_or(("", command));
        let (state, code) = match state { "passed" => (state, Some(0)), "failed" => (state, Some(101)), "killed" => ("failed", None), _ => match state.strip_prefix("failed ") { Some(code) => ("failed", code.parse().ok()), None => (state, None) } };
        self.db().execute("INSERT INTO runs(id,key,project_id,thread_id,command,dir,tree,source,lane,state,exit_code,queued_ms,log_path,reusable) VALUES(?1,?1,'p',?2,?3,?7,'-','commit '||?4,'light',?5,?8,?6,'',0)",
            params![uuid::Uuid::new_v4().to_string(), thread, command, sha, state, now_ms(), dir, code]).unwrap();
    }

    /// The finished runs one session itself started on a commit, oldest first. One on another commit
    /// with the same files, or on files in a worktree, isn't among them.
    pub fn runs_of(&self, thread: &str, sha: &str) -> Result<Vec<Record>> {
        let db = self.db();
        let mut q = db.prepare(&format!("SELECT {COLUMNS} FROM runs WHERE thread_id=?1 AND source='commit '||?2 AND state NOT IN ('queued','running') ORDER BY queued_ms, rowid"))?;
        let rows = q.query_map(params![thread, sha], row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Totals for a project since `since_ms`: what ran, what was reused or joined, and the time saved.
    pub fn stats(&self, project: &str, since_ms: i64) -> Result<serde_json::Value> {
        let db = self.db();
        let (runs, run_ms, wait_ms, max_wait_ms): (i64, i64, i64, i64) = db.query_row(
            "SELECT COUNT(*), COALESCE(SUM(finished_ms-started_ms),0), COALESCE(SUM(started_ms-queued_ms),0), COALESCE(MAX(started_ms-queued_ms),0)
             FROM runs WHERE project_id=?1 AND queued_ms>=?2 AND started_ms IS NOT NULL",
            params![project, since_ms],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let mut by_state = serde_json::Map::new();
        {
            let mut q = db.prepare("SELECT state, COUNT(*) FROM runs WHERE project_id=?1 AND queued_ms>=?2 GROUP BY state")?;
            for r in q.query_map(params![project, since_ms], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
                let (s, n) = r?;
                by_state.insert(s, n.into());
            }
        }
        let (reused, joined, saved_ms): (i64, i64, i64) = db.query_row(
            "SELECT COALESCE(SUM(served='reused'),0), COALESCE(SUM(served='joined'),0), COALESCE(SUM(saved_ms),0) FROM uses WHERE project_id=?1 AND at_ms>=?2",
            params![project, since_ms],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        Ok(serde_json::json!({
            "runs_started": runs, "run_ms": run_ms, "by_state": by_state,
            "queue_wait_ms": wait_ms, "max_queue_wait_ms": max_wait_ms,
            "reused": reused, "joined": joined, "saved_ms": saved_ms,
        }))
    }

    pub fn lanes(&self) -> serde_json::Value {
        let lane = |l: Lane| {
            let (running, waiting) = self.lanes.load(l);
            serde_json::json!({"slots": self.lanes.cap(l), "running": running, "waiting": waiting})
        };
        serde_json::json!({"heavy": lane(Lane::Heavy), "light": lane(Lane::Light)})
    }
}

fn append(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::OpenOptions::new().append(true).create(true).open(path)?.write_all(text.as_bytes())
}

/// Council's own checkout of a project's repository, at `sha`, with every
/// untracked file removed except installed packages (node_modules), which are
/// borrowed from the project's folder when the checkout has none.
fn prepare_checkout(root: &Path, project: &str, repo: &Path, sha: &str) -> Result<PathBuf> {
    let dir = root.join("checkouts").join(project);
    let usable = dir.join(".git").exists() && git(&dir, &["rev-parse", "--is-inside-work-tree"], None).is_ok();
    if !usable {
        if dir.exists() {
            std::fs::remove_dir_all(&dir).with_context(|| format!("remove {}", dir.display()))?;
        }
        let _ = git(repo, &["worktree", "prune"], None);
        std::fs::create_dir_all(dir.parent().unwrap())?;
        git(repo, &["worktree", "add", "--detach", "--force", &dir.display().to_string(), sha], None)?;
    } else {
        git(&dir, &["checkout", "--detach", "--force", "-q", sha], None)?;
    }
    git(&dir, &["clean", "-ffdxq", "-e", "node_modules"], None)?;
    // Borrow installed packages from the project's own folder, where present.
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let theirs = repo.join(&rel).join("node_modules");
        let ours = dir.join(&rel).join("node_modules");
        if dir.join(&rel).join("package.json").is_file() && theirs.is_dir() && !ours.exists() {
            std::os::unix::fs::symlink(&theirs, &ours).with_context(|| format!("link {}", ours.display()))?;
        }
        if rel.components().count() < 2 {
            if let Ok(entries) = std::fs::read_dir(dir.join(&rel)) {
                for e in entries.flatten() {
                    let name = e.file_name();
                    let n = name.to_string_lossy();
                    if e.file_type().map(|t| t.is_dir()).unwrap_or(false) && !n.starts_with('.') && n != "node_modules" && n != "target" {
                        stack.push(rel.join(&*n));
                    }
                }
            }
        }
    }
    Ok(dir)
}
