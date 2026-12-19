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

fn gh_helper(st: &AppState) -> Result<String> {
    let gh = crate::github::gh_program(st)?;
    Ok(format!("credential.helper=!{} auth git-credential", gh.display()))
}

/// Each thread owns its checkout. No other launch can move HEAD between
/// reading the revision and the CLI opening its working directory.
pub async fn prepare_launcher(st: &AppState, project: &Project, thread: &Thread) -> Result<PathBuf> {
    use crate::mcp::review;
    static PREPARE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = PREPARE.lock().await;
    let repo = project.github_repo.as_deref().context("Cloud workers need a GitHub repo")?;
    crate::github::check_repo(repo)?;
    let base = thread.base.as_deref().context("Missing cloud launch branch")?;
    let expected = review::expected(&st.paths.data,thread,repo)?;
    let dir = review::launcher(&st.paths.data,&project.id,&thread.id);
    let url = format!("https://github.com/{repo}.git");
    let helper = gh_helper(st)?;
    let run = |args: Vec<String>, cwd: Option<PathBuf>| async move {
        let mut c = tokio::process::Command::new("git");
        if let Some(d) = cwd { c.current_dir(d); }
        let out = c.args(args).env("GIT_TERMINAL_PROMPT","0").env("GIT_NO_LAZY_FETCH","1")
            .stdin(std::process::Stdio::null()).kill_on_drop(true).output().await?;
        if !out.status.success() {
            bail!("Cloud launcher preparation failed: {}",String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    };
    if !dir.join(".git").exists() {
        std::fs::create_dir_all(dir.parent().unwrap())?;
        run(vec!["-c".into(),"credential.helper=".into(),"-c".into(),helper.clone(),
            "clone".into(),"--quiet".into(),"--depth=1".into(),"--sparse".into(),
            "--branch".into(),base.into(),"--".into(),url.clone(),dir.to_string_lossy().into_owned()],None).await?;
    }
    review::check_origin(&dir,&url)?;
    if let Some(oid) = expected {
        if !review::complete_tree(&dir,&oid)? {
            run(historical_fetch(&helper,&url,&oid),Some(dir.clone())).await
                .with_context(||format!("Cannot retrieve original base {oid} from {repo}. Capture protected. Restore the exact commit and tree in {} before Retry",dir.display()))?;
            anyhow::ensure!(review::complete_tree(&dir,&oid)?,
                "Historical objects unavailable for {oid}. Capture remains protected");
        }
        if review::revision(&dir)? != oid {
            run(vec!["-c".into(),"core.hooksPath=/dev/null".into(),"checkout".into(),
                "--quiet".into(),"-B".into(),base.into(),oid],Some(dir.clone())).await?;
        }
    } else {
        let oid = review::revision(&dir)?;
        review::record_pin(&st.paths.data,thread,repo,&oid,false)?;
    }
    Ok(dir)
}

pub(crate) fn historical_fetch(helper: &str, url: &str, oid: &str) -> Vec<String> {
    vec!["-c".into(),"credential.helper=".into(),"-c".into(),helper.into(),
        "-c".into(),"core.hooksPath=/dev/null".into(),"fetch".into(),"--quiet".into(),
        "--depth=1".into(),"--refetch".into(),"--no-filter".into(),"--no-tags".into(),
        "--no-recurse-submodules".into(),"--no-write-fetch-head".into(),"--".into(),url.into(),oid.into()]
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
