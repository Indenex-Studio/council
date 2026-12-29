//! Backups of Council's own data to a private GitHub repo the user picks (Settings → GitHub and backup).
//!
//! What goes in: a consistent snapshot of the database (`VACUUM INTO`: chats, projects, threads,
//! decisions, Knowledge…), settings.toml with the shared tools' environment values blanked (they can
//! hold API keys), and each project's files, visuals and artifacts. What never goes in: the CLIs'
//! sign-in folders, chat-seat folders, worktrees and the app itself. Files over 95 MB are skipped
//! (GitHub refuses them) and listed.
//!
//! Council keeps a local clone (data/backup/repo), mirrors the data into it, commits and pushes with
//! the `gh` sign-in (the same credential helper as worker branches). It refuses to push to a repo that
//! isn't private. Each backup is a commit, so any earlier one can be restored.
//!
//! Restore checks a backup out into data/restore-pending and restarts Council; at start-up, before
//! the database opens, the current data moves to data/before-restore-<time> and the backup takes its
//! place. Blanked environment values are filled back in from the current settings.
//!
//! What Council may do without asking (`auto_approve`, `github_confirm_writes`) is decided on each
//! computer: backups carry the defaults instead of the choice made here, and a restore or sync never
//! changes it, whatever the backup says.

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
/// Project sub-folders that are the user's data (worktrees, scratch and launchers are not).
const PROJECT_PARTS: &[&str] = &["files", "visuals", "artifacts"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BackupState {
    pub last_at: Option<i64>,
    pub last_commit: Option<String>,
    pub last_error: Option<String>,
    /// Files left out because they are too large for GitHub.
    pub skipped: Vec<String>,
    pub files: usize,
    pub bytes: u64,
    /// Set at start-up when a restore was applied.
    pub restored_from: Option<String>,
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
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupEntry {
    pub commit: String,
    pub at: i64,
    pub message: String,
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
    let out = tokio::time::timeout(Duration::from_secs(900), c.output()).await.context("git took too long")??;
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
    // An empty repo has no main yet; that's fine.
    let _ = git(st, &d, &["fetch", "-q", "--filter=blob:none", "origin", "main"], true).await;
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

/// Mirror `src` into `dst`: copy new or changed files, return the relative paths kept.
fn mirror(src: &Path, dst: &Path, rel: &str, kept: &mut HashSet<PathBuf>, skipped: &mut Vec<String>, stats: &mut (usize, u64)) -> Result<()> {
    let Ok(rd) = fs::read_dir(src) else { return Ok(()) };
    for e in rd.flatten() {
        let ft = e.file_type()?;
        let name = e.file_name();
        let r = format!("{rel}/{}", name.to_string_lossy());
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            mirror(&e.path(), &dst.join(&name), &r, kept, skipped, stats)?;
            continue;
        }
        let meta = e.metadata()?;
        if meta.len() > MAX_FILE {
            skipped.push(format!("{r} ({} MB)", meta.len() / 1_048_576));
            continue;
        }
        let to = dst.join(&name);
        let same = fs::metadata(&to).ok().map(|m| m.len() == meta.len() && m.modified().ok() >= meta.modified().ok()).unwrap_or(false);
        if !same {
            fs::create_dir_all(dst)?;
            fs::copy(e.path(), &to)?;
        }
        kept.insert(PathBuf::from(&r));
        stats.0 += 1;
        stats.1 += meta.len();
    }
    Ok(())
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

const README: &str = "# Council backup\n\nMade by Council (Settings → GitHub and backup). Restore from Council: Settings → GitHub and backup → Restore.\n\n* `council.db`: the database (chats, projects, threads, decisions, Knowledge).\n* `settings.toml`: settings, with shared tools' environment values left blank and approval choices left at the defaults.\n* `data/`: each project's files, visuals and artifacts.\n\nKeep this repository private.\n";

/// Write the data into the clone. Returns (files, bytes, skipped).
fn export(st: &AppState, d: &Path) -> Result<(usize, u64, Vec<String>)> {
    let mut kept = HashSet::new();
    let mut skipped = vec![];
    let mut stats = (0usize, 0u64);
    let include_media = st.settings().backup_media;

    let tmp = d.join("council.db.tmp");
    let _ = fs::remove_file(&tmp);
    st.store.snapshot_to(&tmp)?;
    fs::rename(&tmp, d.join("council.db"))?;
    kept.insert("council.db".into());

    fs::write(d.join("settings.toml"), toml::to_string_pretty(&redacted_settings(&st.settings()))?)?;
    kept.insert("settings.toml".into());
    fs::write(d.join("README.md"), README)?;
    kept.insert("README.md".into());

    for e in fs::read_dir(st.paths.projects()).into_iter().flatten().flatten() {
        let id = e.file_name().to_string_lossy().into_owned();
        for part in PROJECT_PARTS {
            if *part == "visuals" && !include_media {
                continue;
            }
            mirror(&e.path().join(part), &d.join("data/projects").join(&id).join(part), &format!("data/projects/{id}/{part}"), &mut kept, &mut skipped, &mut stats)?;
        }
    }
    mirror(&st.paths.data.join("artifacts"), &d.join("data/artifacts"), "data/artifacts", &mut kept, &mut skipped, &mut stats)?;
    prune(d, d, &kept)?;
    Ok((stats.0 + 2, stats.1, skipped))
}

/// Back up now. Returns the new state (with an error message rather than Err for backup failures).
pub async fn backup_now(st: &AppState) -> BackupState {
    let Ok(_g) = running().try_lock() else {
        let mut s = load_state(&st.paths);
        s.running = true;
        return s;
    };
    emit(st);
    // (State is re-read afterwards: the backup itself may record a sync conflict.)
    let result = run_backup(st).await;
    let mut s = load_state(&st.paths);
    match result {
        Ok((commit, files, bytes, skipped)) => {
            s.last_at = Some(crate::store::now_ms());
            if commit.is_some() {
                s.last_commit = commit.clone();
            }
            // What's on GitHub now matches this computer.
            if let Some(c) = commit.or_else(|| s.base.clone().or(s.last_commit.clone())) {
                s.base = Some(c);
            }
            s.dirty = false;
            s.conflict = None;
            s.last_error = None;
            (s.files, s.bytes, s.skipped) = (files, bytes, skipped);
        }
        Err(e) => s.last_error = Some(format!("{e:#}")),
    }
    save_state(&st.paths, &s);
    drop(_g);
    emit(st);
    s
}

async fn run_backup(st: &AppState) -> Result<(Option<String>, usize, u64, Vec<String>)> {
    let repo = st.settings().backup_repo.trim().to_string();
    if repo.is_empty() {
        bail!("Pick a private GitHub repository first");
    }
    check_private(st, &repo).await?;
    let d = ensure_clone(st, &repo).await?;
    let remote = if has_ref(st, &d, "refs/remotes/origin/main").await { Some(git(st, &d, &["rev-parse", "origin/main"], false).await?.trim().to_string()) } else { None };
    // Syncing: never bury another computer's newer data under this one's.
    if st.settings().sync {
        let s = load_state(&st.paths);
        if let Some(r) = &remote {
            if s.base.as_deref() != Some(r.as_str()) {
                let message = git(st, &d, &["log", "-1", "--format=%s", r], false).await.unwrap_or_default().trim().to_string();
                let mut s = s;
                s.conflict = Some(SyncConflict { commit: r.clone(), message, first: s.base.is_none() });
                save_state(&st.paths, &s);
                bail!("Your other computer saved newer data. Choose which to keep (Settings → GitHub and backup).");
            }
        }
    }
    // Build on whatever is on GitHub.
    if remote.is_some() {
        git(st, &d, &["reset", "-q", "--soft", "origin/main"], false).await?;
    }
    let dd = d.clone();
    let (files, bytes, skipped) = {
        let st2: &AppState = st;
        // Copying is blocking work; it's bounded by the data size and runs once per backup.
        tokio::task::block_in_place(|| export(st2, &dd))?
    };
    git(st, &d, &["add", "-A"], false).await?;
    let changed = git(st, &d, &["diff", "--cached", "--quiet"], false).await.is_err() || !has_ref(st, &d, "HEAD").await;
    if !changed {
        return Ok((None, files, bytes, skipped));
    }
    let when = chrono_like(crate::store::now_ms());
    let device = device_name(&st.settings());
    git(st, &d, &["-c", &format!("user.name=Council on {device}"), "-c", "user.email=council-backup@localhost", "commit", "-q", "-m", &format!("Backup from {device}, {when}")], false).await?;
    git(st, &d, &["push", "-q", "origin", "HEAD:refs/heads/main"], true).await?;
    let sha = git(st, &d, &["rev-parse", "HEAD"], false).await?.trim().to_string();
    Ok((Some(sha), files, bytes, skipped))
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
    let out = git(st, &d, &["log", "-n", "200", "--format=%H%x09%ct%x09%s", "origin/main"], false).await?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let mut p = l.splitn(3, '\t');
            Some(BackupEntry { commit: p.next()?.into(), at: p.next()?.parse::<i64>().ok()? * 1000, message: p.next().unwrap_or("").into() })
        })
        .collect())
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
    if !tmp.join("council.db").exists() {
        let _ = fs::remove_dir_all(&tmp);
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
    if is_sync {
        let _ = fs::remove_dir_all(&keep);
    }
    fs::create_dir_all(&keep)?;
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
        s.conflict = Some(SyncConflict { commit: remote, message, first: s.base.is_none() });
        save_state(paths, &s);
        return Ok(());
    }
    let tmp = paths.data.join("restore-pending.tmp");
    let _ = fs::remove_dir_all(&tmp);
    crate::paths::private_dir(&tmp)?;
    let wt = format!("--work-tree={}", tmp.display());
    git_blocking(&d, helper.as_deref(), &[&wt, "restore", "--source", &remote, "--worktree", "--", ":/"], 120)?;
    if !tmp.join("council.db").exists() {
        let _ = fs::remove_dir_all(&tmp);
        bail!("the newest sync has no database in it");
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
}
