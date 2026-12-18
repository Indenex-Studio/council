//! Backups of Council's own data to a private GitHub repo the user picks (Settings → Backup).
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

/// Settings as backed up: shared tools' environment values blanked.
fn redacted_settings(s: &Settings) -> Settings {
    let mut s = s.clone();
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

const README: &str = "# Council backup\n\nMade by Council (Settings → Backup). Restore from Council: Settings → Backup → Restore.\n\n* `council.db`: the database (chats, projects, threads, decisions, Knowledge).\n* `settings.toml`: settings, with shared tools' environment values left blank.\n* `data/`: each project's files, visuals and artifacts.\n\nKeep this repository private.\n";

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
    let mut s = load_state(&st.paths);
    match run_backup(st).await {
        Ok((commit, files, bytes, skipped)) => {
            s.last_at = Some(crate::store::now_ms());
            if commit.is_some() {
                s.last_commit = commit;
            }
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
    // Build on whatever is on GitHub (another computer may have backed up too).
    if has_ref(st, &d, "refs/remotes/origin/main").await {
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
    git(st, &d, &["-c", "user.name=Council backup", "-c", "user.email=council-backup@localhost", "commit", "-q", "-m", &format!("Backup {when}")], false).await?;
    git(st, &d, &["push", "-q", "origin", "HEAD:refs/heads/main"], true).await?;
    let sha = git(st, &d, &["rev-parse", "HEAD"], false).await?.trim().to_string();
    Ok((Some(sha), files, bytes, skipped))
}

/// "2026-12-18 14:05 UTC" without pulling in a date crate.
fn chrono_like(ms: i64) -> String {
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

/// At start-up, before the database opens: swap a pending restore in. The data it replaces is kept.
pub fn apply_pending(paths: &Paths) -> Result<Option<PathBuf>> {
    let pending = pending_dir(paths);
    if !pending.join("council.db").exists() {
        return Ok(None);
    }
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let keep = paths.data.join(format!("before-restore-{}", chrono_like(stamp as i64 * 1000).replace([' ', ':'], "-")));
    fs::create_dir_all(&keep)?;
    // Current data aside.
    for f in ["council.db", "council.db-wal", "council.db-shm"] {
        move_if_exists(&paths.data.join(f), &keep.join(f))?;
    }
    let old_settings = Settings::load(&paths.settings_file()).unwrap_or_default();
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
    if let Ok(mut s) = Settings::load(&pending.join("settings.toml")) {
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
        s.save(&paths.settings_file())?;
    }
    move_if_exists(&pending.join("data/artifacts"), &paths.data.join("artifacts"))?;
    for e in fs::read_dir(pending.join("data/projects")).into_iter().flatten().flatten() {
        for part in PROJECT_PARTS {
            move_if_exists(&e.path().join(part), &paths.projects().join(e.file_name()).join(part))?;
        }
    }
    let from = fs::read_to_string(pending.join(".from")).unwrap_or_default();
    fs::remove_dir_all(&pending)?;
    let mut s = load_state(paths);
    s.restored_from = Some(format!("{} (your previous data is in {})", from.trim().chars().take(10).collect::<String>(), keep.display()));
    save_state(paths, &s);
    Ok(Some(keep))
}

/// Back up on the schedule in Settings → Backup.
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
}
