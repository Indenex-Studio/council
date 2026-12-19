//! Only create() may start a session. All other paths require its persisted receipt.
use super::{cloud, git, note, AppState, Project, Sink, Thread};
use crate::{
    backends::{
        claude::cloud::{valid_id, Client},
        Account, BackendKind,
    },
    github,
};
use anyhow::{ensure, Context, Result};
use std::path::Path;

pub fn applies(t: &Thread) -> bool {
    t.cloud && t.backend == "claude"
}

fn sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn safe_ref(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
}

fn target<'a>(p: &'a Project, t: &'a Thread) -> Result<(&'a str, &'a str, &'a str)> {
    let repo = p
        .github_repo
        .as_deref()
        .context("Claude cloud needs a GitHub repo")?;
    github::check_repo(repo)?;
    let base = t.base.as_deref().context("Missing base")?;
    let branch = t.branch.as_deref().context("Missing branch")?;
    ensure!(
        repo.split('/')
            .all(|s| !matches!(s, "." | "..") && !s.starts_with('-'))
            && base == p.base_branch.as_deref().unwrap_or("main")
            && safe_ref(base)
            && safe_ref(branch)
            && branch != base,
        "Invalid or changed Claude cloud repository or branch"
    );
    Ok((repo, base, branch))
}

fn pinned<'a>(p: &Project, t: &'a Thread) -> Result<&'a str> {
    let (repo, _, _) = target(p, t)?;
    let (saved, base) = t
        .cloud_env
        .as_deref()
        .and_then(|v| v.split_once('@'))
        .context("No verified Claude launch base")?;
    ensure!(
        repo == saved && sha(base),
        "Project differs from Claude's launch repository"
    );
    ensure!(
        t.status != "starting",
        "Claude cloud launch still in progress"
    );
    session(t)?;
    Ok(base)
}

pub fn session(t: &Thread) -> Result<&str> {
    t.session_id.as_deref().filter(|s|valid_id(s)).context("No verified Claude session. Check https://claude.ai/code manually. Council won't launch again.")
}

fn clean(dir: &Path, repo: &str, base: &str, expected: &str) -> Result<()> {
    let origin = git::git(dir, &["remote", "get-url", "origin"])?;
    let url = origin.trim().trim_end_matches(".git");
    ensure!(
        [
            format!("https://github.com/{repo}"),
            format!("git@github.com:{repo}")
        ]
        .contains(&url.to_string())
            && git::git(dir, &["symbolic-ref", "--short", "HEAD"])?.trim() == base
            && git::git(dir, &["rev-parse", "HEAD"])?.trim() == expected
            && git::git(
                dir,
                &[
                    "status",
                    "--porcelain",
                    "--ignored",
                    "--untracked-files=all"
                ]
            )?
            .is_empty(),
        "Claude launcher must be a clean checkout of the configured GitHub base"
    );
    Ok(())
}

pub async fn create(
    st: &AppState,
    p: &Project,
    t: &Thread,
    account: &Account,
    brief: &str,
) -> Result<String> {
    super::cloud::check_profile(&t.profile)?;
    let (repo, base, branch) = target(p, t)?;
    github::enabled(st)?;
    ensure!(
        t.session_id.is_none() && t.cloud_env.is_none() && t.status == "starting",
        "Refusing to repeat a Claude launch"
    );
    st.store.check_branch_owner(p, &t.id, branch)?;
    let program = crate::setup::find_cli(BackendKind::Claude, &st.settings(), &st.paths.home)?;
    let dir = tempfile::tempdir_in(&st.paths.runtime)?;
    let cwd = dir.path().join("repo");
    github::gh(
        st,
        &[
            "repo",
            "clone",
            repo,
            cwd.to_str().context("Invalid launcher path")?,
            "--",
            "--depth",
            "1",
            "--single-branch",
            "--branch",
            base,
        ]
        .map(String::from),
    )
    .await?;
    let expected = github::branch_head(st, repo, base)
        .await?
        .filter(|v| sha(v))
        .context("Missing GitHub base commit")?;
    ensure!(
        github::branch_head(st, repo, branch).await?.is_none(),
        "Claude worker branch already exists on GitHub"
    );
    git::valid_branch(&cwd, branch)?;
    clean(&cwd, repo, base, &expected)?;
    // Pin the repository and commit before crossing the launch boundary.
    st.store
        .set_thread_cloud(&t.id, Some(&format!("{repo}@{expected}")), branch, base)?;
    let task = format!("Council requires {repo} at {base} commit {expected}. Check HEAD before editing. Stop on mismatch. Push only the assigned branch, never open a PR.\n{brief}");
    Client {
        program: &program,
        account,
        cwd: &cwd,
        before_dispatch: &|| {
            st.store.check_worker_target(t, Some(repo))?;
            st.store.begin_cloud_dispatch(&t.id)
        },
    }
    .launch(
        &task,
        |id| {
            let text = format!("Unconfirmed Claude recovery link: https://claude.ai/code/{id}. Check manually if launch fails.");
            st.store.add_item(&t.id, "system", "Council", &text, None, None, None)?;
            Ok(())
        },
        |id| st.store.save_cloud_receipt(&t.id, id),
    )
    .await
}

pub async fn send(st: &AppState, sink: &Sink, t: &Thread, message: &str) -> Result<()> {
    super::cloud::check_profile(&t.profile)?;
    pinned(&st.store.project(&t.project_id)?, t)?;
    github::enabled(st)?;
    let account = st
        .store
        .account(t.account_id.as_deref().context("Missing Claude account")?)?;
    let program = crate::setup::find_cli(BackendKind::Claude, &st.settings(), &st.paths.home)?;
    let dir = tempfile::tempdir_in(&st.paths.runtime)?;
    Client {
        program: &program,
        account: &account,
        cwd: dir.path(),
        before_dispatch: &|| st.store.require_cloud_session(t),
    }
    .send(session(t)?, message)
    .await
    .context("Follow-up unconfirmed. Check the Claude session before retrying")?;
    note(
        st,
        sink,
        &t.id,
        "Claude accepted the message. Check the web session for replies and progress.",
    );
    Ok(())
}

pub async fn delivery(st: &AppState, p: &Project, t: &Thread) -> Result<Option<String>> {
    let base = pinned(p, t)?;
    let (repo, _, branch) = target(p, t)?;
    st.store.check_branch_owner(p, &t.id, branch)?;
    let Some(head) = github::branch_head(st, repo, branch).await? else {
        return Ok(None);
    };
    ensure!(
        sha(&head) && head != base,
        "Invalid or unchanged Claude branch head"
    );
    let path = format!("repos/{repo}/compare/{base}...{head}");
    let status = github::gh(st, &["api", &path, "-q", ".status"].map(String::from)).await?;
    ensure!(
        status.trim() == "ahead",
        "Claude branch isn't ahead of its verified base"
    );
    Ok(Some(head))
}

pub async fn refresh(st: &AppState, sink: &Sink, t: &Thread) -> Result<()> {
    let head = cloud::remote_head(st, &st.store.project(&t.project_id)?, t).await?;
    let text = match head {
        Some(head) => format!("Verified {} at {head} on GitHub. This may be a checkpoint. Confirm completion in Claude before review.",t.branch.as_deref().unwrap_or_default()),
        None => "No pushed branch yet. Check the Claude web session for progress or pending prompts.".into()
    };
    if t.status == "stopped" && st.store.thread(&t.id)?.status == "stopped" {
        st.store.set_thread_status(&t.id, "cloud_pending", None)?;
        super::emit(
            sink,
            &t.id,
            "status",
            serde_json::json!({"status":"cloud_pending"}),
        );
    }
    note(st, sink, &t.id, &text);
    Ok(())
}
