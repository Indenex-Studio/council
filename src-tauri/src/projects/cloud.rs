//! Cloud workers: Codex cloud tasks. They run in OpenAI's cloud environment for the repo (its CPU and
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
use std::path::{Path, PathBuf};

pub fn launcher_dir(st: &AppState, project_id: &str) -> PathBuf {
    st.paths.data.join("projects").join(project_id).join("cloud-launcher")
}

fn gh_helper(st: &AppState) -> Result<String> {
    let gh = crate::github::gh_program(st)?;
    Ok(format!("credential.helper=!{} auth git-credential", gh.display()))
}

async fn run(args: Vec<String>, cwd: &Path) -> Result<String> {
    let mut c = tokio::process::Command::new("git");
    c.current_dir(cwd);
    let out = c.args(&args).env("GIT_TERMINAL_PROMPT", "0").stdin(std::process::Stdio::null()).output().await?;
    if !out.status.success() {
        bail!("git {} failed: {}", args.iter().find(|a| !a.starts_with('-') && !a.contains('=')).cloned().unwrap_or_default(), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn matches_destination(urls: &str, repo: &str) -> bool {
    let url = urls.strip_suffix('\n').unwrap_or(urls);
    let url = url.to_ascii_lowercase();
    let Some(path) = ["https://github.com/", "git@github.com:", "ssh://git@github.com/"]
        .iter()
        .find_map(|prefix| url.strip_prefix(*prefix))
    else {
        return false;
    };
    path.eq_ignore_ascii_case(&format!("{repo}.git")) || path.eq_ignore_ascii_case(repo)
}

// Use the identical Git invocation for resolution and cloning. --get-url
// expands insteadOf without opening a transport. Pass the original URL to
// clone so Git applies the same rewrite once.
async fn clone_launcher(
    dir: &Path,
    repo: &str,
    base: &str,
    helper: &str,
    git: impl Fn() -> tokio::process::Command,
) -> Result<()> {
    let parent = dir.parent().context("Missing launcher parent")?;
    std::fs::create_dir_all(parent)?;
    let command = || {
        let mut cmd = git();
        cmd.current_dir(parent)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(std::process::Stdio::null())
            .args(["-c", "credential.helper=", "-c", helper]);
        cmd
    };
    let url = format!("https://github.com/{repo}.git");
    let resolved = command().args(["ls-remote", "--get-url", &url]).output().await?;
    if !resolved.status.success() || !matches_destination(std::str::from_utf8(&resolved.stdout)?, repo) {
        bail!("Cannot verify the cloud clone destination for {repo}");
    }
    let cloned = command()
        .args(["clone", "--quiet", "--depth", "1", "--filter=blob:none", "--sparse", "--branch", base, &url])
        .arg(dir)
        .output()
        .await?;
    if !cloned.status.success() {
        bail!("git clone failed: {}", String::from_utf8_lossy(&cloned.stderr).trim());
    }
    Ok(())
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
        let Ok(urls) = run(args, dir).await else { return false };
        if !matches_destination(&urls, repo) {
            return false;
        }
    }
    true
}

#[derive(Debug, PartialEq)]
enum Launcher {
    Clone(PathBuf),
    Reuse(PathBuf),
}

async fn select_launcher(legacy: &Path, repo: &str) -> Result<Launcher> {
    crate::github::check_repo(repo)?;
    if repo.split('/').any(|part| matches!(part, "." | "..")) {
        bail!("Invalid GitHub repository");
    }
    if matches_origin(legacy, repo).await {
        return Ok(Launcher::Reuse(legacy.to_owned()));
    }
    // Old threads may still use the previous clone. Never repoint or remove it.
    let key = Sha256::digest(repo.to_ascii_lowercase().as_bytes());
    let dir = legacy.with_file_name(format!("cloud-launcher-{key:x}"));
    match dir.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Launcher::Clone(dir)),
        Err(e) => Err(e.into()),
        Ok(_) if matches_origin(&dir, repo).await => Ok(Launcher::Reuse(dir)),
        Ok(_) => bail!("Cannot verify the cached cloud launcher for {repo}"),
    }
}

/// A shallow clone of the project's GitHub repo on its base branch, up to date with GitHub.
pub async fn prepare_launcher(st: &AppState, project: &Project) -> Result<PathBuf> {
    let repo = project.github_repo.clone().context("Cloud workers need the project's GitHub repo (Project → Settings)")?;
    let base = project.base_branch.clone().unwrap_or_else(|| "main".into());
    let launcher = select_launcher(&launcher_dir(st, &project.id), &repo).await?;
    let helper = gh_helper(st)?;
    match launcher {
        Launcher::Clone(dir) => {
            clone_launcher(&dir, &repo, &base, &helper, || tokio::process::Command::new("git")).await?;
            if !matches_origin(&dir, &repo).await {
                bail!("Cannot verify the new cloud launcher for {repo}");
            }
            Ok(dir)
        }
        Launcher::Reuse(dir) => {
            run(vec!["-c".into(), "credential.helper=".into(), "-c".into(), helper, "fetch".into(), "--quiet".into(), "--depth".into(), "1".into(), "origin".into(), base.clone()], &dir).await?;
            run(vec!["checkout".into(), "--quiet".into(), "-B".into(), base.clone(), "FETCH_HEAD".into()], &dir).await?;
            Ok(dir)
        }
    }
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
        "\nHow to work:\n- Start from `{base}`. Do all your work on a new branch named exactly `{branch}`.\n- Commit as you finish each step, run the project's builds and tests in your environment, and push the branch to GitHub (`git push origin {branch}`) when you're done (and whenever you have a useful checkpoint).\n- Don't open a pull request: Council opens it after a review. Never merge, never force-push, never push to other branches.\n- Follow the repository's own rules (AGENTS.md, CLAUDE.md or COORDINATION.md) if it has them.\n"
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

    // Local metadata only. No clone, fetch, gh or model process.
    fn fixture(dir: &Path, urls: &str) {
        let status = std::process::Command::new("git").args(["init", "--quiet"]).arg(dir).status().unwrap();
        assert!(status.success());
        std::fs::write(dir.join(".git/config"), format!("[remote \"origin\"]\n{urls}\n")).unwrap();
    }

    #[tokio::test]
    async fn rejects_rewrites_before_clone_or_transport() {
        for target in ["https://unexpected.invalid/", "git@github.com:other/", "file:///unrelated/"] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().join("launcher");
            let trace = tmp.path().join("git.trace");
            let config = tmp.path().join("gitconfig");
            std::fs::write(&config, format!("[url \"{target}\"]\n    insteadOf = https://github.com/Indenex-Studio/\n")).unwrap();
            let result = clone_launcher(&dir, "Indenex-Studio/council", "main", "credential.helper=", || {
                let mut cmd = tokio::process::Command::new("git");
                // No process-wide config changes, credentials or network, even on regression.
                cmd.env_clear()
                    .env("HOME", tmp.path())
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", &config)
                    .env("GIT_CEILING_DIRECTORIES", tmp.path().parent().unwrap())
                    .env("GIT_ALLOW_PROTOCOL", "")
                    .env("GIT_TRACE", &trace);
                cmd
            })
            .await;
            assert!(result.unwrap_err().to_string().contains("Cannot verify the cloud clone destination"));
            let log = std::fs::read_to_string(trace).unwrap();
            assert!(log.contains("ls-remote --get-url"));
            assert!(!log.contains("git clone"));
            assert!(!log.contains("run_command:"));
            assert!(!dir.exists());
        }
    }

    #[test]
    fn accepts_only_the_configured_github_destination() {
        let repo = "Indenex-Studio/council";
        assert!(matches_destination("https://github.com/Indenex-Studio/council.git\n", repo));
        assert!(matches_destination("git@github.com:indenex-studio/Council.git\n", repo));
        assert!(!matches_destination("https://github.com/other/council.git\n", repo));
    }

    #[tokio::test]
    async fn transfer_isolates_launcher_and_preserves_old_checkout() {
        let tmp = tempfile::tempdir().unwrap();
        let old = tmp.path().join("cloud-launcher");
        fixture(&old, "url = https://github.com/Indenex/council.git");
        std::fs::write(old.join("work"), "untouched").unwrap();
        let config = std::fs::read(old.join(".git/config")).unwrap();
        assert_eq!(select_launcher(&old, "Indenex/council").await.unwrap(), Launcher::Reuse(old.clone()));

        let repo = "Indenex-Studio/council";
        let Launcher::Clone(new) = select_launcher(&old, repo).await.unwrap() else { panic!("expected a separate clone") };
        assert_ne!(new, old);
        assert_eq!(new.parent(), old.parent());
        fixture(&new, "url = https://github.com/Indenex-Studio/council.git");
        assert_eq!(select_launcher(&old, "indenex-studio/Council").await.unwrap(), Launcher::Reuse(new));
        assert_eq!(std::fs::read(old.join(".git/config")).unwrap(), config);
        assert_eq!(std::fs::read_to_string(old.join("work")).unwrap(), "untouched");
    }

    #[tokio::test]
    async fn rejects_unverified_scoped_launcher() {
        let tmp = tempfile::tempdir().unwrap();
        let legacy = tmp.path().join("cloud-launcher");
        let repo = "Indenex-Studio/council";
        let Launcher::Clone(dir) = select_launcher(&legacy, repo).await.unwrap() else { panic!("expected a new clone") };
        for urls in [
            "",
            "url = https://github.com/Indenex/council.git",
            "url = https://github.com.example/Indenex-Studio/council.git",
            "url = https://github.com/Indenex-Studio/council.git\npushurl = git@github.com:other/council",
            "url = https://github.com/Indenex-Studio/council.git\nurl = https://github.com/other/council",
        ] {
            fixture(&dir, urls);
            assert!(select_launcher(&legacy, repo).await.is_err());
        }
    }
}
