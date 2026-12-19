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

// Every operation, including URL inspection and transport, uses the same
// working directory, Git options and environment.
struct LauncherGit<'a> {
    dir: &'a Path,
    helper: &'a str,
    #[cfg(test)]
    isolated_home: Option<&'a Path>,
}

impl<'a> LauncherGit<'a> {
    fn new(dir: &'a Path, helper: &'a str) -> Self {
        Self {
            dir,
            helper,
            #[cfg(test)]
            isolated_home: None,
        }
    }

    async fn run(&self, args: &[&str]) -> Result<String> {
        let mut cmd = tokio::process::Command::new("git");
        #[cfg(test)]
        if let Some(home) = self.isolated_home {
            cmd.env_clear()
                .env("HOME", home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", home.join("gitconfig"))
                .env("GIT_CEILING_DIRECTORIES", home)
                .env("GIT_ALLOW_PROTOCOL", "")
                .env("GIT_TRACE", home.join("git.trace"));
        }
        // An incomplete cache must never fall back to an enclosing repository.
        if args[0] != "init" {
            cmd.args(["--git-dir=.git", "--work-tree=."]);
        }
        let out = cmd.current_dir(self.dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(std::process::Stdio::null())
            .args(["-c", "credential.helper=", "-c", self.helper])
            .args(args)
            .output()
            .await?;
        if !out.status.success() {
            bail!("git {} failed: {}", args[0], String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8(out.stdout)?)
    }

    async fn matches_origin(&self, repo: &str) -> bool {
        for path in [self.dir.to_owned(), self.dir.join(".git")] {
            if !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                return false;
            }
        }
        for args in [
            &["remote", "get-url", "--all", "origin"][..],
            &["remote", "get-url", "--all", "--push", "origin"][..],
        ] {
            let Ok(urls) = self.run(args).await else { return false };
            if !matches_destination(&urls, repo) {
                return false;
            }
        }
        true
    }

    async fn refresh(&self, repo: &str, base: &str, fresh: bool) -> Result<()> {
        if fresh {
            std::fs::create_dir_all(self.dir.parent().context("Missing launcher parent")?)?;
            std::fs::create_dir(self.dir)?;
            self.run(&["init", "--quiet", "--initial-branch", base]).await?;
            self.run(&["remote", "add", "-t", base, "origin", &format!("https://github.com/{repo}.git")]).await?;
            self.run(&["sparse-checkout", "set", "--cone"]).await?;
        }
        // includeIf.gitdir and onbranch can activate only after initialization.
        // Never fetch from a directory other than the one checked here.
        if !self.matches_origin(repo).await {
            bail!("Cannot verify the cloud launcher destination for {repo}");
        }
        self.run(&["fetch", "--quiet", "--depth", "1", "--filter=blob:none", "origin", base]).await?;
        self.run(&["checkout", "--quiet", "-B", base, "FETCH_HEAD"]).await?;
        if !self.matches_origin(repo).await {
            bail!("Cannot verify the updated cloud launcher for {repo}");
        }
        if fresh {
            self.run(&["branch", "--set-upstream-to", &format!("origin/{base}"), base]).await?;
        }
        Ok(())
    }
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
    if LauncherGit::new(legacy, "credential.helper=").matches_origin(repo).await {
        return Ok(Launcher::Reuse(legacy.to_owned()));
    }
    // Old threads may still use the previous clone. Never repoint or remove it.
    let key = Sha256::digest(repo.to_ascii_lowercase().as_bytes());
    let dir = legacy.with_file_name(format!("cloud-launcher-{key:x}"));
    match dir.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Launcher::Clone(dir)),
        Err(e) => Err(e.into()),
        Ok(_) if LauncherGit::new(&dir, "credential.helper=").matches_origin(repo).await => Ok(Launcher::Reuse(dir)),
        Ok(_) => bail!("Cannot verify the cached cloud launcher for {repo}"),
    }
}

/// A shallow clone of the project's GitHub repo on its base branch, up to date with GitHub.
pub async fn prepare_launcher(st: &AppState, project: &Project) -> Result<PathBuf> {
    let repo = project.github_repo.clone().context("Cloud workers need the project's GitHub repo (Project → Settings)")?;
    let base = project.base_branch.clone().unwrap_or_else(|| "main".into());
    let launcher = select_launcher(&launcher_dir(st, &project.id), &repo).await?;
    let helper = gh_helper(st)?;
    let (dir, fresh) = match launcher {
        Launcher::Clone(dir) => (dir, true),
        Launcher::Reuse(dir) => (dir, false),
    };
    LauncherGit::new(&dir, &helper).refresh(&repo, &base, fresh).await?;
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
    async fn rejects_rewrites_before_transport() {
        for conditional in [false, true] {
            for target in ["https://unexpected.invalid/", "git@github.com:other/", "file:///unrelated/"] {
                let tmp = tempfile::tempdir().unwrap();
                let home = tmp.path().canonicalize().unwrap();
                let dir = home.join("launcher");
                let rewrite = format!("[url \"{target}\"]\n    insteadOf = https://github.com/Indenex-Studio/\n");
                let config = if conditional {
                    std::fs::write(home.join("rewrite"), rewrite).unwrap();
                    format!("[includeIf \"gitdir:{}/.git\"]\n    path = ./rewrite\n", dir.display())
                } else {
                    rewrite
                };
                std::fs::write(home.join("gitconfig"), config).unwrap();
                let mut git = LauncherGit::new(&dir, "credential.helper=");
                git.isolated_home = Some(&home);
                let repo = "Indenex-Studio/council";
                if conditional {
                    let url = format!("https://github.com/{repo}.git");
                    let parent = std::process::Command::new("git")
                        .current_dir(&home)
                        .env_clear()
                        .env("HOME", &home)
                        .env("GIT_CONFIG_NOSYSTEM", "1")
                        .env("GIT_CONFIG_GLOBAL", home.join("gitconfig"))
                        .env("GIT_ALLOW_PROTOCOL", "")
                        .args(["ls-remote", "--get-url", &url])
                        .output()
                        .unwrap();
                    assert!(parent.status.success());
                    assert_eq!(String::from_utf8(parent.stdout).unwrap().trim(), url);
                }
                let err = git.refresh(repo, "main", true).await.unwrap_err();
                assert!(err.to_string().contains("Cannot verify the cloud launcher destination"), "{err}");
                let effective = git.run(&["remote", "get-url", "origin"]).await.unwrap();
                assert_eq!(effective.trim(), format!("{target}council.git"));
                let log = std::fs::read_to_string(home.join("git.trace")).unwrap();
                assert!(log.contains("remote get-url"));
                for forbidden in ["git clone", "git fetch", "git-remote-", "git-upload-pack", "ssh "] {
                    assert!(!log.contains(forbidden), "{log}");
                }
            }
        }
    }

    #[tokio::test]
    async fn verified_destination_reaches_fetch_with_network_disabled() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("launcher");
        let mut git = LauncherGit::new(&dir, "credential.helper=");
        git.isolated_home = Some(tmp.path());
        let err = git.refresh("Indenex-Studio/council", "main", true).await.unwrap_err();
        assert!(err.to_string().starts_with("git fetch failed"), "{err}");
        let log = std::fs::read_to_string(tmp.path().join("git.trace")).unwrap();
        let verified = log.find("remote get-url --all --push origin").unwrap();
        assert!(verified < log.find("git fetch").unwrap());
        assert!(!log.contains("git-remote-https"));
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
