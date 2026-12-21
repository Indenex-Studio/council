//! Shared cloud brief and delivery. Claude Code uses a fresh launcher in claude_cloud.
//! Codex cloud tasks. They run in OpenAI's cloud environment for the repo (its CPU and
//! memory, not this computer's), push their branch to GitHub, and Council reviews and opens the PR
//! from that branch.
//!
//! Council starts each task from a small "launcher" clone of the project's GitHub repo, kept on the
//! project's base branch, so the cloud task starts from what's on GitHub (never from an unpushed local
//! branch). Verified with codex-cli 0.178: `codex exec --cloud --json` streams the task;
//! `codex exec resume --cloud <id> <message>` sends a follow-up once the task is idle ("remote thread
//! already has an active turn" while it isn't); the stream can end while the cloud workspace boots
//! ("Cloud stream ended") with the task still running.

use super::{Project, Thread};
use crate::state::AppState;
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub(super) const LAUNCHERS_DIR: &str = "cloud-launchers";

pub fn launcher_dir(st: &AppState, project_id: &str, repo: &str, base: &str) -> PathBuf {
    // Retargeting a project must never reuse a clone from another origin or base.
    let key = Sha256::digest(format!("{repo}\0{base}").as_bytes());
    st.paths.data.join("projects").join(project_id).join(LAUNCHERS_DIR).join(format!("{key:x}"))
}

pub(super) fn check_launcher(dir: &std::path::Path, repo: &str) -> Result<()> {
    let origin = super::git::git(dir, &["remote", "get-url", "origin"])
        .map_err(|_| anyhow::anyhow!("Cannot verify cached Codex launcher origin"))?;
    if origin.trim() != format!("https://github.com/{repo}.git") {
        bail!("Cached Codex launcher has a different origin");
    }
    Ok(())
}

fn gh_helper(st: &AppState) -> Result<String> {
    let gh = crate::github::gh_program(st)?;
    Ok(format!("credential.helper=!{} auth git-credential", gh.display()))
}

/// A shallow clone of the project's GitHub repo on its base branch, up to date with GitHub.
pub async fn prepare_launcher(st: &AppState, project: &Project) -> Result<PathBuf> {
    #[cfg(test)]
    if st.selftest.as_deref() == Some("offline-cloud-queue") {
        // Use the disposable fixture repository without cloning or fetching.
        return Ok(PathBuf::from(project.repo_path.as_ref().context("Missing fake repo")?));
    }
    let repo = project.github_repo.clone().context("Cloud workers need the project's GitHub repo (Project → Settings)")?;
    let base = project.base_branch.clone().unwrap_or_else(|| "main".into());
    let dir = launcher_dir(st, &project.id, &repo, &base);
    if dir.join(".git").exists() {
        check_launcher(&dir, &repo)?;
    }
    let helper = gh_helper(st)?;
    let run = |args: Vec<String>, cwd: Option<PathBuf>| async move {
        let mut c = tokio::process::Command::new("git");
        if let Some(d) = &cwd {
            c.arg("-C").arg(d);
        }
        let out = c.args(&args).env("GIT_TERMINAL_PROMPT", "0").stdin(std::process::Stdio::null()).output().await?;
        if !out.status.success() {
            bail!("git {} failed: {}", args.iter().find(|a| !a.starts_with('-') && !a.contains('=')).cloned().unwrap_or_default(), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok::<_, anyhow::Error>(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    if !dir.join(".git").exists() {
        std::fs::create_dir_all(dir.parent().unwrap())?;
        run(
            vec!["-c".into(), "credential.helper=".into(), "-c".into(), helper.clone(), "clone".into(), "--quiet".into(), "--depth".into(), "1".into(), "--filter=blob:none".into(), "--sparse".into(), "--branch".into(), base.clone(), format!("https://github.com/{repo}.git"), dir.to_string_lossy().into_owned()],
            None,
        )
        .await?;
    } else {
        run(vec!["-c".into(), "credential.helper=".into(), "-c".into(), helper.clone(), "fetch".into(), "--quiet".into(), "--depth".into(), "1".into(), "origin".into(), base.clone()], Some(dir.clone())).await?;
        run(vec!["checkout".into(), "--quiet".into(), "-B".into(), base.clone(), "FETCH_HEAD".into()], Some(dir.clone())).await?;
    }
    Ok(dir)
}

/// Neither cloud CLI currently verifies a remote read-only sandbox. A prompt
/// or the launcher's local filesystem permissions cannot enforce one remotely.
pub(crate) fn check_profile(profile: &str) -> Result<()> {
    match profile {
        "edit_in_worktree" | "edit_and_push" => Ok(()),
        "read_only" => bail!("Read-only cloud workers are unsupported. Council cannot verify read-only enforcement remotely. Choose local execution explicitly for review."),
        _ => bail!("Unknown cloud permission profile"),
    }
}

/// What a cloud worker is told (its first message, before the task).
pub fn brief(project: &Project, thread: &Thread, rules: &str) -> Result<String> {
    check_profile(&thread.profile)?;
    let base = thread.base.as_deref().filter(|s| !s.trim().is_empty()).context("Missing cloud base")?;
    let branch = thread.branch.as_deref().filter(|s| !s.trim().is_empty()).context("Missing cloud branch")?;
    let mut s = format!("You are a cloud worker for Council on the project \"{}\", running in your cloud environment's checkout of the repository.\n", project.name);
    s.push_str(rules);
    if !project.instructions.trim().is_empty() {
        s.push_str(&format!("\nProject instructions:\n{}\n", project.instructions.trim()));
    }
    s.push_str(&format!(
        "\nHow to work:\n- Start from `{base}`. Do all your work on a new branch named exactly `{branch}`.\n- Commit as you finish each step, run the project's builds and tests in your environment, and push the branch to GitHub (`git push origin {branch}`) when you're done (and whenever you have a useful checkpoint).\n- Don't open a pull request: Council opens it after a review. Never merge, never force-push, never push to other branches.\n- Follow the repository's own rules (AGENTS.md, CLAUDE.md or COORDINATION.md) if it has them.\n"
    ));
    if thread.backend == "codex" {
        s.push_str(&format!("- {}\n", super::cloud_rescue::patch_help(&format!("<the {base} commit you started from>..HEAD"))));
    }
    if let Some(n) = thread.issue {
        s.push_str(&format!("- This work is for GitHub issue #{n}.\n"));
    }
    s.push_str("- If you need a decision from the user, ask one short question and stop.\n- Finish with a short summary: what changed, how you checked it, the branch you pushed and its last commit.\n\nTask:\n");
    s.push_str(&thread.task);
    Ok(s)
}

pub(super) fn check_branch(st: &AppState, project: &Project, thread: &Thread) -> Result<()> {
    let branch = thread.branch.as_deref().context("Missing cloud branch")?;
    if thread.owner_rename.is_some() {
        let repo = project.github_repo.as_deref().context("Missing cloud repository")?;
        thread.original_repo(repo).context("Cloud repository changed during recovery")?;
        // Includes exclusive ownership under both names in a single snapshot.
        return st.store.require_cloud_session(thread);
    }
    st.store.check_branch_owner(project, &thread.id, branch)
}

/// The branch's latest commit on GitHub (None if it isn't there yet).
pub async fn remote_head(st: &AppState, project: &Project, thread: &Thread) -> Result<Option<String>> {
    if super::claude_cloud::applies(thread) {
        return super::claude_cloud::delivery(st, project, thread).await;
    }
    let repo = project.github_repo.clone().context("No GitHub repo")?;
    let branch = thread.branch.clone().context("No branch")?;
    st.store.require_cloud_session(thread)?;
    check_branch(st, project, thread)?;
    crate::github::branch_head(st, &repo, &branch).await
}

pub fn check_cloud_ok(project: &Project) -> Result<()> {
    if project.github_repo.is_none() {
        bail!("Cloud workers need the project's GitHub repo (Project → Settings)");
    }
    Ok(())
}
