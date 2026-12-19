//! Cloud workers: Codex cloud tasks. They run in OpenAI's cloud environment for the repo (its CPU and
//! memory, not this computer's), push their branch to GitHub, and Council reviews and opens the PR
//! from that branch.
//!
//! Council starts each task from a small "launcher" clone of the project's GitHub repo, kept on the
//! selected starting branch, so the cloud task starts from what's on GitHub (never from an unpushed local
//! branch). Verified with codex-cli 0.178: `codex exec --cloud --json` streams the task;
//! `codex exec resume --cloud <id> <message>` sends a follow-up once the task is idle ("remote thread
//! already has an active turn" while it isn't); the stream can end while the cloud workspace boots
//! ("Cloud stream ended") with the task still running.

use super::{Project, Thread};
use crate::state::AppState;
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn launcher_dir(st: &AppState, project_id: &str) -> PathBuf {
    st.paths.data.join("projects").join(project_id).join("cloud-launches")
}

fn gh_helper(st: &AppState) -> Result<String> {
    let gh = crate::github::gh_program(st)?;
    Ok(format!("credential.helper=!{} auth git-credential", gh.display()))
}

async fn run(args: Vec<String>, cwd: Option<PathBuf>) -> Result<String> {
    let mut c = tokio::process::Command::new("git");
    if let Some(d) = &cwd {
        c.arg("-C").arg(d);
    }
    let out = c.args(&args).env("GIT_TERMINAL_PROMPT", "0").stdin(std::process::Stdio::null()).output().await?;
    if !out.status.success() {
        bail!("git {} failed: {}", args.iter().find(|a| !a.starts_with('-') && !a.contains('=')).cloned().unwrap_or_default(), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

// Council creates HTTPS clones. Check Git's effective URLs (including rewrites)
// and reject extra destinations. Never include a cached URL in diagnostics.
async fn matches_origin(dir: &Path, repo: &str) -> bool {
    for path in [dir.to_owned(), dir.join(".git")] {
        if !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return false;
        }
    }
    for push in [false, true] {
        let mut args = vec!["--git-dir=.git".into(), "remote".into(), "get-url".into(), "--all".into()];
        if push {
            args.push("--push".into());
        }
        args.push("origin".into());
        let Ok(urls) = run(args, Some(dir.to_owned())).await else { return false };
        let url = urls.strip_suffix('\n').unwrap_or(&urls);
        let url = url.to_ascii_lowercase();
        let Some(path) = ["https://github.com/", "git@github.com:", "ssh://git@github.com/"]
            .iter()
            .find_map(|prefix| url.strip_prefix(*prefix))
        else {
            return false;
        };
        if !path.eq_ignore_ascii_case(&format!("{repo}.git")) && !path.eq_ignore_ascii_case(repo) {
            return false;
        }
    }
    true
}

/// Each launch owns its checkout until the last cloud turn exits. No other
/// worker or concurrent reconnect can move this HEAD after it was recorded.
pub async fn prepare_launcher(st: &AppState, project: &Project, branch: &str, pin: Option<&str>) -> Result<(Arc<tempfile::TempDir>, String)> {
    let repo = project.github_repo.as_deref().context("Cloud workers need a GitHub repo")?;
    crate::github::check_repo(repo)?;
    anyhow::ensure!(!repo.split('/').any(|p| matches!(p, "." | "..")), "Invalid GitHub repository");
    let root = launcher_dir(st, &project.id);
    let dir = new_launcher(&root, repo).await?;
    let sha = checkout(dir.path(), branch, pin, "origin", &gh_helper(st)?).await?;
    Ok((dir, sha))
}

async fn new_launcher(root: &Path, repo: &str) -> Result<Arc<tempfile::TempDir>> {
    std::fs::create_dir_all(root)?;
    let dir = Arc::new(tempfile::tempdir_in(root)?);
    let cwd = Some(dir.path().to_owned());
    run(vec!["init".into(), "-q".into()], cwd.clone()).await?;
    run(vec!["remote".into(), "add".into(), "origin".into(), format!("https://github.com/{repo}.git")], cwd).await?;
    anyhow::ensure!(matches_origin(dir.path(), repo).await, "Cannot verify the cloud launcher for {repo}");
    Ok(dir)
}

async fn checkout(dir: &Path, branch: &str, pin: Option<&str>, source: &str, helper: &str) -> Result<String> {
    anyhow::ensure!(!branch.starts_with('-'), "Invalid cloud starting branch");
    let reference = format!("refs/heads/{branch}");
    let cwd = Some(dir.to_owned());
    run(vec!["check-ref-format".into(), reference.clone()], cwd.clone()).await?;
    if let Some(sha) = pin {
        anyhow::ensure!(super::git::valid_sha(sha), "Invalid cloud starting commit");
    }
    // Fetch the exact object on retry, even if the source branch moved or disappeared.
    let auth = || vec!["-c".to_string(), "credential.helper=".into(), "-c".into(), helper.to_owned()];
    let mut fetch = auth();
    fetch.extend(["fetch", "--quiet", "--depth=1", "--filter=blob:none", source, pin.unwrap_or(&reference)].map(String::from));
    run(fetch, cwd.clone()).await?;
    run(vec!["sparse-checkout".into(), "init".into(), "--cone".into()], cwd.clone()).await?;
    let mut checkout = auth();
    checkout.extend(["checkout", "-q", "-b", branch, "FETCH_HEAD"].map(String::from));
    run(checkout, cwd).await?;
    let sha = super::git::head_sha(dir)?;
    anyhow::ensure!(pin.map_or(true, |p| p == sha) && super::git::current_branch(dir)? == branch, "Cloud launch checkout changed");
    Ok(sha)
}

const NO_SOURCE: &str = "Council lacks the original starting branch or commit. Check Codex for the original task and review the GitHub branch. If no task is running, create a new worker with a chosen starting branch.";

pub const UNCONFIRMED: &str = "The cloud task may already be running. Check Codex before choosing Retry cloud launch. Retrying could create a duplicate task.";

/// None means resume an established session. A fresh launch must atomically
/// reserve the returned generation before starting the process.
pub fn launch_generation(thread: &Thread, confirmed: Option<i64>) -> Result<Option<i64>> {
    anyhow::ensure!(thread.cloud, "Expected a cloud worker");
    anyhow::ensure!(thread.status != "done", "This worker is marked done");
    if thread.session_id.is_some() {
        anyhow::ensure!(confirmed.is_none(), "A session is now available. Use Resume.");
        return Ok(None);
    }
    reconnect_source(thread)?;
    match (thread.cloud_attempt, confirmed) {
        (0, None) => Ok(Some(0)),
        (n, Some(seen)) if n > 0 && seen == n => Ok(Some(n)),
        _ => bail!("{UNCONFIRMED}"),
    }
}

/// A pre-session retry is a new exec, so neither half of its source can be guessed.
/// An established session already has its own cloud checkout (including legacy tasks).
pub fn reconnect_source(thread: &Thread) -> Result<(&str, Option<&str>)> {
    if thread.session_id.is_some() {
        return Ok((thread.base.as_deref().unwrap_or("main"), None));
    }
    let branch = thread.start_branch.as_deref().filter(|s| !s.trim().is_empty()).context(NO_SOURCE)?;
    let sha = thread.start_sha.as_deref().filter(|s| super::git::valid_sha(s) && !s.bytes().all(|b| b == b'0')).context(NO_SOURCE)?;
    Ok((branch, Some(sha)))
}

/// A new cloud task has no earlier context, even when its worker loop is still alive.
pub fn turn_message(session: Option<&str>, brief: &str, message: &str) -> String {
    if session.is_some() {
        message.to_owned()
    } else if message.is_empty() {
        brief.to_owned()
    } else {
        format!("{brief}\n\nFollow-up:\n{message}")
    }
}

/// What a cloud worker is told (its first message, before the task).
pub fn brief(project: &Project, thread: &Thread, rules: &str) -> String {
    let base = thread.base.clone().unwrap_or_else(|| "main".into());
    let branch = thread.branch.clone().unwrap_or_default();
    let start = match thread.start_sha.as_deref() {
        Some(sha) => format!("Start from `{sha}` (PR base `{base}`). If unavailable, stop and report it."),
        None => format!("Original starting commit unknown (PR base `{base}`)."),
    };
    let mut s = format!("You are a cloud worker for Council on the project \"{}\", running in your cloud environment's checkout of the repository.\n", project.name);
    s.push_str(rules);
    if !project.instructions.trim().is_empty() {
        s.push_str(&format!("\nProject instructions:\n{}\n", project.instructions.trim()));
    }
    s.push_str(&format!(
        "\nHow to work:\n- {start} Do all your work on a new branch named exactly `{branch}`.\n- Commit as you finish each step, run the project's builds and tests in your environment, and push the branch to GitHub (`git push origin {branch}`) when you're done (and whenever you have a useful checkpoint).\n- Don't open a pull request: Council opens it after a review. Never merge, never force-push, never push to other branches.\n- Follow the repository's own rules (AGENTS.md, CLAUDE.md or COORDINATION.md) if it has them.\n"
    ));
    if let Some(n) = thread.issue {
        s.push_str(&format!("- This work is for GitHub issue #{n}.\n"));
    }
    s.push_str("- If you need a decision from the user, ask one short question and stop.\n- Finish with a short summary: what changed, how you checked it, the branch you pushed and its last commit.\n\nTask:\n");
    s.push_str(&thread.task);
    s
}

/// The branch's latest commit on GitHub (None if it isn't there yet).
pub async fn remote_head(st: &AppState, project: &Project, thread: &Thread) -> Result<Option<String>> {
    let repo = project.github_repo.clone().context("No GitHub repo")?;
    let branch = thread.branch.clone().context("No branch")?;
    crate::github::branch_head(st, &repo, &branch).await
}

pub fn check_cloud_ok(project: &Project) -> Result<()> {
    if project.github_repo.is_none() {
        bail!("Cloud workers need the project's GitHub repo (Project → Settings)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{ProjectInput, Store};

    use crate::projects::git::{current_branch, git, head_sha, tests::temp_repo};

    async fn fixture_launch(root: &Path, repo: &Path, branch: &str, pin: Option<&str>) -> (Arc<tempfile::TempDir>, String) {
        let dir = new_launcher(root, "fixture/project").await.unwrap();
        git(dir.path(), &["remote", "add", "fixture", repo.to_str().unwrap()]).unwrap();
        let sha = checkout(dir.path(), branch, pin, "fixture", "credential.helper=").await.unwrap();
        (dir, sha)
    }

    #[tokio::test]
    async fn concurrent_launchers_keep_distinct_heads_until_consumed() {
        let repo = temp_repo();
        let r = repo.path();
        let main = head_sha(r).unwrap();
        git(r, &["checkout", "-qb", "continuation"]).unwrap();
        git(r, &["commit", "--allow-empty", "-qm", "continued"]).unwrap();
        let selected = head_sha(r).unwrap();
        let root = tempfile::tempdir().unwrap();
        let ((a, first), (b, second)) = tokio::join!(
            fixture_launch(root.path(), r, "main", None),
            fixture_launch(root.path(), r, "continuation", None)
        );
        assert_ne!(a.path(), b.path());
        assert_eq!((first, second), (main.clone(), selected.clone()));
        // Simulate the delayed consumer reading both checkouts after both prepares.
        assert_eq!(head_sha(a.path()).unwrap(), main);
        assert_eq!(head_sha(b.path()).unwrap(), selected);
        assert_eq!(current_branch(a.path()).unwrap(), "main");
        assert_eq!(current_branch(b.path()).unwrap(), "continuation");
        git(b.path(), &["remote", "set-url", "--push", "origin", "https://github.com/fixture/other.git"]).unwrap();
        assert!(!matches_origin(b.path(), "fixture/project").await);
        drop((a, b));
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn legacy_cloud_recovery_never_substitutes_the_pr_base() {
        let store = crate::store::legacy_queue();
        let mut t = store.thread("legacy-cloud").unwrap();
        assert!(t.cloud && t.start_sha.is_none() && t.start_branch.is_none());
        assert_eq!(t.cloud_attempt, 1);
        let instructions = brief(&store.project(&t.project_id).unwrap(), &t, "");
        assert!(instructions.contains("Original starting commit unknown"));
        assert!(!instructions.contains("Start from `main`"));
        assert_eq!(launch_generation(&t, None).unwrap_err().to_string(), NO_SOURCE);
        assert_eq!(launch_generation(&t, Some(1)).unwrap_err().to_string(), NO_SOURCE);
        t.session_id = Some("existing".into());
        assert_eq!(launch_generation(&t, None).unwrap(), None);
        assert_eq!(reconnect_source(&t).unwrap(), ("main", None));
    }

    #[test]
    fn reservation_survives_reopen_and_only_one_retry_can_consume_confirmation() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("fixture.db");
        let store = Store::open(&path).unwrap();
        let p = store.create_project(&ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        let t = store.create_thread(&p.id, "Task", "original", "codex", "a", None, "edit_in_worktree", "user").unwrap();
        store.set_thread_cloud(&t.id, None, "worker", "main", "topic", &"a".repeat(40)).unwrap();
        assert_eq!(launch_generation(&store.thread(&t.id).unwrap(), None).unwrap(), Some(0));
        let first = store.begin_cloud_launch(&store.thread(&t.id).unwrap(), Some(0)).unwrap();
        drop(store); // Simulate loss after dispatch but before thread.started.
        let store = Store::open(&path).unwrap();
        store.mark_threads_interrupted().unwrap();
        let pending = store.thread(&t.id).unwrap();
        assert!(launch_generation(&pending, None).is_err());
        assert!(launch_generation(&pending, Some(0)).is_err());
        assert!(store.begin_cloud_launch(&pending, Some(0)).is_err());
        let seen = launch_generation(&pending, Some(1)).unwrap().unwrap();
        let retry = store.begin_cloud_launch(&pending, Some(seen)).unwrap();
        assert!(store.begin_cloud_launch(&pending, Some(seen)).is_err());
        assert!(first.confirm_cloud_session(&store, 1, "stale").is_err());
        assert!(retry.confirm_cloud_session(&store, 2, "").is_err());
        retry.confirm_cloud_session(&store, 2, "confirmed").unwrap();
        let confirmed = store.thread(&t.id).unwrap();
        assert_eq!(launch_generation(&confirmed, None).unwrap(), None);
        assert!(launch_generation(&confirmed, Some(2)).is_err());
        assert!(store.begin_cloud_launch(&confirmed, Some(2)).is_err());
        assert_eq!(confirmed.start_sha, pending.start_sha);
        assert_eq!(confirmed.start_branch, pending.start_branch);
    }

    #[test]
    fn completed_cloud_worker_rejects_stale_resume_status_and_receipts() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("race.db");
        let store = Store::open(&path).unwrap();
        let peer = Store::open(&path).unwrap();
        let p = store.create_project(&ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        for established in [false, true] {
            let t = store.create_thread(&p.id, "Task", "original", "codex", "a", None, "edit_in_worktree", "user").unwrap();
            store.set_thread_cloud(&t.id, None, "worker", "main", "topic", &"b".repeat(40)).unwrap();
            let initial = store.begin_cloud_launch(&store.thread(&t.id).unwrap(), Some(0)).unwrap();
            let owner = if established {
                initial.confirm_cloud_session(&store, 1, "winner").unwrap();
                initial.release(&store).unwrap();
                let saved = peer.thread(&t.id).unwrap();
                let follower = peer.begin_cloud_launch(&saved, None).unwrap();
                assert!(store.begin_cloud_launch(&saved, None).is_err());
                assert!(!initial.status(&store, "failed", Some("late")).unwrap());
                initial.release(&store).unwrap();
                follower.check(&peer).unwrap();
                follower
            } else {
                initial
            };
            assert!(owner.status(&store, "working", None).unwrap());
            let prepared = store.thread(&t.id).unwrap();
            peer.finish_thread(&t.id).unwrap();
            assert!(owner.check(&store).is_err());
            assert!(owner.confirm_cloud_session(&store, 1, "late").is_err());
            for status in ["working", "idle", "stopped", "failed"] {
                assert!(!owner.status(&store, status, Some("late")).unwrap());
            }
            let retry = (!established).then_some(1);
            assert!(store.begin_cloud_launch(&prepared, retry).is_err());
            let done = store.thread(&t.id).unwrap();
            assert!(launch_generation(&done, retry).is_err());
            assert_eq!(done.status, "done");
            assert_eq!(done.cloud_attempt, 1);
            assert_eq!(done.session_id.as_deref(), established.then_some("winner"));
            assert!(done.error.is_none());
        }
    }

    #[tokio::test]
    async fn reconnect_before_session_pins_original_source_after_it_moves() {
        let repo = temp_repo();
        let r = repo.path();
        git(r, &["checkout", "-qb", "topic"]).unwrap();
        git(r, &["commit", "--allow-empty", "-qm", "selected"]).unwrap();
        let root = tempfile::tempdir().unwrap();
        let (dir, selected) = fixture_launch(root.path(), r, "topic", None).await;
        drop(dir);
        let store = Store::in_memory().unwrap();
        let p = store.create_project(&ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        let t = store.create_thread(&p.id, "Fix", "original task", "codex", "a", None, "edit_in_worktree", "user").unwrap();
        assert!(reconnect_source(&t).is_err());
        store.set_thread_cloud(&t.id, None, "worker", "main", "topic", &selected).unwrap();
        git(r, &["commit", "--allow-empty", "-qm", "moved"]).unwrap();
        let t = store.thread(&t.id).unwrap();
        assert!(t.session_id.is_none());
        let (source, pin) = reconnect_source(&t).unwrap();
        let (retry, sha) = fixture_launch(root.path(), r, source, pin).await;
        assert_eq!(sha, selected);
        assert_eq!(current_branch(retry.path()).unwrap(), "topic");
        let text = turn_message(t.session_id.as_deref(), &brief(&p, &t, ""), "more tests");
        assert!(text.contains(&selected) && text.contains("original task") && text.ends_with("more tests"));
    }

    #[test]
    fn fresh_turns_keep_the_brief_until_a_session_exists() {
        let brief = "House rules and pinned task";
        assert_eq!(turn_message(None, brief, ""), brief);
        let retry = turn_message(None, brief, "more");
        assert_eq!(retry, "House rules and pinned task\n\nFollow-up:\nmore");
        assert_eq!(turn_message(Some("session"), brief, "more"), "more");
    }

    #[test]
    fn brief_pins_start_separately_from_pr_base() {
        let store = Store::in_memory().unwrap();
        let p = store.create_project(&ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        let t = store.create_thread(&p.id, "Fix", "task", "codex", "a", None, "edit_in_worktree", "user").unwrap();
        let start = "1".repeat(40);
        store.set_thread_cloud(&t.id, None, "codex/fix", "main", "topic", &start).unwrap();
        let t = store.thread(&t.id).unwrap();
        let text = brief(&p, &t, "");
        assert!(text.contains(&format!("Start from `{start}` (PR base `main`)")));
        assert!(text.contains("git push origin codex/fix"));
    }
}
