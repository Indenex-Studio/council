//! Cloud workers: Codex cloud tasks. They run in OpenAI's cloud environment for the repo (its CPU and
//! memory, not this computer's). Private capture and publication are separate.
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
use std::path::PathBuf;

pub fn launcher_dir(st: &AppState, project_id: &str) -> PathBuf {
    st.paths.data.join("projects").join(project_id).join("cloud-launcher")
}

fn gh_helper(st: &AppState) -> Result<String> {
    let gh = crate::github::gh_program(st)?;
    Ok(format!("credential.helper=!{} auth git-credential", gh.display()))
}

/// A shallow clone of the project's GitHub repo on its base branch, up to date with GitHub.
pub async fn prepare_launcher(st: &AppState, project: &Project) -> Result<PathBuf> {
    let repo = project.github_repo.clone().context("Cloud workers need the project's GitHub repo (Project → Settings)")?;
    let base = project.base_branch.clone().unwrap_or_else(|| "main".into());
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
    if !dir.join(".git").exists() {
        std::fs::create_dir_all(dir.parent().unwrap())?;
        run(
            vec!["-c".into(), "credential.helper=".into(), "-c".into(), helper.clone(), "clone".into(), "--quiet".into(), "--depth".into(), "1".into(), "--sparse".into(), "--branch".into(), base.clone(), format!("https://github.com/{repo}.git"), dir.to_string_lossy().into_owned()],
            None,
        )
        .await?;
    } else {
        let mut fetch = vec!["-c".into(), "credential.helper=".into(), "-c".into(), helper.clone(), "fetch".into(), "--quiet".into(), "--depth".into(), "1".into()];
        // Upgrade old blobless launchers so review never needs a lazy network fetch.
        if dir.join(".git/objects/pack").read_dir()?.flatten().any(|e| e.path().extension().is_some_and(|x| x == "promisor")) {
            if !dir.join(".git/council-full-base").exists() { fetch.push("--refetch".into()); }
            fetch.push("--no-filter".into());
        }
        fetch.extend(["origin".into(), base.clone()]);
        run(fetch, Some(dir.clone())).await?;
        std::fs::write(dir.join(".git/council-full-base"), b"")?;
        run(vec!["checkout".into(), "--quiet".into(), "-B".into(), base.clone(), "FETCH_HEAD".into()], Some(dir.clone())).await?;
    }
    Ok(dir)
}

/// What a cloud worker is told (its first message, before the task).
pub fn brief(project: &Project, thread: &Thread, rules: &str) -> String {
    let base = thread.base.clone().unwrap_or_else(|| "main".into());
    let branch = thread.branch.clone().unwrap_or_default();
    let mut s = format!("You are a cloud worker for Council on the project \"{}\", running in your cloud environment's checkout of the repository.\n", project.name);
    s.push_str(rules);
    if !project.instructions.trim().is_empty() {
        s.push_str(&format!("\nProject instructions:\n{}\n", project.instructions.trim()));
    }
    s.push_str(&format!(
        "\nHow to work:\n- Start from `{base}`. Do all your work on a new branch named exactly `{branch}`.\n- Commit locally and run the project's builds and tests. Keep work private. Do not push checkpoints. Only publish the assigned branch on a separate explicit owner instruction. A private or no-push task must stay unpublished.\n- Never open a PR, merge, force-push or push other branches.\n- Follow the repository's own rules (AGENTS.md, CLAUDE.md or COORDINATION.md) if it has them.\n"
    ));
    s.push_str(crate::mcp::cloud_files::GUIDE);
    if let Some(n) = thread.issue {
        s.push_str(&format!("- This work is for GitHub issue #{n}.\n"));
    }
    s.push_str("- If you need a decision from the user, ask one short question and stop.\n- Finish with a short summary of your work, checks, branch, last commit and publication status.\n\nTask:\n");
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
