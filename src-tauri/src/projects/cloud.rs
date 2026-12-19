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
use std::path::PathBuf;

pub fn launcher_dir(st: &AppState, project_id: &str) -> PathBuf {
    st.paths.data.join("projects").join(project_id).join("cloud-launcher")
}

fn gh_helper(st: &AppState) -> Result<String> {
    let gh = crate::github::gh_program(st)?;
    Ok(format!("credential.helper=!{} auth git-credential", gh.display()))
}

/// Snapshot the selected GitHub branch. A continuation can start away from the PR base.
pub async fn prepare_launcher(st: &AppState, project: &Project, start_from: Option<&str>) -> Result<(PathBuf, String)> {
    // The launcher is shared. Keep concurrent starts from changing FETCH_HEAD or
    // the checkout between fetch, checkout and recording the pinned commit.
    static PREPARE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = PREPARE.lock().await;
    let repo = project.github_repo.clone().context("Cloud workers need the project's GitHub repo (Project → Settings)")?;
    let base = start_from.or(project.base_branch.as_deref()).unwrap_or("main").to_owned();
    let dir = launcher_dir(st, &project.id);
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
    anyhow::ensure!(!base.starts_with('-'), "Invalid cloud starting branch");
    run(vec!["check-ref-format".into(), format!("refs/heads/{base}")], None).await?;
    if !dir.join(".git").exists() {
        std::fs::create_dir_all(dir.parent().unwrap())?;
        run(
            vec!["-c".into(), "credential.helper=".into(), "-c".into(), helper.clone(), "clone".into(), "--quiet".into(), "--depth".into(), "1".into(), "--filter=blob:none".into(), "--sparse".into(), "--branch".into(), base.clone(), format!("https://github.com/{repo}.git"), dir.to_string_lossy().into_owned()],
            None,
        )
        .await?;
    } else {
        run(vec!["-c".into(), "credential.helper=".into(), "-c".into(), helper.clone(), "fetch".into(), "--quiet".into(), "--depth".into(), "1".into(), "origin".into(), format!("refs/heads/{base}")], Some(dir.clone())).await?;
        run(vec!["checkout".into(), "--quiet".into(), "-B".into(), base.clone(), "FETCH_HEAD".into()], Some(dir.clone())).await?;
    }
    let sha = super::git::head_sha(&dir)?;
    Ok((dir, sha))
}

/// What a cloud worker is told (its first message, before the task).
pub fn brief(project: &Project, thread: &Thread, rules: &str) -> String {
    let base = thread.base.clone().unwrap_or_else(|| "main".into());
    let branch = thread.branch.clone().unwrap_or_default();
    let start = thread.start_sha.as_deref().unwrap_or(&base);
    let mut s = format!("You are a cloud worker for Council on the project \"{}\", running in your cloud environment's checkout of the repository.\n", project.name);
    s.push_str(rules);
    if !project.instructions.trim().is_empty() {
        s.push_str(&format!("\nProject instructions:\n{}\n", project.instructions.trim()));
    }
    s.push_str(&format!(
        "\nHow to work:\n- Start from `{start}` (PR base `{base}`). If unavailable, stop and report it. Do all your work on a new branch named exactly `{branch}`.\n- Commit as you finish each step, run the project's builds and tests in your environment, and push the branch to GitHub (`git push origin {branch}`) when you're done (and whenever you have a useful checkpoint).\n- Don't open a pull request: Council opens it after a review. Never merge, never force-push, never push to other branches.\n- Follow the repository's own rules (AGENTS.md, CLAUDE.md or COORDINATION.md) if it has them.\n"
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

    #[test]
    fn brief_pins_start_separately_from_pr_base() {
        let store = Store::in_memory().unwrap();
        let p = store.create_project(&ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
        let t = store.create_thread(&p.id, "Fix", "task", "codex", "a", None, "edit_in_worktree", "user").unwrap();
        let start = "1".repeat(40);
        store.record_thread_start(&t.id, &start).unwrap();
        store.set_thread_cloud(&t.id, None, "codex/fix", "main").unwrap();
        let t = store.thread(&t.id).unwrap();
        let text = brief(&p, &t, "");
        assert!(text.contains(&format!("Start from `{start}` (PR base `main`)")));
        assert!(text.contains("git push origin codex/fix"));
    }
}
