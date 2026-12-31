//! Backups of Council's own data to a private GitHub repo the user picks (Settings → GitHub and backup).
//!
//! What goes in: one moment of the database (chats, projects, threads, decisions, Knowledge…) in files GitHub
//! accepts, without the workers' raw output (see `archive`), settings.toml with the shared tools' environment values blanked (they can
//! hold API keys), and each project's files, visuals and artifacts. What never goes in: the CLIs'
//! sign-in folders, chat-seat folders, worktrees and the app itself. Files over 95 MB are skipped
//! (GitHub refuses them) and listed, and so are folders that only hold what a build made.
//!
//! Council keeps a local clone (data/backup/repo), mirrors the data into it, commits and pushes with
//! the `gh` sign-in (the same credential helper as worker branches). It refuses to push to a repo that
//! isn't private. Each backup is a commit, so any earlier one can be restored.
//!
//! Restore checks a backup out into data/restore-pending and restarts Council; at start-up, before
//! the database opens, the current data moves to data/before-restore-<time> and the backup takes its
//! place. Blanked environment values are filled back in from the current settings.
//!
//! A backup from another computer that holds much less than this one is never taken over it, or put after
//! it, without the user choosing (`SyncConflict`).
//!
//! What Council may do without asking (`auto_approve`, `github_confirm_writes`) is decided on each
//! computer: backups carry the defaults instead of the choice made here, and a restore or sync never
//! changes it, whatever the backup says.

mod archive;

use archive::Contents;
use crate::paths::Paths;
use crate::settings::Settings;
use crate::state::AppState;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const MAX_FILE: u64 = 95 * 1024 * 1024;
/// A folder in a project's files larger than this is left out: in practice the output of a test run.
const MAX_FOLDER: u64 = 200 * 1024 * 1024;
/// All project files in one backup, largest left out first. GitHub refuses an upload over 2 GB.
const MAX_FILES: u64 = 1536 * 1024 * 1024;
/// A first upload can be a few GB over a home connection.
const TRANSFER: Duration = Duration::from_secs(3 * 3600);
/// Project sub-folders that are the user's data (worktrees, scratch and launchers are not).
const PROJECT_PARTS: &[&str] = &["files", "visuals", "artifacts"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BackupState {
    pub last_at: Option<i64>,
    pub last_commit: Option<String>,
    pub last_error: Option<String>,
    /// Files and folders left out, with the reason.
    pub skipped: Vec<String>,
    /// Their places in a backup, so that a restore leaves them where they are.
    #[serde(default)]
    pub left_out: Vec<String>,
    pub files: usize,
    pub bytes: u64,
    /// Set at start-up when a restore was applied.
    pub restored_from: Option<String>,
    /// When the try that is under way began. Still set when Council starts: that try was cut off.
    #[serde(default)]
    pub started_at: Option<i64>,
    #[serde(skip)]
    pub running: bool,
    // ---- sync between computers ----
    /// The backup this computer's data is based on (last pushed or pulled).
    #[serde(default)]
    pub base: Option<String>,
    /// Changed here since `base`.
    #[serde(default)]
    pub dirty: bool,
    /// Another computer saved newer data while this one has changes of its own (or, the first time,
    /// the repo already has data): the user picks which to keep.
    #[serde(default)]
    pub conflict: Option<SyncConflict>,
    /// Set at start-up when newer data from another computer was pulled in.
    #[serde(default)]
    pub pulled: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SyncConflict {
    pub commit: String,
    /// "Sync from laptop 2026-12-18 21:04 UTC"
    pub message: String,
    /// True when this computer has never synced and the repo already has data.
    pub first: bool,
    /// What that backup holds and what this computer holds, where it could be told.
    #[serde(default)]
    pub there: Option<Contents>,
    #[serde(default)]
    pub here: Option<Contents>,
    /// Taking the backup would replace this computer's data with much less.
    #[serde(default)]
    pub much_less: bool,
}

impl SyncConflict {
    fn new(commit: String, message: String, first: bool, there: Option<Contents>, here: Option<Contents>) -> Self {
        let much_less = matches!((&there, &here), (Some(t), Some(h)) if t.much_less_than(h));
        Self { commit, message, first, there, here, much_less }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupEntry {
    pub commit: String,
    pub at: i64,
    pub message: String,
    /// Holds much less than an earlier backup in the list.
    pub much_less: bool,
}

fn dir(p: &Paths) -> PathBuf {
    p.data.join("backup")
}
fn repo_dir(p: &Paths) -> PathBuf {
    dir(p).join("repo")
}
fn state_file(p: &Paths) -> PathBuf {
    dir(p).join("state.json")
}
fn scan_file(p: &Paths) -> PathBuf {
    dir(p).join("log-lines.json")
}
fn pending_dir(p: &Paths) -> PathBuf {
    p.data.join("restore-pending")
}

pub fn load_state(p: &Paths) -> BackupState {
    fs::read_to_string(state_file(p)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}
fn save_state(p: &Paths, s: &BackupState) {
    let _ = crate::paths::private_dir(&dir(p));
    let _ = fs::write(state_file(p), serde_json::to_string_pretty(s).unwrap_or_default());
}

fn running() -> &'static tokio::sync::Mutex<()> {
    static M: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    M.get_or_init(|| tokio::sync::Mutex::new(()))
}
pub fn is_running() -> bool {
    running().try_lock().is_err()
}

/// What to tell the user when Council's data isn't being backed up as they asked, else None.
pub fn problem(s: &BackupState, set: &Settings, running: bool, now: i64) -> Option<String> {
    const HOUR: i64 = 3_600_000;
    if set.backup_repo.trim().is_empty() || (set.backup_hours == 0 && !set.sync) || s.conflict.is_some() {
        return None;
    }
    let stuck = s.started_at.is_some_and(|t| now - t > 4 * HOUR);
    if running && !stuck {
        return None;
    }
    let why = match (&s.last_error, s.started_at) {
        (_, Some(_)) if running => "The backup under way has taken over 4 hours. Restart Council to try again.".to_string(),
        (Some(e), _) => format!("The last try failed: {e}"),
        (None, Some(_)) => "The last try was cut off before it finished.".into(),
        (None, None) => return None,
    };
    match s.last_at {
        None => Some(format!("Council's data has never been backed up from this computer. {why}")),
        Some(t) if now - t > (3 * set.backup_hours as i64 * HOUR).max(48 * HOUR) => {
            Some(format!("Council's data was last backed up {} days ago. {why}", (now - t) / (24 * HOUR)))
        }
        Some(_) => None,
    }
}

fn helper(st: &AppState) -> Result<String> {
    let gh = crate::github::gh_program(st)?;
    Ok(format!("credential.helper=!{} auth git-credential", gh.display()))
}

/// Run git in `cwd`. `auth` adds the gh credential helper (for fetch, push and lazy blob fetches).
async fn git(st: &AppState, cwd: &Path, args: &[&str], auth: bool) -> Result<String> {
    let mut c = tokio::process::Command::new("git");
    c.arg("-C").arg(cwd);
    if auth {
        c.args(["-c", "credential.helper=", "-c", &helper(st)?]);
    }
    c.args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let limit = if auth || args.first() == Some(&"add") { TRANSFER } else { Duration::from_secs(900) };
    let out = tokio::time::timeout(limit, c.output()).await.context("git took too long")??;
    if !out.status.success() {
        bail!("git {}: {}", args.first().copied().unwrap_or(""), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn url(repo: &str) -> String {
    format!("https://github.com/{repo}.git")
}

/// The repo must exist and be private.
async fn check_private(st: &AppState, repo: &str) -> Result<()> {
    crate::github::check_repo(repo)?;
    let v = crate::github::gh(st, &["api".into(), format!("repos/{repo}"), "-q".into(), ".private".into()])
        .await
        .with_context(|| format!("Can't reach {repo} on GitHub (does it exist, and is `gh` signed in?)"))?;
    if v.trim() != "true" {
        bail!("{repo} is public. Council only backs up to a private repository.");
    }
    Ok(())
}

/// Create a private repo for backups; returns owner/name.
pub async fn create_repo(st: &AppState, name: &str) -> Result<String> {
    let name = name.trim();
    let ok = !name.is_empty() && name.split('/').count() <= 2 && name.split('/').all(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)));
    if !ok {
        bail!("Name the repository like council-backup or owner/council-backup");
    }
    crate::github::gh(st, &["repo".into(), "create".into(), name.into(), "--private".into(), "--description".into(), "Council backup (private)".into()]).await?;
    let full = crate::github::gh(st, &["repo".into(), "view".into(), name.into(), "--json".into(), "nameWithOwner".into(), "-q".into(), ".nameWithOwner".into()]).await?;
    Ok(full.trim().to_string())
}

/// A local clone of the backup repo, pointed at `repo`, with origin/main fetched when it exists.
async fn ensure_clone(st: &AppState, repo: &str) -> Result<PathBuf> {
    let d = repo_dir(&st.paths);
    if !d.join(".git").exists() {
        let _ = fs::remove_dir_all(&d);
        crate::paths::private_dir(&d)?;
        git(st, &d, &["init", "-q", "-b", "main"], false).await?;
        git(st, &d, &["remote", "add", "origin", &url(repo)], false).await?;
        // Fetch history but not every file's contents; those come when a restore needs them.
        git(st, &d, &["config", "remote.origin.promisor", "true"], false).await?;
        git(st, &d, &["config", "remote.origin.partialclonefilter", "blob:none"], false).await?;
    } else {
        git(st, &d, &["remote", "set-url", "origin", &url(repo)], false).await?;
    }
    // Pack what earlier backups left behind now and then, or each one's copies would pile up.
    git(st, &d, &["config", "gc.auto", "400"], false).await?;
    git(st, &d, &["config", "gc.autoDetach", "false"], false).await?;
    // Files go in and come out byte for byte, whatever .gitattributes a project's files hold.
    fs::create_dir_all(d.join(".git/info"))?;
    fs::write(d.join(".git/info/attributes"), "* -text -filter -ident -working-tree-encoding\n")?;
    // Look first: an empty repo has no main yet, which is fine; not reaching GitHub isn't.
    if !git(st, &d, &["ls-remote", "origin", "refs/heads/main"], true).await?.trim().is_empty() {
        git(st, &d, &["fetch", "-q", "--filter=blob:none", "origin", "main"], true).await?;
    }
    Ok(d)
}

async fn has_ref(st: &AppState, d: &Path, r: &str) -> bool {
    git(st, d, &["rev-parse", "-q", "--verify", r], false).await.is_ok()
}

/// Settings as backed up: shared tools' environment values blanked, approval choices left at the
/// defaults (they belong to this computer, see `keep_local`).
fn redacted_settings(s: &Settings) -> Settings {
    let mut s = s.clone();
    let defaults = Settings::default();
    s.auto_approve = defaults.auto_approve;
    s.github_confirm_writes = defaults.github_confirm_writes;
    for m in &mut s.mcp_servers {
        for v in m.env.values_mut() {
            v.clear();
        }
    }
    s
}

/// Folders that hold only what a build or a tool made, and can make again. (`.git`: git won't store
/// another repository's own files.)
fn made_by_a_tool(d: &Path) -> bool {
    matches!(d.file_name().and_then(|n| n.to_str()), Some(".git" | "node_modules" | "__pycache__" | ".godot" | ".nuget" | ".venv")) || d.join("CACHEDIR.TAG").is_file()
}

/// Copies files into the clone.
#[derive(Default)]
struct Mirror {
    kept: HashSet<PathBuf>,
    skipped: Vec<String>,
    left_out: Vec<String>,
    files: usize,
    bytes: u64,
}

/// A file or folder directly in one of the backed-up folders.
struct Entry {
    from: PathBuf,
    to: PathBuf,
    rel: String,
    folder: bool,
    size: u64,
}

impl Mirror {
    fn skip(&mut self, rel: &str, why: &str) {
        self.skipped.push(format!("{rel} ({why})"));
        self.left_out.push(rel.into());
    }

    /// Why `e` isn't backed up, if it isn't. Links are left out without a word.
    fn refused(e: &fs::DirEntry) -> Result<Option<String>> {
        let ft = e.file_type()?;
        Ok(if ft.is_dir() {
            made_by_a_tool(&e.path()).then(|| "made by a tool".into())
        } else if !ft.is_file() {
            // Opening a pipe would wait for a writer that never comes.
            Some("not an ordinary file".into())
        } else {
            Some(e.metadata()?.len()).filter(|n| *n > MAX_FILE).map(|n| format!("{} MB", n / 1_048_576))
        })
    }

    /// Bytes a folder would add.
    fn size(d: &Path) -> Result<u64> {
        let mut n = 0;
        for e in fs::read_dir(d)?.flatten() {
            if Self::refused(&e)?.is_none() {
                n += if e.file_type()?.is_dir() { Self::size(&e.path())? } else { e.metadata()?.len() };
            }
        }
        Ok(n)
    }

    /// What is directly in `src`, less what is never backed up.
    fn entries(&mut self, src: &Path, dst: &Path, rel: &str) -> Result<Vec<Entry>> {
        let mut out = vec![];
        for e in fs::read_dir(src).into_iter().flatten().flatten() {
            let ft = e.file_type()?;
            if ft.is_symlink() {
                continue;
            }
            let rel = format!("{rel}/{}", e.file_name().to_string_lossy());
            if let Some(why) = Self::refused(&e)? {
                self.skip(&rel, &why);
                continue;
            }
            let size = if ft.is_dir() { Self::size(&e.path())? } else { e.metadata()?.len() };
            out.push(Entry { from: e.path(), to: dst.join(e.file_name()), rel, folder: ft.is_dir(), size });
        }
        Ok(out)
    }

    /// Copy what fits: no folder over `folder` bytes, `all` bytes together.
    fn copy_all(&mut self, mut entries: Vec<Entry>, folder: u64, all: u64) -> Result<()> {
        entries.sort_by(|a, b| (a.size, &a.rel).cmp(&(b.size, &b.rel)));
        let mut total = 0;
        for e in entries {
            total += e.size;
            if (e.folder && e.size > folder) || total > all {
                self.skip(&e.rel, &format!("{} MB", e.size / 1_048_576));
            } else {
                self.copy(&e.from, &e.to, &e.rel, e.folder)?;
            }
        }
        Ok(())
    }

    /// Copy new or changed files.
    fn copy(&mut self, from: &Path, to: &Path, rel: &str, folder: bool) -> Result<()> {
        if folder {
            for e in fs::read_dir(from)?.flatten() {
                let ft = e.file_type()?;
                let rel = format!("{rel}/{}", e.file_name().to_string_lossy());
                match Self::refused(&e)? {
                    _ if ft.is_symlink() => {}
                    Some(why) => self.skip(&rel, &why),
                    None => self.copy(&e.path(), &to.join(e.file_name()), &rel, ft.is_dir())?,
                }
            }
            return Ok(());
        }
        let meta = fs::metadata(from)?;
        let same = fs::metadata(to).ok().map(|m| m.len() == meta.len() && m.modified().ok() >= meta.modified().ok()).unwrap_or(false);
        if !same {
            fs::create_dir_all(to.parent().context("no folder")?)?;
            fs::copy(from, to)?;
        }
        self.kept.insert(rel.into());
        self.files += 1;
        self.bytes += meta.len();
        Ok(())
    }
}

/// Delete files in the clone that are no longer in the data (anything not in `kept`, outside .git).
fn prune(root: &Path, d: &Path, kept: &HashSet<PathBuf>) -> Result<()> {
    for e in fs::read_dir(d)?.flatten() {
        let p = e.path();
        let rel = p.strip_prefix(root).unwrap_or(&p).to_path_buf();
        if rel == Path::new(".git") {
            continue;
        }
        if e.file_type()?.is_dir() {
            prune(root, &p, kept)?;
            if fs::read_dir(&p).map(|mut r| r.next().is_none()).unwrap_or(false) {
                let _ = fs::remove_dir(&p);
            }
        } else if !kept.contains(&rel) {
            fs::remove_file(&p)?;
        }
    }
    Ok(())
}

const README: &str = "# Council backup\n\nMade by Council (Settings → GitHub and backup). Restore from Council: Settings → GitHub and backup → Restore.\n\n* `db/`: the database (chats, projects, threads, decisions, Knowledge), in parts Council puts back together. The raw output of workers' tools stays on the computer.\n* `settings.toml`: settings, with shared tools' environment values left blank and approval choices left at the defaults.\n* `data/`: each project's files, visuals and artifacts.\n\nKeep this repository private.\n";

/// Write the data into the clone. Returns (files, bytes, skipped).
fn export(st: &AppState, d: &Path) -> Result<Exported> {
    let mut m = Mirror::default();
    let include_media = st.settings().backup_media;

    // Go through the workers' raw output a little at a time, so that Council can go on meanwhile.
    let mut scan = archive::LogScan::load(&scan_file(&st.paths));
    while scan.step(&st.store.conn(), 500)? {
        std::thread::sleep(Duration::from_millis(1));
    }
    let changes = st.store.change_count();
    let (contents, db_bytes) = archive::write(&st.store.conn(), &mut scan, &device_name(&st.settings()), d, &mut m.kept)?;
    let _ = crate::paths::private_dir(&dir(&st.paths));
    scan.save(&scan_file(&st.paths));

    fs::write(d.join("settings.toml"), toml::to_string_pretty(&redacted_settings(&st.settings()))?)?;
    m.kept.insert("settings.toml".into());
    fs::write(d.join("README.md"), README)?;
    m.kept.insert("README.md".into());

    let mut entries = m.entries(&st.paths.data.join("artifacts"), &d.join("data/artifacts"), "data/artifacts")?;
    for e in fs::read_dir(st.paths.projects()).into_iter().flatten().flatten() {
        let id = e.file_name().to_string_lossy().into_owned();
        for part in PROJECT_PARTS {
            if *part == "visuals" && !include_media {
                continue;
            }
            entries.extend(m.entries(&e.path().join(part), &d.join("data/projects").join(&id).join(part), &format!("data/projects/{id}/{part}"))?);
        }
    }
    m.copy_all(entries, MAX_FOLDER, MAX_FILES)?;
    prune(d, d, &m.kept)?;
    Ok(Exported { files: m.files + 2, bytes: m.bytes + db_bytes, skipped: m.skipped, left_out: m.left_out, contents, changes })
}

struct Exported {
    files: usize,
    bytes: u64,
    skipped: Vec<String>,
    left_out: Vec<String>,
    contents: Contents,
    /// `Store::change_count` when the database was read.
    changes: u64,
}

/// Back up now. Returns the new state (with an error message rather than Err for backup failures).
pub async fn backup_now(st: &AppState) -> BackupState {
    let Ok(_g) = running().try_lock() else {
        let mut s = load_state(&st.paths);
        s.running = true;
        return s;
    };
    let mut s = load_state(&st.paths);
    s.started_at = Some(crate::store::now_ms());
    save_state(&st.paths, &s);
    emit(st);
    // (State is re-read afterwards: the backup itself may record a sync conflict.)
    let result = run_backup(st).await;
    let mut s = load_state(&st.paths);
    s.started_at = None;
    match result {
        Ok((commit, Exported { files, bytes, skipped, left_out, changes, .. })) => {
            s.last_at = Some(crate::store::now_ms());
            if commit.is_some() {
                s.last_commit = commit.clone();
            }
            // What's on GitHub now matches this computer.
            if let Some(c) = commit.or_else(|| s.base.clone().or(s.last_commit.clone())) {
                s.base = Some(c);
            }
            // An upload can take a while: what changed meanwhile isn't in it.
            s.dirty = st.store.change_count() != changes;
            s.conflict = None;
            s.last_error = None;
            (s.files, s.bytes, s.skipped, s.left_out) = (files, bytes, skipped, left_out);
        }
        Err(e) => s.last_error = Some(format!("{e:#}")),
    }
    save_state(&st.paths, &s);
    drop(_g);
    emit(st);
    s
}

/// What backup `commit` holds; None when that can't be told.
async fn contents_of(st: &AppState, d: &Path, commit: &str) -> Option<Contents> {
    let tmp = tempfile::tempdir_in(dir(&st.paths)).ok()?;
    let wt = format!("--work-tree={}", tmp.path().display());
    for f in ["db/manifest.json", "council.db"] {
        if git(st, d, &[&wt, "restore", "--source", commit, "--worktree", "--", &format!(":/{f}")], true).await.is_ok() {
            return Contents::of_backup(tmp.path()).ok();
        }
    }
    None
}

async fn run_backup(st: &AppState) -> Result<(Option<String>, Exported)> {
    let repo = st.settings().backup_repo.trim().to_string();
    if repo.is_empty() {
        bail!("Pick a private GitHub repository first");
    }
    check_private(st, &repo).await?;
    let d = ensure_clone(st, &repo).await?;
    let remote = if has_ref(st, &d, "refs/remotes/origin/main").await { Some(git(st, &d, &["rev-parse", "origin/main"], false).await?.trim().to_string()) } else { None };
    // Never bury another computer's newer data under this one's while syncing, or a fuller backup under
    // a much smaller one at any time.
    let state = load_state(&st.paths);
    if let Some(r) = remote.as_ref().filter(|r| state.base.as_ref() != Some(*r)) {
        let there = contents_of(st, &d, r).await;
        let here = Contents::of(&st.store.conn())?;
        let nothing_there = there.as_ref().is_some_and(|t| t.is_empty());
        let less_here = there.as_ref().is_some_and(|t| here.much_less_than(t));
        if !nothing_there && (st.settings().sync || less_here) {
            let message = git(st, &d, &["log", "-1", "--format=%s", r], false).await.unwrap_or_default().trim().to_string();
            let mut s = load_state(&st.paths);
            s.conflict = Some(SyncConflict::new(r.clone(), message, s.base.is_none(), there, Some(here)));
            save_state(&st.paths, &s);
            bail!("Another computer saved the newest backup. Choose which data to keep (Settings → GitHub and backup).");
        }
    }
    // Build on whatever is on GitHub.
    if remote.is_some() {
        git(st, &d, &["reset", "-q", "--soft", "origin/main"], false).await?;
    }
    let dd = d.clone();
    let out = {
        let st2: &AppState = st;
        // Copying is blocking work; it's bounded by the data size and runs once per backup.
        tokio::task::block_in_place(|| export(st2, &dd))?
    };
    // Everything, also what a project's own .gitignore would leave out.
    git(st, &d, &["add", "-A", "-f"], false).await?;
    let changed = git(st, &d, &["diff", "--cached", "--quiet"], false).await.is_err() || !has_ref(st, &d, "HEAD").await;
    if !changed {
        return Ok((None, out));
    }
    let when = chrono_like(crate::store::now_ms());
    let device = device_name(&st.settings());
    git(st, &d, &["-c", &format!("user.name=Council on {device}"), "-c", "user.email=council-backup@localhost", "commit", "-q", "-m", &format!("Backup from {device}, {when} ({})", out.contents), "-m", &format!("Council-Entries: {}", out.contents.entries)], false).await?;
    git(st, &d, &["push", "-q", "origin", "HEAD:refs/heads/main"], true).await?;
    let sha = git(st, &d, &["rev-parse", "HEAD"], false).await?.trim().to_string();
    let _ = git(st, &d, &["gc", "-q", "--auto", "--prune=now"], false).await;
    Ok((Some(sha), out))
}

/// "2026-12-18 14:05 UTC" without pulling in a date crate.
pub(crate) fn chrono_like(ms: i64) -> String {
    let secs = ms / 1000;
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", tod / 3600, tod % 3600 / 60)
}

fn emit(st: &AppState) {
    crate::chats::emit_raw(st, "backup-changed", serde_json::json!({}));
}

/// The backups on GitHub, newest first.
pub async fn list(st: &AppState) -> Result<Vec<BackupEntry>> {
    let repo = st.settings().backup_repo.trim().to_string();
    if repo.is_empty() {
        bail!("Pick the backup repository first");
    }
    check_private(st, &repo).await?;
    let d = ensure_clone(st, &repo).await?;
    if !has_ref(st, &d, "refs/remotes/origin/main").await {
        return Ok(vec![]);
    }
    let out = git(st, &d, &["log", "-n", "200", "--format=%H%x09%ct%x09%(trailers:key=Council-Entries,valueonly,separator=%x2C)%x09%s", "origin/main"], false).await?;
    Ok(entries(&out))
}

fn entries(log: &str) -> Vec<BackupEntry> {
    let rows: Vec<_> = log
        .lines()
        .filter_map(|l| {
            let mut p = l.splitn(4, '\t');
            Some((p.next()?, p.next()?.parse::<i64>().ok()?, p.next()?.parse::<i64>().ok(), p.next().unwrap_or("")))
        })
        .collect();
    let with = |entries| Contents { entries, ..Default::default() };
    rows.iter()
        .enumerate()
        .map(|(i, (commit, at, n, message))| {
            let fuller = rows[i + 1..].iter().filter_map(|r| r.2).max();
            // Backups made before the count was kept say nothing about it.
            let much_less = fuller.is_some_and(|m| with(n.unwrap_or(m)).much_less_than(&with(m)));
            BackupEntry { commit: commit.to_string(), at: at * 1000, message: message.to_string(), much_less }
        })
        .collect()
}

/// Check a backup out into restore-pending; the caller restarts Council to apply it.
pub async fn prepare_restore(st: &AppState, commit: &str) -> Result<()> {
    if !(7..=40).contains(&commit.len()) || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("Not a backup id");
    }
    let repo = st.settings().backup_repo.trim().to_string();
    check_private(st, &repo).await?;
    let d = ensure_clone(st, &repo).await?;
    let tmp = st.paths.data.join("restore-pending.tmp");
    let _ = fs::remove_dir_all(&tmp);
    crate::paths::private_dir(&tmp)?;
    let wt = format!("--work-tree={}", tmp.display());
    // Writes the backup's files into tmp only (not the clone's own index or folder).
    git(st, &d, &[&wt, "restore", "--source", commit, "--worktree", "--", ":/"], true).await?;
    let whole = tokio::task::block_in_place(|| archive::assemble(&tmp));
    if whole.is_err() || !tmp.join("council.db").exists() {
        let _ = fs::remove_dir_all(&tmp);
        whole?;
        bail!("That backup has no database in it");
    }
    let pending = pending_dir(&st.paths);
    let _ = fs::remove_dir_all(&pending);
    fs::rename(&tmp, &pending)?;
    fs::write(pending.join(".from"), commit)?;
    Ok(())
}

fn move_if_exists(from: &Path, to: &Path) -> Result<()> {
    if from.exists() {
        if let Some(p) = to.parent() {
            fs::create_dir_all(p)?;
        }
        fs::rename(from, to)?;
    }
    Ok(())
}

/// Settings at start-up, after bringing in a pending restore or newer synced data. Approval choices
/// made on this computer come through unchanged (see `keep_local`), and so do they when another value
/// in the file can't be read (see `Settings::load_lenient`).
pub fn startup_settings(paths: &Paths) -> Settings {
    let load = || {
        Settings::load_lenient(&paths.settings_file()).map(|(s, dropped)| {
            if !dropped.is_empty() {
                eprintln!("council: settings values unreadable, using their defaults: {}", dropped.join(", "));
            }
            s
        })
    };
    let settings = load().unwrap_or_else(|e| {
        eprintln!("council: settings unreadable ({e}); using defaults");
        Settings::default()
    });
    match apply_pending(paths) {
        Ok(Some(kept)) => eprintln!("council: restored a backup; the previous data is in {}", kept.display()),
        Ok(None) => {
            // Bring in newer data from the other computer, if syncing.
            if let Err(e) = sync_on_start(paths, &settings) {
                eprintln!("council: sync at start-up skipped ({e:#})");
            }
        }
        Err(e) => eprintln!("council: could not apply the pending restore ({e:#}); starting with the current data"),
    }
    // A restore or sync may have brought in settings.
    load().unwrap_or(settings)
}

/// At start-up, before the database opens: swap a pending restore in. The data it replaces is kept.
pub fn apply_pending(paths: &Paths) -> Result<Option<PathBuf>> {
    let pending = pending_dir(paths);
    if !pending.join("council.db").exists() {
        return Ok(None);
    }
    // A sync pull replaces data that is already on GitHub (unchanged since its last sync), so only the
    // latest copy is kept; a restore the user chose keeps each previous state.
    let is_sync = pending.join(".sync").exists();
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let keep = if is_sync { paths.data.join("before-sync") } else { paths.data.join(format!("before-restore-{}", chrono_like(stamp as i64 * 1000).replace([' ', ':'], "-"))) };
    if is_sync && keep.exists() {
        // The workers' raw output isn't in any backup, so a copy that has it stays.
        if keep.join(".only-copy").exists() {
            fs::rename(&keep, paths.data.join(format!("before-sync-with-logs-{stamp}")))?;
        } else {
            fs::remove_dir_all(&keep)?;
        }
    }
    let _ = fs::remove_file(scan_file(paths));
    fs::create_dir_all(&keep)?;
    let size = |p: PathBuf| fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    if size(paths.db()) > size(pending.join("council.db")) + MAX_FILE {
        fs::write(keep.join(".only-copy"), "This database has workers' raw output that no backup has.\n")?;
    }
    // Current data aside.
    for f in ["council.db", "council.db-wal", "council.db-shm"] {
        move_if_exists(&paths.data.join(f), &keep.join(f))?;
    }
    // Defaults when there are none yet (a new computer); None when the file here can't be read.
    let old_settings = Settings::load(&paths.settings_file()).ok();
    if paths.settings_file().exists() {
        fs::copy(paths.settings_file(), keep.join("settings.toml"))?;
    }
    move_if_exists(&paths.data.join("artifacts"), &keep.join("artifacts"))?;
    for e in fs::read_dir(paths.projects()).into_iter().flatten().flatten() {
        for part in PROJECT_PARTS {
            move_if_exists(&e.path().join(part), &keep.join("projects").join(e.file_name()).join(part))?;
        }
    }
    // Backup in.
    fs::rename(pending.join("council.db"), paths.db())?;
    // With settings here that can't be read, this computer's own choices are unknown: leave the file
    // alone rather than replace them with defaults.
    // A backup from a newer or older Council may hold a value this one can't read: the rest still
    // comes in.
    if let (Ok((mut s, _)), Some(old_settings)) = (Settings::load_lenient(&pending.join("settings.toml")), old_settings) {
        // Fill blanked environment values back in from this computer's settings.
        for m in &mut s.mcp_servers {
            if let Some(old) = old_settings.mcp_servers.iter().find(|o| o.name == m.name) {
                for (k, v) in m.env.iter_mut() {
                    if v.is_empty() {
                        if let Some(ov) = old.env.get(k) {
                            *v = ov.clone();
                        }
                    }
                }
            }
        }
        keep_local(&mut s, &old_settings);
        s.save(&paths.settings_file())?;
    }
    move_if_exists(&pending.join("data/artifacts"), &paths.data.join("artifacts"))?;
    for e in fs::read_dir(pending.join("data/projects")).into_iter().flatten().flatten() {
        for part in PROJECT_PARTS {
            move_if_exists(&e.path().join(part), &paths.projects().join(e.file_name()).join(part))?;
        }
    }
    // What no backup has stays where it was.
    for rel in load_state(paths).left_out {
        let Some(rel) = rel.strip_prefix("data/") else { continue };
        let (old, new) = (keep.join(rel), paths.data.join(rel));
        if old.exists() && !new.exists() && new.parent().is_some_and(|p| p.exists() || fs::create_dir_all(p).is_ok()) {
            let _ = fs::rename(&old, &new);
        }
    }
    let from = fs::read_to_string(pending.join(".from")).unwrap_or_default();
    let from = from.trim().to_string();
    let pending_msg = fs::read_to_string(pending.join(".msg")).ok();
    fs::remove_dir_all(&pending)?;
    let mut s = load_state(paths);
    if is_sync {
        let msg = pending_msg;
        s.pulled = Some(msg.map(|m| m.trim().to_string()).filter(|m| !m.is_empty()).unwrap_or_else(|| from.chars().take(10).collect()));
    } else {
        s.restored_from = Some(format!("{} (your previous data is in {})", from.chars().take(10).collect::<String>(), keep.display()));
    }
    // Whatever was restored is now what this computer's data is based on.
    if from.len() >= 7 && from.chars().all(|c| c.is_ascii_hexdigit()) {
        s.base = Some(from);
    }
    s.dirty = false;
    s.conflict = None;
    save_state(paths, &s);
    Ok(Some(keep))
}

/// Settings that belong to this computer, not to the data: they stay as they are when another
/// computer's backup comes in.
fn keep_local(s: &mut Settings, here: &Settings) {
    s.device_name = here.device_name.clone();
    s.sync = here.sync;
    s.backup_repo = here.backup_repo.clone();
    s.claude_path = here.claude_path.clone();
    s.codex_path = here.codex_path.clone();
    s.gh_path = here.gh_path.clone();
    s.remote_enabled = here.remote_enabled;
    s.remote_port = here.remote_port;
    s.remote_public_host = here.remote_public_host.clone();
    s.ui_zoom = here.ui_zoom;
    s.devices = here.devices.clone();
    s.default_device = here.default_device.clone();
    s.visual_device = here.visual_device.clone();
    s.runner_units = here.runner_units.clone();
    // Older backups hold the other computer's approval choices; they never apply here.
    s.auto_approve = here.auto_approve.clone();
    s.github_confirm_writes = here.github_confirm_writes;
    // Handing work off without anyone is a per-computer choice too.
    s.autonomous_handoffs = here.autonomous_handoffs;
    s.single_owner = here.single_owner;
    s.local_leads = here.local_leads;
}

/// This computer's name in sync messages ("laptop", "desktop"…): Settings, else the hostname.
pub fn device_name(s: &Settings) -> String {
    let n = s.device_name.trim();
    if !n.is_empty() {
        return n.chars().take(40).collect();
    }
    fs::read_to_string("/etc/hostname").ok().map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).unwrap_or_else(|| "this computer".into())
}

/// Run git with a time limit, before the app (and its async runtime) has started.
fn git_blocking(d: &Path, helper: Option<&str>, args: &[&str], secs: u64) -> Result<String> {
    let mut c = std::process::Command::new("git");
    c.arg("-C").arg(d);
    if let Some(h) = helper {
        c.args(["-c", "credential.helper=", "-c", h]);
    }
    let mut child = c.args(args).env("GIT_TERMINAL_PROMPT", "0").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn()?;
    let until = std::time::Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(status) = child.try_wait()? {
            let out = child.wait_with_output()?;
            if !status.success() {
                bail!("git {}: {}", args.first().copied().unwrap_or(""), String::from_utf8_lossy(&out.stderr).trim());
            }
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        if std::time::Instant::now() > until {
            let _ = child.kill();
            bail!("git {} took too long", args.first().copied().unwrap_or(""));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// At start-up, before the database opens: if another computer synced newer data and this one has no
/// changes of its own since, bring that data in. With changes on both sides, note a conflict for the
/// user to settle. Offline or slow: start with the data here (a few seconds at most).
pub fn sync_on_start(paths: &Paths, settings: &Settings) -> Result<()> {
    if !settings.sync || settings.backup_repo.trim().is_empty() {
        return Ok(());
    }
    let d = repo_dir(paths);
    if !d.join(".git").exists() {
        return Ok(());
    }
    let gh = if settings.gh_path.trim().is_empty() { crate::paths::which("gh") } else { Some(PathBuf::from(settings.gh_path.trim())) };
    let helper = gh.map(|g| format!("credential.helper=!{} auth git-credential", g.display()));
    git_blocking(&d, helper.as_deref(), &["fetch", "-q", "--filter=blob:none", "origin", "main"], 8)?;
    let remote = git_blocking(&d, None, &["rev-parse", "origin/main"], 5)?.trim().to_string();
    let mut s = load_state(paths);
    if s.base.as_deref() == Some(remote.as_str()) {
        return Ok(());
    }
    let message = git_blocking(&d, None, &["log", "-1", "--format=%s", &remote], 5).unwrap_or_default().trim().to_string();
    if s.base.is_none() || s.dirty {
        s.conflict = Some(SyncConflict::new(remote, message, s.base.is_none(), None, None));
        save_state(paths, &s);
        return Ok(());
    }
    let tmp = paths.data.join("restore-pending.tmp");
    let _ = fs::remove_dir_all(&tmp);
    crate::paths::private_dir(&tmp)?;
    let wt = format!("--work-tree={}", tmp.display());
    if let Err(e) = git_blocking(&d, helper.as_deref(), &[&wt, "restore", "--source", &remote, "--worktree", "--", ":/"], 120) {
        // Too much to fetch while the window waits. Taking it from the banner has all the time it needs.
        let _ = fs::remove_dir_all(&tmp);
        s.conflict = Some(SyncConflict::new(remote, message, false, None, None));
        save_state(paths, &s);
        return Err(e);
    }
    if let Err(e) = archive::assemble(&tmp) {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }
    if !tmp.join("council.db").exists() {
        let _ = fs::remove_dir_all(&tmp);
        bail!("the newest sync has no database in it");
    }
    // Unchanged here, but much less there: more likely a computer that started over than work done there.
    if let (Ok(there), Ok(here)) = (Contents::of_file(&tmp.join("council.db")), Contents::of_file(&paths.db())) {
        if there.much_less_than(&here) {
            let _ = fs::remove_dir_all(&tmp);
            s.conflict = Some(SyncConflict::new(remote, message, false, Some(there), Some(here)));
            save_state(paths, &s);
            return Ok(());
        }
    }
    fs::write(tmp.join(".from"), &remote)?;
    fs::write(tmp.join(".msg"), &message)?;
    fs::write(tmp.join(".sync"), "")?;
    let pending = pending_dir(paths);
    let _ = fs::remove_dir_all(&pending);
    fs::rename(&tmp, &pending)?;
    apply_pending(paths)?;
    Ok(())
}

/// Settle a conflict: keep this computer's data (it becomes the newest sync; the other computer's
/// stays in the history), or take the other computer's (Council restarts; this data is kept aside).
pub async fn resolve(st: &AppState, keep_mine: bool) -> Result<bool> {
    let mut s = load_state(&st.paths);
    let Some(c) = s.conflict.clone() else { return Ok(false) };
    if keep_mine {
        s.base = Some(c.commit);
        s.conflict = None;
        save_state(&st.paths, &s);
        let after = backup_now(st).await;
        if let Some(e) = after.last_error {
            bail!(e);
        }
        Ok(false)
    } else {
        prepare_restore(st, &c.commit).await?;
        fs::write(pending_dir(&st.paths).join(".msg"), &c.message)?;
        Ok(true)
    }
}

/// Watch for changes and sync shortly after they settle (Settings → GitHub and backup → Sync between my computers).
pub fn watch_changes(st: std::sync::Arc<AppState>) {
    tokio::spawn(async move {
        // Start-up writes (marking interrupted work, seeding accounts) aren't the user's changes.
        tokio::time::sleep(Duration::from_secs(20)).await;
        let mut seen = st.store.change_count();
        let mut changed_at: Option<i64> = None;
        let mut first_change: Option<i64> = None;
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            let s = st.settings();
            let n = st.store.change_count();
            let now = crate::store::now_ms();
            if n != seen {
                seen = n;
                changed_at = Some(now);
                first_change.get_or_insert(now);
                let mut bs = load_state(&st.paths);
                if !bs.dirty {
                    bs.dirty = true;
                    save_state(&st.paths, &bs);
                }
            }
            if !s.sync || s.backup_repo.trim().is_empty() || load_state(&st.paths).conflict.is_some() {
                continue;
            }
            // Sync once things have been quiet for 40 s, or every 5 minutes while busy.
            let quiet = changed_at.is_some_and(|t| now - t >= 40_000);
            let overdue = first_change.is_some_and(|t| now - t >= 300_000);
            if (quiet || overdue) && load_state(&st.paths).dirty {
                let r = backup_now(&st).await;
                if r.last_error.is_none() {
                    changed_at = None;
                    first_change = None;
                }
            }
        }
    });
}

/// On quit: sync what changed since the last sync (up to 25 s).
pub fn sync_on_exit(st: &std::sync::Arc<AppState>) {
    let s = st.settings();
    if !s.sync || s.backup_repo.trim().is_empty() || !load_state(&st.paths).dirty {
        return;
    }
    let st = st.clone();
    let _ = tauri::async_runtime::block_on(async move { tokio::time::timeout(Duration::from_secs(25), backup_now(&st)).await });
}

/// Back up on the schedule in Settings → GitHub and backup.
pub fn start(st: std::sync::Arc<AppState>) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(120)).await;
        loop {
            let s = st.settings();
            if s.backup_hours > 0 && !s.backup_repo.trim().is_empty() {
                let last = load_state(&st.paths).last_at.unwrap_or(0);
                if crate::store::now_ms() - last >= s.backup_hours as i64 * 3_600_000 {
                    let _ = backup_now(&st).await;
                }
            }
            tokio::time::sleep(Duration::from_secs(600)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(chrono_like(0), "1970-01-01 00:00 UTC");
        assert_eq!(chrono_like(1_797_626_000_000), "2026-12-18 20:33 UTC");
    }

    #[test]
    fn secrets_are_blanked() {
        let mut s = Settings::default();
        s.mcp_servers.push(crate::settings::McpServer { name: "x".into(), command: Some("x".into()), args: vec![], env: [("API_KEY".to_string(), "secret".to_string())].into(), url: None, enabled: true });
        let r = redacted_settings(&s);
        assert_eq!(r.mcp_servers[0].env["API_KEY"], "");
        assert!(!toml::to_string(&r).unwrap().contains("secret"));
    }

    #[test]
    fn restore_swaps_data_and_keeps_secrets() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::under(t.path());
        p.ensure().unwrap();
        fs::write(p.db(), b"old").unwrap();
        let mut cur = Settings::default();
        cur.mcp_servers.push(crate::settings::McpServer { name: "x".into(), command: Some("x".into()), args: vec![], env: [("K".to_string(), "secret".to_string())].into(), url: None, enabled: true });
        cur.save(&p.settings_file()).unwrap();
        fs::create_dir_all(p.projects().join("p1/files")).unwrap();
        fs::write(p.projects().join("p1/files/a.txt"), b"old file").unwrap();
        fs::create_dir_all(p.projects().join("p1/worktrees/x")).unwrap();

        let pend = pending_dir(&p);
        fs::create_dir_all(pend.join("data/projects/p1/files")).unwrap();
        fs::write(pend.join("council.db"), b"new").unwrap();
        fs::write(pend.join("data/projects/p1/files/b.txt"), b"new file").unwrap();
        let mut bs = redacted_settings(&cur);
        bs.user_name = "Restored".into();
        fs::write(pend.join("settings.toml"), toml::to_string(&bs).unwrap()).unwrap();

        let keep = apply_pending(&p).unwrap().unwrap();
        assert_eq!(fs::read(p.db()).unwrap(), b"new");
        assert_eq!(fs::read(keep.join("council.db")).unwrap(), b"old");
        assert!(p.projects().join("p1/files/b.txt").exists());
        assert!(!p.projects().join("p1/files/a.txt").exists());
        assert!(keep.join("projects/p1/files/a.txt").exists());
        assert!(p.projects().join("p1/worktrees/x").exists(), "worktrees are left alone");
        let s = Settings::load(&p.settings_file()).unwrap();
        assert_eq!(s.user_name, "Restored");
        assert_eq!(s.mcp_servers[0].env["K"], "secret");
        assert!(!pend.exists());
        assert!(apply_pending(&p).unwrap().is_none());
    }

    /// Every way a backup comes in (a restore, taking the other computer's side of a conflict, a sync
    /// pull) leaves this computer's approval choices alone; without settings here, the defaults apply.
    #[test]
    fn approval_choices_never_come_from_a_backup() {
        let locals: [(&str, Option<&str>, (&str, bool)); 4] = [
            ("none", None, ("reads", false)),
            ("older, without the keys", Some("user_name = \"Here\"\n"), ("reads", false)),
            ("strict", Some("auto_approve = \"off\"\ngithub_confirm_writes = true\nsettings_version = 2\n"), ("off", true)),
            ("permissive", Some("auto_approve = \"all\"\ngithub_confirm_writes = false\n"), ("all", false)),
        ];
        let backups = [
            ("permissive", "auto_approve = \"all\"\ngithub_confirm_writes = false\n"),
            ("strict", "auto_approve = \"off\"\ngithub_confirm_writes = true\n"),
            ("without the keys", ""),
        ];
        let routes: [(&str, &[&str]); 3] = [("restore", &[]), ("conflict", &[".msg"]), ("sync", &[".msg", ".sync"])];
        for (route, markers) in routes {
            for (local, here, want) in locals {
                for (backup, incoming) in backups {
                    let case = format!("{route}: {local} here, {backup} backup");
                    let t = tempfile::tempdir().unwrap();
                    let p = Paths::under(t.path());
                    p.ensure().unwrap();
                    if let Some(h) = here {
                        fs::write(p.settings_file(), h).unwrap();
                    }
                    let pend = pending_dir(&p);
                    fs::create_dir_all(&pend).unwrap();
                    fs::write(pend.join("council.db"), b"new").unwrap();
                    fs::write(pend.join("settings.toml"), format!("user_name = \"Other\"\nmax_workers = 7\n{incoming}")).unwrap();
                    for m in markers {
                        fs::write(pend.join(m), "").unwrap();
                    }

                    apply_pending(&p).unwrap().unwrap();
                    let s = Settings::load(&p.settings_file()).unwrap();
                    assert_eq!((s.auto_approve.as_str(), s.github_confirm_writes), want, "{case}");
                    assert_eq!((s.user_name.as_str(), s.max_workers), ("Other", 7), "{case}: other settings still come along");
                }
            }
        }
    }

    /// "Everything", once chosen here, survives restarts (an update is one too), with or without a
    /// stricter backup waiting to be applied. (A start-up sync: `start_up_pull_and_conflict`.)
    #[test]
    fn everything_survives_a_restart() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::under(t.path());
        p.ensure().unwrap();
        let mut here = Settings::default();
        here.auto_approve = "all".into();
        here.github_confirm_writes = false;
        here.save(&p.settings_file()).unwrap();
        let before = fs::read(p.settings_file()).unwrap();
        for _ in 0..2 {
            assert_eq!(startup_settings(&p), here);
            assert_eq!(fs::read(p.settings_file()).unwrap(), before, "a plain restart doesn't rewrite settings");
        }

        let pend = pending_dir(&p);
        fs::create_dir_all(&pend).unwrap();
        fs::write(pend.join("council.db"), b"new").unwrap();
        fs::write(pend.join("settings.toml"), "user_name = \"Other\"\nauto_approve = \"off\"\ngithub_confirm_writes = true\n").unwrap();
        for _ in 0..2 {
            let s = startup_settings(&p);
            assert_eq!((s.auto_approve.as_str(), s.github_confirm_writes, s.user_name.as_str()), ("all", false, "Other"));
            assert_eq!(Settings::load(&p.settings_file()).unwrap(), s);
        }
        assert!(!pend.exists());
    }

    /// A settings file this version can't read isn't overwritten by a backup: it still holds the choices.
    #[test]
    fn unreadable_settings_are_left_alone() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::under(t.path());
        p.ensure().unwrap();
        let text = "auto_approve = \"all\"\nmax_workers = \"three\"\n";
        fs::write(p.settings_file(), text).unwrap();
        let pend = pending_dir(&p);
        fs::create_dir_all(&pend).unwrap();
        fs::write(pend.join("council.db"), b"new").unwrap();
        fs::write(pend.join("settings.toml"), "auto_approve = \"off\"\n").unwrap();
        apply_pending(&p).unwrap().unwrap();
        assert_eq!(fs::read_to_string(p.settings_file()).unwrap(), text);
        assert_eq!(fs::read(p.db()).unwrap(), b"new");
    }

    /// Start-up with a settings file this version can read only in part (a downgrade, a hand edit):
    /// Everything stays on, the other readable values load, and the file is left as it is, with or
    /// without a restore waiting. Starting from the defaults here would also overwrite the choice at
    /// the next save.
    #[test]
    fn partly_unreadable_settings_keep_everything_at_start_up() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::under(t.path());
        p.ensure().unwrap();
        let text = "auto_approve = \"all\"\ngithub_confirm_writes = false\nuser_name = \"Here\"\nmax_workers = \"three\"\n";
        fs::write(p.settings_file(), text).unwrap();
        for restore in [false, true] {
            if restore {
                let pend = pending_dir(&p);
                fs::create_dir_all(&pend).unwrap();
                fs::write(pend.join("council.db"), b"new").unwrap();
                fs::write(pend.join("settings.toml"), "auto_approve = \"off\"\n").unwrap();
            }
            let s = startup_settings(&p);
            assert_eq!((s.auto_approve.as_str(), s.github_confirm_writes, s.user_name.as_str()), ("all", false, "Here"), "restore: {restore}");
            assert_eq!(s.max_workers, Settings::default().max_workers);
            assert_eq!(fs::read_to_string(p.settings_file()).unwrap(), text, "restore: {restore}");
        }
        assert_eq!(fs::read(p.db()).unwrap(), b"new");
        // The next save writes what Council runs with: Everything included.
        startup_settings(&p).save(&p.settings_file()).unwrap();
        assert_eq!(Settings::load(&p.settings_file()).unwrap().auto_approve, "all");
        assert_eq!(fs::read_to_string(p.settings_file().with_extension("toml.unreadable")).unwrap(), text);
    }

    /// The whole round: Everything is chosen, Council restarts (as after an update), backs up, restores
    /// that backup, and pulls a sync from a computer running a newer Council whose settings this one
    /// can read only in part. Everything is on after every step, and the other settings come along.
    #[test]
    fn everything_survives_update_backup_restore_and_newer_sync() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::under(&t.path().join("here"));
        p.ensure().unwrap();
        fs::write(p.db(), b"db").unwrap();
        let mut here = Settings::default();
        here.auto_approve = "all".into();
        here.github_confirm_writes = false;
        here.user_name = "Justin".into();
        here.save(&p.settings_file()).unwrap();
        let everything = |s: &Settings, step: &str| assert_eq!((s.auto_approve.as_str(), s.github_confirm_writes), ("all", false), "{step}");

        // Restart (an update restarts too).
        let started = startup_settings(&p);
        everything(&started, "restart");
        assert_eq!(started, here);

        // Back up, then restore that backup.
        let st = AppState::new(p.clone(), crate::store::Store::in_memory().unwrap(), started.clone());
        let clone = t.path().join("clone");
        fs::create_dir_all(&clone).unwrap();
        export(&st, &clone).unwrap();
        let exported = Settings::load(&clone.join("settings.toml")).unwrap();
        assert_eq!(exported.auto_approve, "reads", "the backup carries the defaults");
        let pend = pending_dir(&p);
        fs::create_dir_all(&pend).unwrap();
        fs::copy(clone.join("settings.toml"), pend.join("settings.toml")).unwrap();
        fs::write(pend.join("council.db"), b"restored").unwrap();
        let restored = startup_settings(&p);
        everything(&restored, "restore");
        assert_eq!(restored.user_name, "Justin");
        assert_eq!(fs::read(p.db()).unwrap(), b"restored");

        // A sync from a newer Council: a new key, another whose type changed, and stricter approvals.
        let mut newer: toml::Table = toml::from_str(&toml::to_string(&Settings { user_name: "From laptop".into(), max_workers: 6, ..Settings::default() }).unwrap()).unwrap();
        newer.insert("theme".into(), toml::Value::Table(toml::Table::from_iter([("light".to_string(), toml::Value::from("paper"))])));
        newer.insert("future_flag".into(), toml::Value::from(true));
        newer.insert("auto_approve".into(), toml::Value::from("off"));
        fs::create_dir_all(&pend).unwrap();
        fs::write(pend.join("settings.toml"), toml::to_string(&newer).unwrap()).unwrap();
        fs::write(pend.join("council.db"), b"synced").unwrap();
        for m in [".msg", ".sync"] {
            fs::write(pend.join(m), "").unwrap();
        }
        let synced = startup_settings(&p);
        everything(&synced, "sync from a newer Council");
        assert_eq!((synced.user_name.as_str(), synced.max_workers), ("From laptop", 6), "the readable values come along");
        assert_eq!(synced.theme, Settings::default().theme);
        assert_eq!(fs::read(p.db()).unwrap(), b"synced");

        // And a last plain restart.
        let last = startup_settings(&p);
        everything(&last, "restart after sync");
        assert_eq!(last, synced);
    }

    /// What a backup holds doesn't depend on (or reveal) this computer's approval choices.
    #[test]
    fn approval_choices_are_not_exported() {
        let t = tempfile::tempdir().unwrap();
        let mut written = vec![];
        for (i, (auto, confirm)) in [("off", true), ("reads", true), ("all", false)].into_iter().enumerate() {
            let mut s = Settings::default();
            s.auto_approve = auto.into();
            s.github_confirm_writes = confirm;
            s.max_workers = 7;
            let p = Paths::under(&t.path().join(format!("home{i}")));
            p.ensure().unwrap();
            let st = AppState::new(p, crate::store::Store::in_memory().unwrap(), s.clone());
            let d = t.path().join(format!("clone{i}"));
            fs::create_dir_all(&d).unwrap();
            export(&st, &d).unwrap();
            assert_eq!(st.settings(), s, "the settings in use here don't change");
            written.push(fs::read_to_string(d.join("settings.toml")).unwrap());
        }
        assert!(written.iter().all(|w| *w == written[0]), "{written:?}");
        let out: Settings = toml::from_str(&written[0]).unwrap();
        assert_eq!((out.auto_approve.as_str(), out.github_confirm_writes, out.max_workers), ("reads", false, 7));
    }

    fn sh(dir: &std::path::Path, args: &[&str]) -> String {
        let o = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    /// A computer with a `gh` that answers for a private repository kept in `bare`.
    fn computer(root: &Path, name: &str, bare: &Path, sync: bool, workers: i64) -> std::sync::Arc<AppState> {
        use std::os::unix::fs::PermissionsExt;
        let p = Paths::under(&root.join(name));
        p.ensure().unwrap();
        let gh = root.join("gh");
        if !gh.exists() {
            fs::write(&gh, "#!/bin/sh\necho true\n").unwrap();
            fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let d = repo_dir(&p);
        fs::create_dir_all(&d).unwrap();
        sh(&d, &["init", "-q", "-b", "main"]);
        sh(&d, &["config", &format!("url.file://{}.insteadOf", bare.display()), "https://github.com/me/council-backup.git"]);
        sh(&d, &["remote", "add", "origin", "https://github.com/me/council-backup.git"]);
        sh(&d, &["config", "remote.origin.promisor", "true"]);
        sh(&d, &["config", "remote.origin.partialclonefilter", "blob:none"]);
        let s = Settings { sync, backup_repo: "me/council-backup".into(), device_name: name.into(), gh_path: gh.display().to_string(), ..Default::default() };
        s.save(&p.settings_file()).unwrap();
        let store = if workers > 0 { archive::tests::filled(&p.db(), workers, 50) } else { crate::store::Store::open(&p.db()).unwrap() };
        std::sync::Arc::new(AppState::new(p, store, s))
    }

    /// One backup runs at a time in the whole program, so these tests take turns.
    static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn github(root: &Path) -> PathBuf {
        let bare = root.join("remote.git");
        fs::create_dir_all(&bare).unwrap();
        sh(&bare, &["init", "-q", "--bare", "-b", "main"]);
        sh(&bare, &["config", "uploadpack.allowFilter", "true"]);
        sh(&bare, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
        bare
    }

    /// The desktop backs up what stopped its backups before (pipes, build output, a repository in its files),
    /// and a new computer restores it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_backup_reaches_another_computer() {
        let _turn = TURN.lock().await;
        let t = tempfile::tempdir().unwrap();
        let bare = github(t.path());
        let desk = computer(t.path(), "desktop", &bare, false, 6);
        let files = desk.paths.projects().join("p/files");
        for (f, text) in [("keep/a.txt", "a\r\nb"), ("keep/.gitattributes", "* text=auto filter=nothing\n"), ("keep/.gitignore", "*\n"), ("nested/.git/HEAD", "x"), ("nested/code.rs", "fn"), ("run/target/CACHEDIR.TAG", "x"), ("run/target/big.o", "x"), ("run/log", "ok")] {
            let to = files.join(f);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::write(to, text).unwrap();
        }
        assert!(std::process::Command::new("mkfifo").arg(files.join("keep/line")).status().unwrap().success());
        fs::File::create(files.join("run/huge")).unwrap().set_len(MAX_FILE + 1).unwrap();

        assert!(list(&desk).await.unwrap().is_empty());
        let s = tokio::time::timeout(Duration::from_secs(120), backup_now(&desk)).await.expect("never waits for a pipe");
        assert_eq!((s.last_error.as_deref(), s.started_at), (None, None));
        assert!(s.last_at.is_some());
        let mut out = s.left_out.clone();
        out.sort();
        assert_eq!(out, ["keep/line", "nested/.git", "run/huge", "run/target"].map(|f| format!("data/projects/p/files/{f}")));

        // Nothing changed: no new backup. Then a little change adds a little.
        assert_eq!(backup_now(&desk).await.last_commit, s.last_commit);
        assert_eq!(list(&desk).await.unwrap().len(), 1);

        let laptop = computer(t.path(), "laptop", &bare, false, 0);
        let seen = list(&laptop).await.unwrap();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].message.starts_with("Backup from desktop, ") && seen[0].message.ends_with("(1 project, 6 workers, 301 messages)"), "{}", seen[0].message);
        prepare_restore(&laptop, &seen[0].commit).await.unwrap();
        let p = laptop.paths.clone();
        drop(laptop);
        apply_pending(&p).unwrap().unwrap();
        assert_eq!(Contents::of_file(&p.db()).unwrap(), Contents::of(&desk.store.conn()).unwrap());
        let got = p.projects().join("p/files");
        assert_eq!(fs::read(got.join("keep/a.txt")).unwrap(), b"a\r\nb");
        for f in ["keep/.gitignore", "keep/.gitattributes", "nested/code.rs", "run/log"] {
            assert_eq!(fs::read(got.join(f)).unwrap(), fs::read(files.join(f)).unwrap(), "{f}");
        }

        // Restoring on the desktop itself leaves what no backup has where it is.
        prepare_restore(&desk, &seen[0].commit).await.unwrap();
        apply_pending(&desk.paths).unwrap().unwrap();
        for f in ["run/target/big.o", "run/huge", "nested/.git/HEAD", "run/log"] {
            assert!(files.join(f).exists(), "{f}");
        }
    }

    /// A small database from another computer is on GitHub: a fuller one goes after it without a word unless
    /// syncing, and never the other way round.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_much_smaller_computer_never_takes_over_unasked() {
        let _turn = TURN.lock().await;
        let t = tempfile::tempdir().unwrap();
        let bare = github(t.path());
        let small = computer(t.path(), "laptop", &bare, false, 1);
        assert_eq!(backup_now(&small).await.last_error, None);
        let big = computer(t.path(), "desktop", &bare, true, 20);
        let s = backup_now(&big).await;
        let c = s.conflict.unwrap();
        assert!(s.last_error.is_some() && c.first && c.much_less);
        assert_eq!((c.there.unwrap().threads, c.here.unwrap().threads), (1, 20));
        assert!(!resolve(&big, true).await.unwrap(), "no restart: this computer's data stays");
        assert!(load_state(&big.paths).conflict.is_none());

        // The laptop's next backup isn't syncing, but would put far less on top.
        small.store.conn().execute("UPDATE projects SET name='Changed'", []).unwrap();
        let s = backup_now(&small).await;
        assert!(s.last_error.unwrap().contains("Choose which data to keep"));
        assert!(!s.conflict.unwrap().much_less, "taking the desktop's loses little");
        assert_eq!(list(&big).await.unwrap()[0].message.split(',').next(), Some("Backup from desktop"));
        assert!(resolve(&small, true).await.is_ok());
        let seen = list(&big).await.unwrap();
        assert_eq!(seen.iter().map(|b| b.much_less).collect::<Vec<_>>(), [true, false, false], "chosen all the same, and marked");

        // The desktop is unchanged since its last sync. Opening it doesn't bring the small one in.
        let (p, set) = (big.paths.clone(), big.settings());
        let before = Contents::of(&big.store.conn()).unwrap();
        drop(big);
        let mut st = load_state(&p);
        st.dirty = false;
        save_state(&p, &st);
        sync_on_start(&p, &set).unwrap();
        assert_eq!(Contents::of_file(&p.db()).unwrap(), before);
        assert!(load_state(&p).conflict.unwrap().much_less);
    }

    /// An empty Council on GitHub has nothing to ask about.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_empty_backup_is_no_conflict() {
        let _turn = TURN.lock().await;
        let t = tempfile::tempdir().unwrap();
        let bare = github(t.path());
        let new = computer(t.path(), "laptop", &bare, true, 0);
        assert_eq!(backup_now(&new).await.last_error, None);
        // As an older Council made it.
        let other = t.path().join("older");
        sh(t.path(), &["clone", "-q", bare.to_str().unwrap(), other.to_str().unwrap()]);
        fs::remove_dir_all(other.join("db")).unwrap();
        crate::store::Store::open(&other.join("council.db")).unwrap().snapshot_to(&other.join("x")).unwrap();
        fs::rename(other.join("x"), other.join("council.db")).unwrap();
        sh(&other, &["add", "council.db", "db"]);
        sh(&other, &["-c", "user.name=t", "-c", "user.email=t@l", "commit", "-q", "-m", "Backup from laptop, 1"]);
        sh(&other, &["push", "-q", "origin", "HEAD:main"]);
        let desk = computer(t.path(), "desktop", &bare, true, 3);
        let s = backup_now(&desk).await;
        assert_eq!((s.last_error, s.conflict), (None, None));
        assert_eq!(list(&desk).await.unwrap().len(), 3);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn not_reaching_github_is_not_an_empty_repository() {
        let _turn = TURN.lock().await;
        let t = tempfile::tempdir().unwrap();
        let bare = github(t.path());
        let desk = computer(t.path(), "desktop", &bare, false, 1);
        fs::rename(&bare, t.path().join("gone")).unwrap();
        assert!(list(&desk).await.is_err());
        let s = backup_now(&desk).await;
        assert!(s.last_error.is_some() && s.last_at.is_none());
        let now = crate::store::now_ms();
        assert!(problem(&s, &desk.settings(), false, now).unwrap().starts_with("Council's data has never been backed up"));
    }

    #[test]
    fn large_folders_are_left_out_and_named() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("files");
        for (f, n) in [("small/a", 10), ("small/b", 20), ("trial/a", 300), ("one", 90), ("two", 80)] {
            let to = src.join(f);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::write(to, vec![1; n]).unwrap();
        }
        let mut m = Mirror::default();
        let e = m.entries(&src, &t.path().join("out"), "f").unwrap();
        m.copy_all(e, 200, 150).unwrap();
        let mut kept: Vec<_> = m.kept.iter().map(|p| p.display().to_string()).collect();
        kept.sort();
        assert_eq!(kept, ["f/small/a", "f/small/b", "f/two"]);
        assert_eq!(m.skipped, ["f/one (0 MB)", "f/trial (0 MB)"]);
        assert_eq!((m.files, m.bytes), (3, 110));
    }

    #[test]
    fn a_problem_is_told_only_when_there_is_one() {
        let h = 3_600_000;
        let now = 1000 * h;
        let set = Settings { backup_repo: "me/b".into(), backup_hours: 24, ..Default::default() };
        let of = |last_at: Option<i64>, err: Option<&str>, started_at: Option<i64>| BackupState { last_at, last_error: err.map(Into::into), started_at, ..Default::default() };
        let says = |s: &BackupState, running| problem(s, &set, running, now).unwrap_or_default();
        assert_eq!(says(&of(None, None, None), false), "", "set up a moment ago");
        assert_eq!(says(&of(None, None, Some(now - h)), true), "", "still at it");
        assert!(says(&of(None, None, Some(now - 5 * h)), true).contains("over 4 hours"));
        assert!(says(&of(None, None, Some(now - h)), false).contains("cut off"));
        assert!(says(&of(None, Some("no"), None), false).ends_with("never been backed up from this computer. The last try failed: no"));
        assert_eq!(says(&of(Some(now - 30 * h), Some("no"), None), false), "", "one failed try is not news yet");
        assert!(says(&of(Some(now - 100 * h), Some("no"), None), false).starts_with("Council's data was last backed up 4 days ago."));
        let off = Settings { backup_hours: 0, ..set.clone() };
        assert_eq!(problem(&of(None, Some("no"), None), &off, false, now), None, "only when asked");
    }

    /// A pull keeps the one copy of the raw output that exists.
    #[test]
    fn a_database_with_logs_is_not_thrown_away() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::under(t.path());
        p.ensure().unwrap();
        Settings::default().save(&p.settings_file()).unwrap();
        fs::File::create(p.db()).unwrap().set_len(MAX_FILE * 2).unwrap();
        for i in 0..3 {
            let pend = pending_dir(&p);
            fs::create_dir_all(&pend).unwrap();
            fs::write(pend.join("council.db"), format!("{i}")).unwrap();
            fs::write(pend.join("settings.toml"), "").unwrap();
            fs::write(pend.join(".sync"), "").unwrap();
            apply_pending(&p).unwrap().unwrap();
        }
        let sizes: Vec<u64> = fs::read_dir(&p.data).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("before-sync")).map(|e| fs::metadata(e.path().join("council.db")).unwrap().len()).collect();
        assert!(sizes.contains(&(MAX_FILE * 2)) && sizes.len() == 2, "{sizes:?}");
    }

    /// The other computer synced newer data; this one hasn't changed since its last sync: start-up
    /// brings the newer data in, keeps this computer's own settings, and remembers the new base.
    /// With changes on both sides it records a conflict instead.
    #[test]
    fn start_up_pull_and_conflict() {
        let t = tempfile::tempdir().unwrap();
        let bare = t.path().join("remote.git");
        std::fs::create_dir_all(&bare).unwrap();
        sh(&bare, &["init", "-q", "--bare", "-b", "main"]);
        // "Laptop" pushes a first and a second sync.
        let other = t.path().join("laptop");
        std::fs::create_dir_all(&other).unwrap();
        sh(&other, &["init", "-q", "-b", "main"]);
        sh(&other, &["remote", "add", "origin", bare.to_str().unwrap()]);
        let commit = |text: &str, msg: &str| {
            std::fs::write(other.join("council.db"), text).unwrap();
            let mut ls = Settings::default();
            ls.user_name = "From laptop".into();
            ls.device_name = "laptop".into();
            // As an older Council saved them.
            ls.auto_approve = "off".into();
            ls.github_confirm_writes = true;
            std::fs::write(other.join("settings.toml"), toml::to_string(&ls).unwrap()).unwrap();
            sh(&other, &["add", "-A"]);
            sh(&other, &["-c", "user.name=t", "-c", "user.email=t@l", "commit", "-q", "-m", msg]);
            sh(&other, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
            sh(&other, &["rev-parse", "HEAD"])
        };
        let first = commit("db v1", "Backup from laptop, 1");

        // "Desktop": synced at `first`, unchanged since.
        let p = Paths::under(&t.path().join("desktop"));
        p.ensure().unwrap();
        std::fs::write(p.db(), b"db v1").unwrap();
        let mut here = Settings::default();
        here.sync = true;
        here.backup_repo = "me/council-backup".into();
        here.device_name = "desktop".into();
        here.auto_approve = "all".into();
        here.github_confirm_writes = false;
        here.save(&p.settings_file()).unwrap();
        let d = repo_dir(&p);
        std::fs::create_dir_all(&d).unwrap();
        sh(&d, &["init", "-q", "-b", "main"]);
        sh(&d, &["remote", "add", "origin", bare.to_str().unwrap()]);
        save_state(&p, &BackupState { base: Some(first.clone()), ..Default::default() });

        // Nothing new: nothing happens.
        sync_on_start(&p, &here).unwrap();
        assert_eq!(std::fs::read(p.db()).unwrap(), b"db v1");

        let second = commit("db v2", "Backup from laptop, 2");
        let started = startup_settings(&p);
        assert_eq!(std::fs::read(p.db()).unwrap(), b"db v2", "newer data pulled in");
        let s = load_state(&p);
        assert_eq!(s.base.as_deref(), Some(second.as_str()));
        assert_eq!(s.pulled.as_deref(), Some("Backup from laptop, 2"));
        let now = Settings::load(&p.settings_file()).unwrap();
        assert_eq!(now.user_name, "From laptop", "the data's settings came along");
        assert_eq!(now.device_name, "desktop", "this computer keeps its own name");
        assert!(now.sync);
        assert_eq!((now.auto_approve.as_str(), now.github_confirm_writes), ("all", false), "approval choices stay per computer");
        assert_eq!(started, now, "what Council starts with is what is saved");

        // Changes on both sides: a conflict for the user, and the data here is left alone.
        let mut s = load_state(&p);
        s.dirty = true;
        save_state(&p, &s);
        let third = commit("db v3", "Backup from laptop, 3");
        sync_on_start(&p, &here).unwrap();
        assert_eq!(std::fs::read(p.db()).unwrap(), b"db v2");
        let c = load_state(&p).conflict.unwrap();
        assert_eq!((c.commit.as_str(), c.message.as_str(), c.first), (third.as_str(), "Backup from laptop, 3", false));
    }

    mod probes {
        use super::*;

        fn put(p: &Path, s: impl AsRef<[u8]>) { fs::create_dir_all(p.parent().unwrap()).unwrap(); fs::write(p, s).unwrap(); }
        fn tree(bare: &Path) -> String { sh(bare, &["ls-tree", "-r", "main"]) }

        /// Council was closed (or the machine lost power) while git was adding files.
        #[tokio::test(flavor = "multi_thread")]
        async fn p01_cut_off_during_git_add() {
            let _turn = TURN.lock().await;
            let t = tempfile::tempdir().unwrap();
            let bare = github(t.path());
            let desk = computer(t.path(), "desktop", &bare, false, 3);
            let d = repo_dir(&desk.paths);
            // A real git add, killed as kill_on_drop does.
            fs::create_dir_all(d.join("x")).unwrap();
            for i in 0..4 { put(&d.join(format!("x/{i}")), (0..30_000_000u32).map(|n| (n.wrapping_mul(2654435761) >> 13) as u8).collect::<Vec<_>>()); }
            let mut ch = std::process::Command::new("git").arg("-C").arg(&d).args(["add", "-A", "-f"]).spawn().unwrap();
            std::thread::sleep(Duration::from_millis(700));
            println!("still running when killed: {}", ch.try_wait().unwrap().is_none());
            ch.kill().unwrap(); ch.wait().unwrap();
            println!("index.lock left: {}", d.join(".git/index.lock").exists());
            for i in 0..3 { let s = backup_now(&desk).await; println!("try {i}: last_at={:?} err={:?}", s.last_at, s.last_error); }
        }

        /// First upload to an empty repository fails, then nothing changes.
        #[tokio::test(flavor = "multi_thread")]
        async fn p02_failed_first_push_then_success_without_push() {
            use std::os::unix::fs::PermissionsExt;
            let _turn = TURN.lock().await;
            let t = tempfile::tempdir().unwrap();
            let bare = github(t.path());
            let desk = computer(t.path(), "desktop", &bare, false, 3);
            let hook = bare.join("hooks/pre-receive");
            put(&hook, "#!/bin/sh\nexit 1\n"); fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
            let s = backup_now(&desk).await;
            println!("1: last_at={:?} err={:?}", s.last_at, s.last_error);
            fs::remove_file(&hook).unwrap();
            let s = backup_now(&desk).await;
            println!("2: last_at={:?} err={:?} commit={:?}", s.last_at, s.last_error, s.last_commit);
            println!("problem: {:?}", problem(&s, &Settings { backup_hours: 24, ..desk.settings() }, false, crate::store::now_ms()));
            println!("refs on GitHub: {:?}", sh(&bare, &["for-each-ref"]));
            println!("list: {}", list(&desk).await.unwrap().len());
        }

        /// The old Council committed a council.db GitHub refuses; the repository is still empty.
        #[tokio::test(flavor = "multi_thread")]
        async fn p03_old_oversize_commit_empty_repo() {
            use std::os::unix::fs::PermissionsExt;
            let _turn = TURN.lock().await;
            let t = tempfile::tempdir().unwrap();
            let bare = github(t.path());
            let desk = computer(t.path(), "desktop", &bare, false, 3);
            let d = repo_dir(&desk.paths);
            fs::File::create(d.join("council.db")).unwrap().set_len(101 * 1024 * 1024).unwrap();
            sh(&d, &["add", "-A"]); sh(&d, &["-c", "user.name=t", "-c", "user.email=t@l", "commit", "-q", "-m", "Backup from desktop, old"]);
            let hook = bare.join("hooks/pre-receive");
            put(&hook, "#!/bin/sh\nwhile read o n r; do git rev-list --objects $n --not --all | cut -d' ' -f1 | git cat-file --batch-check='%(objectsize)' | awk '$1>104857600{b=1} END{exit b}' || { echo 'GH001: Large files detected' >&2; exit 1; }; done\n");
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
            for i in 0..2 { let s = backup_now(&desk).await; println!("try {i}: last_at={:?} err={:?}", s.last_at, s.last_error); }
            // And with another computer's small backup there (Justin's case).
            let small = computer(t.path(), "laptop", &bare, false, 0);
            println!("laptop: {:?}", backup_now(&small).await.last_error);
            let s = backup_now(&desk).await; println!("with a backup on GitHub: last_at={:?} err={:?}", s.last_at, s.last_error);
        }

        /// The user picks a new, empty repository.
        #[tokio::test(flavor = "multi_thread")]
        async fn p04_new_empty_repo() {
            let _turn = TURN.lock().await;
            let t = tempfile::tempdir().unwrap();
            let bare = github(t.path());
            let desk = computer(t.path(), "desktop", &bare, false, 3);
            assert_eq!(backup_now(&desk).await.last_error, None);
            let second = t.path().join("second.git"); fs::create_dir_all(&second).unwrap();
            sh(&second, &["init", "-q", "--bare", "-b", "main"]); sh(&second, &["config", "uploadpack.allowFilter", "true"]);
            let d = repo_dir(&desk.paths);
            sh(&d, &["config", &format!("url.file://{}.insteadOf", second.display()), "https://github.com/me/second.git"]);
            desk.settings.write().unwrap().backup_repo = "me/second".into();
            println!("repo now: {}", desk.settings().backup_repo);
            let s = backup_now(&desk).await;
            println!("last_at={:?} err={:?}", s.last_at.is_some(), s.last_error);
            println!("refs in the new repository: {:?}", sh(&second, &["for-each-ref"]));
            println!("list for the new repository: {:?}", list(&desk).await.map(|l| l.len()));
        }

        /// A git worktree or submodule in a project's files: `.git` is a file there.
        #[tokio::test(flavor = "multi_thread")]
        async fn p05_worktree_in_files() {
            let _turn = TURN.lock().await;
            let t = tempfile::tempdir().unwrap();
            let bare = github(t.path());
            let desk = computer(t.path(), "desktop", &bare, false, 3);
            let files = desk.paths.projects().join("p/files");
            let main = t.path().join("elsewhere"); fs::create_dir_all(&main).unwrap();
            sh(&main, &["init", "-q", "-b", "main"]); put(&main.join("a.txt"), "a"); sh(&main, &["add", "-A"]);
            sh(&main, &["-c", "user.name=t", "-c", "user.email=t@l", "commit", "-q", "-m", "a"]);
            fs::create_dir_all(&files).unwrap();
            sh(&main, &["worktree", "add", "-q", files.join("site").to_str().unwrap()]);
            put(&files.join("site/my-notes.md"), "the only copy"); put(&files.join("plain/b"), "b");
            let s = backup_now(&desk).await;
            println!("err={:?} files={} skipped={:?} left_out={:?}", s.last_error, s.files, s.skipped, s.left_out);
            for l in tree(&bare).lines().filter(|l| l.contains("data/")) { println!("  {l}"); }
            // restore
            prepare_restore(&desk, s.last_commit.as_deref().unwrap_or("0000000")).await.unwrap();
            apply_pending(&desk.paths).unwrap();
            println!("after restore my-notes.md: {}", files.join("site/my-notes.md").exists());
        }

        fn pend(p: &Paths, text: &str) {
            let pend = pending_dir(p);
            put(&pend.join("council.db"), text); put(&pend.join("settings.toml"), ""); put(&pend.join(".sync"), "");
        }

        /// Power is lost halfway through a start-up sync pull.
        #[test]
        fn p06_pull_cut_off_then_again() {
            for stop in ["after moving aside", "after the database came in"] {
                let t = tempfile::tempdir().unwrap();
                let p = Paths::under(t.path()); p.ensure().unwrap();
                Settings::default().save(&p.settings_file()).unwrap();
                put(&p.db(), "old db");
                let video = p.projects().join("p/files/video.mp4"); put(&video, "never backed up");
                save_state(&p, &BackupState { left_out: vec!["data/projects/p/files/video.mp4".into()], base: Some("aaaaaaaa".into()), ..Default::default() });
                pend(&p, "new db");
                // What apply_pending has done at that point:
                let keep = p.data.join("before-sync");
                fs::create_dir_all(keep.join("projects/p")).unwrap();
                fs::rename(p.db(), keep.join("council.db")).unwrap();
                fs::rename(p.projects().join("p/files"), keep.join("projects/p/files")).unwrap();
                if stop.starts_with("after the") { fs::rename(pending_dir(&p).join("council.db"), p.db()).unwrap(); }
                println!("{stop}: next start -> {:?}", apply_pending(&p).map(|o| o.is_some()));
                if stop.starts_with("after the") { pend(&p, "new db"); println!("  and the pull it then makes again -> {:?}", apply_pending(&p).map(|o| o.is_some())); }
                let found = std::process::Command::new("grep").args(["-rl", "never backed up"]).arg(t.path()).output().unwrap();
                println!("  the video is now in: {:?}", String::from_utf8_lossy(&found.stdout));
            }
        }

        /// Files the backup never had, over two start-up pulls.
        #[test]
        fn p07_two_pulls() {
            let t = tempfile::tempdir().unwrap();
            let p = Paths::under(t.path()); p.ensure().unwrap();
            Settings { backup_media: false, ..Settings::default() }.save(&p.settings_file()).unwrap();
            put(&p.db(), "old db");
            put(&p.projects().join("p/visuals/v.png"), "KEEPME visual, media backup off");
            put(&p.projects().join("p/files/added-by-hand.txt"), "KEEPME added since the last backup");
            for i in 1..=2 {
                pend(&p, "new db"); apply_pending(&p).unwrap();
                let found = std::process::Command::new("grep").args(["-rlE", "KEEPME"]).arg(t.path()).output().unwrap();
                println!("after pull {i}: {:?}", String::from_utf8_lossy(&found.stdout));
            }
        }

        /// A file became a folder, and the other way round.
        #[tokio::test(flavor = "multi_thread")]
        async fn p08_file_becomes_folder() {
            let _turn = TURN.lock().await;
            for back in [false, true] {
                let t = tempfile::tempdir().unwrap();
                let bare = github(t.path());
                let desk = computer(t.path(), "desktop", &bare, false, 3);
                let f = desk.paths.projects().join("p/files/notes");
                if back { put(&f.join("a"), "a") } else { put(&f, "a") }
                assert_eq!(backup_now(&desk).await.last_error, None);
                if back { fs::remove_dir_all(&f).unwrap(); put(&f, "b") } else { fs::remove_file(&f).unwrap(); put(&f.join("a"), "b") }
                for i in 0..2 { println!("folder->file {back}, try {i}: {:?}", backup_now(&desk).await.last_error); }
            }
        }

        /// Start-up on a large computer that never synced, with a tiny backup on GitHub.
        #[tokio::test(flavor = "multi_thread")]
        async fn p09_start_up_question() {
            let _turn = TURN.lock().await;
            let t = tempfile::tempdir().unwrap();
            let bare = github(t.path());
            let small = computer(t.path(), "laptop", &bare, false, 1);
            assert_eq!(backup_now(&small).await.last_error, None);
            let big = computer(t.path(), "desktop", &bare, true, 20);
            let s = backup_now(&big).await;
            println!("asked while running: {:?}", s.conflict);
            sync_on_start(&big.paths, &big.settings()).unwrap();
            println!("after a restart:     {:?}", load_state(&big.paths).conflict);
        }

        /// An empty Council on another computer is the newest; this one is unchanged and small, but not empty.
        #[tokio::test(flavor = "multi_thread")]
        async fn p10_empty_replaces_small() {
            let _turn = TURN.lock().await;
            let t = tempfile::tempdir().unwrap();
            let bare = github(t.path());
            let desk = computer(t.path(), "desktop", &bare, true, 1);
            desk.store.conn().execute("DELETE FROM thread_items WHERE rowid>5", []).unwrap();
            assert_eq!(backup_now(&desk).await.last_error, None);
            let new = computer(t.path(), "laptop", &bare, false, 0);
            let s = backup_now(&new).await; println!("empty laptop, not syncing, backs up: err={:?} conflict={:?}", s.last_error, s.conflict);
            let (p, set) = (desk.paths.clone(), desk.settings()); drop(desk);
            println!("before: {}", Contents::of_file(&p.db()).unwrap());
            println!("{:?}", sync_on_start(&p, &set));
            println!("after:  {} knowledge={} conflict={:?}", Contents::of_file(&p.db()).unwrap(), rusqlite::Connection::open(p.db()).unwrap().query_row("SELECT count(*) FROM knowledge", [], |r| r.get::<_, i64>(0)).unwrap(), load_state(&p).conflict.is_some());
        }

        /// A backup by an older Council, on top of a new one: is it marked, and what does a new computer get?
        #[tokio::test(flavor = "multi_thread")]
        async fn p11_older_laptop_on_top() {
            let _turn = TURN.lock().await;
            let t = tempfile::tempdir().unwrap();
            let bare = github(t.path());
            let desk = computer(t.path(), "desktop", &bare, false, 20);
            assert_eq!(backup_now(&desk).await.last_error, None);
            let other = t.path().join("older");
            sh(t.path(), &["clone", "-q", bare.to_str().unwrap(), other.to_str().unwrap()]);
            fs::remove_dir_all(other.join("db")).unwrap();
            crate::store::Store::open(&t.path().join("s.db")).unwrap().snapshot_to(&other.join("council.db")).unwrap();
            sh(&other, &["add", "-A"]); sh(&other, &["-c", "user.name=t", "-c", "user.email=t@l", "commit", "-q", "-m", "Backup from laptop, 1"]);
            sh(&other, &["push", "-q", "origin", "HEAD:main"]);
            for b in list(&desk).await.unwrap() { println!("{} much_less={}", b.message, b.much_less); }
            desk.store.conn().execute("UPDATE projects SET name='Changed'", []).unwrap();
            println!("desktop next: {:?}", backup_now(&desk).await.last_error);
            println!("{}", list(&desk).await.unwrap()[0].message);
        }

        /// An unreadable file in a project, as another user left it. (Skips itself for root.)
        #[tokio::test(flavor = "multi_thread")]
        async fn p12_odd_names() {
            use std::os::unix::ffi::OsStrExt;
            let _turn = TURN.lock().await;
            let t = tempfile::tempdir().unwrap();
            let bare = github(t.path());
            let desk = computer(t.path(), "desktop", &bare, false, 3);
            let files = desk.paths.projects().join("p/files");
            put(&files.join(std::ffi::OsStr::from_bytes(b"caf\xe9.txt")), "latin-1 name");
            put(&files.join("ok.txt"), "ok");
            std::os::unix::fs::symlink("ok.txt", files.join("link")).unwrap();
            let s = backup_now(&desk).await;
            println!("err={:?} files={} skipped={:?}", s.last_error, s.files, s.skipped);
            for l in tree(&bare).lines().filter(|l| l.contains("data/")) { println!("  {l}"); }
        }

        /// A restore the user chose fails after the database was moved aside; Council starts anyway; restarted in the same minute.
        #[test]
        fn p13_failed_restore_then_restart() {
            let t = tempfile::tempdir().unwrap();
            let p = Paths::under(t.path()); p.ensure().unwrap();
            Settings::default().save(&p.settings_file()).unwrap();
            put(&p.db(), "THE OLD DATABASE");
            put(&pending_dir(&p).join("council.db"), "backup"); put(&pending_dir(&p).join("settings.toml"), "");
            // Something in the way of moving the files aside: a folder that already has that name.
            let stamp = crate::store::now_ms() / 1000;
            let keep = p.data.join(format!("before-restore-{}", chrono_like(stamp * 1000).replace([' ', ':'], "-")));
            put(&p.data.join("artifacts/a"), "x"); put(&keep.join("artifacts"), "in the way");
            println!("1: {:?}", apply_pending(&p));
            println!("database there when Council opens: {}", p.db().exists());
            put(&p.db(), "a new empty database"); // Store::open
            fs::remove_file(keep.join("artifacts")).unwrap();
            println!("2: {:?}", apply_pending(&p));
            let found = std::process::Command::new("grep").args(["-rl", "THE OLD DATABASE"]).arg(t.path()).output().unwrap();
            println!("old database now in: {:?}", String::from_utf8_lossy(&found.stdout));
        }

        /// As p01, with files that take git a while, killed at several moments.
        #[tokio::test(flavor = "multi_thread")]
        async fn q01_cut_off_during_git_add() {
            use std::io::Read;
            let _turn = TURN.lock().await;
            for ms in [150u64, 600] {
                let t = tempfile::tempdir().unwrap();
                let bare = github(t.path());
                let desk = computer(t.path(), "desktop", &bare, false, 3);
                let f = desk.paths.projects().join("p/files"); fs::create_dir_all(&f).unwrap();
                for i in 0..5 { let mut b = vec![]; fs::File::open("/dev/urandom").unwrap().take(80_000_000).read_to_end(&mut b).unwrap(); fs::write(f.join(format!("{i}")), b).unwrap(); }
                let d = repo_dir(&desk.paths);
                tokio::task::block_in_place(|| export(&desk, &d)).unwrap();
                let mut ch = std::process::Command::new("git").arg("-C").arg(&d).args(["add", "-A", "-f"]).spawn().unwrap();
                std::thread::sleep(Duration::from_millis(ms));
                println!("still running when killed: {}", ch.try_wait().unwrap().is_none());
                ch.kill().unwrap(); ch.wait().unwrap();
                println!("index.lock left: {}", d.join(".git/index.lock").exists());
                for i in 0..2 { let s = backup_now(&desk).await; println!("{ms} ms, try {i}: last_at={:?} err={:?}", s.last_at, s.last_error.map(|e| e.lines().next().unwrap_or("").to_string())); }
            }
        }

        /// A new empty repository, when the old one also held another computer's backups.
        #[tokio::test(flavor = "multi_thread")]
        async fn q02_new_repo_after_two_computers() {
            let _turn = TURN.lock().await;
            let t = tempfile::tempdir().unwrap();
            let bare = github(t.path());
            let small = computer(t.path(), "laptop", &bare, false, 1);
            put(&small.paths.projects().join("p/files/laptop.txt"), "laptop only");
            assert_eq!(backup_now(&small).await.last_error, None);
            let desk = computer(t.path(), "desktop", &bare, false, 5);
            assert_eq!(backup_now(&desk).await.last_error, None);
            let second = t.path().join("second.git"); fs::create_dir_all(&second).unwrap();
            sh(&second, &["init", "-q", "--bare", "-b", "main"]); sh(&second, &["config", "uploadpack.allowFilter", "true"]);
            sh(&repo_dir(&desk.paths), &["config", &format!("url.file://{}.insteadOf", second.display()), "https://github.com/me/second.git"]);
            desk.settings.write().unwrap().backup_repo = "me/second".into();
            for i in 0..2 { let s = backup_now(&desk).await; println!("try {i}: err={:?}", s.last_error); }
            println!("refs in the new repository: {:?}", sh(&second, &["for-each-ref"]));
            println!("fsck: {:?}", std::process::Command::new("git").arg("-C").arg(&second).args(["fsck", "--connectivity-only"]).output().map(|o| (o.status.success(), String::from_utf8_lossy(&o.stderr).lines().take(3).collect::<Vec<_>>().join(";"))));
        }

        /// A start-up pull into a clone an older Council made: no .git/info/attributes yet.
        #[tokio::test(flavor = "multi_thread")]
        async fn q03_start_up_pull_changes_bytes() {
            let _turn = TURN.lock().await;
            let t = tempfile::tempdir().unwrap();
            let bare = github(t.path());
            let desk = computer(t.path(), "desktop", &bare, false, 5);
            let f = desk.paths.projects().join("p/files/k");
            put(&f.join(".gitattributes"), "*.txt text eol=crlf\n"); put(&f.join("a.txt"), "a\nb\n");
            assert_eq!(backup_now(&desk).await.last_error, None);
            let lap = computer(t.path(), "laptop", &bare, true, 0);
            let (p, set) = (lap.paths.clone(), lap.settings()); drop(lap);
            save_state(&p, &BackupState { base: Some("aaaaaaaa".into()), ..Default::default() });
            println!("{:?}", sync_on_start(&p, &set));
            println!("a.txt on the laptop: {:?}", fs::read_to_string(p.projects().join("p/files/k/a.txt")));
        }

        /// The real sizes: about 8 GB of raw output here, a tiny backup from a laptop on GitHub.
        #[tokio::test(flavor = "multi_thread")]
        #[ignore]
        async fn q04_eight_gigabytes() {
            let _turn = TURN.lock().await;
            let t = tempfile::tempdir_in("/home/user/probe").unwrap();
            let bare = github(t.path());
            let small = computer(t.path(), "laptop", &bare, false, 1);
            assert_eq!(backup_now(&small).await.last_error, None);
            let desk = computer(t.path(), "desktop", &bare, false, 3335);
            let at = std::time::Instant::now();
            desk.store.conn().execute_batch("PRAGMA synchronous=OFF; WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<3900000)
                INSERT INTO events(owner_kind,owner_id,seq,ts,raw) SELECT 'thread','t'||(1+i%3335),100+i,i,'{\"type\":\"item.completed\",\"text\":\"'||hex(randomblob(950))||'\"}' FROM n;
                PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
            println!("made {} MB in {:?}", fs::metadata(desk.paths.db()).unwrap().len() / 1_000_000, at.elapsed());
            let at = std::time::Instant::now();
            let s = backup_now(&desk).await;
            println!("first backup {:?}: err={:?} conflict={} bytes={}", at.elapsed(), s.last_error, s.conflict.is_some(), s.bytes);
            println!("remote: {}", sh(&bare, &["count-objects", "-vH"]).replace('\n', " "));
            println!("largest file: {:?}", sh(&bare, &["ls-tree", "-r", "-l", "main"]).lines().filter_map(|l| l.split_whitespace().nth(3)?.parse::<u64>().ok()).max());
            desk.store.conn().execute("INSERT INTO thread_items(id,thread_id,kind,text,created_at) VALUES('new','t1','user','one more',5)", []).unwrap();
            let at = std::time::Instant::now();
            println!("second {:?}: {:?}", at.elapsed(), backup_now(&desk).await.last_error);
            println!("  took {:?}", at.elapsed());
            let lap = computer(t.path(), "new-laptop", &bare, false, 0);
            let l = list(&lap).await.unwrap();
            for b in &l { println!("{} much_less={}", b.message, b.much_less); }
            let at = std::time::Instant::now();
            prepare_restore(&lap, &l[0].commit).await.unwrap();
            let p = lap.paths.clone(); drop(lap); apply_pending(&p).unwrap().unwrap();
            println!("restored in {:?}, same: {}", at.elapsed(), Contents::of_file(&p.db()).unwrap() == Contents::of(&desk.store.conn()).unwrap());
        }
    }
}
