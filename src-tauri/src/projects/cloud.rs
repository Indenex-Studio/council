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

use super::launcher::{allocate, Launcher};
use super::{Project, Thread};
use crate::state::AppState;
use anyhow::{bail, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};

fn gh_helper(st: &AppState) -> Result<String> {
    let gh = crate::github::gh_program(st)?;
    Ok(format!("credential.helper=!{} auth git-credential", gh.display()))
}

// Strip Git's repository-local environment from both preparation and every
// Codex invocation. Keep normal global configuration (including URL rewrites).
pub(super) const GIT_ROUTING_ENV: &[&str] = &[
    "GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_SHALLOW_FILE", "GIT_QUARANTINE_PATH",
    "GIT_IMPLICIT_WORK_TREE", "GIT_GRAFT_FILE", "GIT_NO_REPLACE_OBJECTS", "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX", "GIT_NAMESPACE", "GIT_CEILING_DIRECTORIES", "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_CONFIG", "GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS",
];

struct LauncherGit<'a> {
    dir: PathBuf,
    helper: &'a str,
    #[cfg(test)]
    isolated_home: Option<&'a Path>,
}

impl<'a> LauncherGit<'a> {
    fn new(project_dir: &Path, helper: &'a str) -> Result<Self> {
        Ok(Self {
            dir: allocate(project_dir)?,
            helper,
            #[cfg(test)]
            isolated_home: None,
        })
    }

    async fn run(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8(self.run_bytes(args).await?)?)
    }

    async fn run_bytes(&self, args: &[&str]) -> Result<Vec<u8>> {
        let mut cmd = tokio::process::Command::new("git");
        cmd.kill_on_drop(true);
        #[cfg(test)]
        if let Some(home) = self.isolated_home {
            cmd.env_clear()
                .env("HOME", home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", home.join("gitconfig"))
                .env("GIT_CEILING_DIRECTORIES", home)
                .env("GIT_ALLOW_PROTOCOL", "file")
                .env("GIT_TRACE", home.join("git.trace"));
        }
        for key in GIT_ROUTING_ENV {
            cmd.env_remove(key);
        }
        if !matches!(args[0], "fetch" | "checkout") {
            cmd.env("GIT_ALLOW_PROTOCOL", "");
        }
        if args[0] != "init" {
            cmd.args(["--git-dir=.git", "--work-tree=."]);
        }
        let out = cmd.current_dir(&self.dir)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(std::process::Stdio::null())
            .args(["-c", "gc.auto=0", "-c", "credential.helper=", "-c", self.helper])
            .args(args)
            .output()
            .await?;
        if !out.status.success() {
            bail!("git {} failed: {}", args[0], String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(out.stdout)
    }

    async fn check_origin(&self, repo: &str) -> Result<()> {
        for args in [
            &["remote", "get-url", "--all", "origin"][..],
            &["remote", "get-url", "--all", "--push", "origin"][..],
        ] {
            if !matches_destination(&self.run(args).await?, repo) {
                bail!("Cannot verify the cloud launcher destination for {repo}");
            }
        }
        Ok(())
    }

    async fn initialize(&self, repo: &str, base: &str) -> Result<()> {
        self.run(&["init", "--quiet", "--template=", "--initial-branch", base]).await?;
        // Diagnostic only. A marker on disk never authorizes cleanup.
        let record = fs::File::create_new(self.dir.join(".git/council-launcher.json"))?;
        serde_json::to_writer(record, &serde_json::json!({
            "attempt": uuid::Uuid::new_v4().to_string(), "pid": std::process::id(),
            "repo": repo, "base": base, "created_ms": crate::store::now_ms()
        }))?;
        self.run(&["remote", "add", "-t", base, "origin", &format!("https://github.com/{repo}.git")]).await?;
        self.run(&["sparse-checkout", "set", "--cone"]).await?;
        self.run(&["config", "--local", &format!("branch.{base}.remote"), "origin"]).await?;
        self.run(&["config", "--local", &format!("branch.{base}.merge"), &format!("refs/heads/{base}")]).await?;
        Ok(())
    }

    async fn prepare(self, repo: &str, base: &str) -> Result<Launcher> {
        self.initialize(repo, base).await?;
        // includeIf.gitdir and onbranch apply here, at the final path and branch.
        // Checkout can fetch missing blobs, so verify before both operations.
        self.check_origin(repo).await?;
        let branch = format!("refs/heads/{base}");
        let tracking = format!("refs/remotes/origin/{base}");
        let source = "origin";
        // Tests may substitute a local fixture after the same origin checks.
        #[cfg(test)]
        let source = match self.isolated_home {
            Some(home) if home.join("fixture.git").is_dir() => "../fixture.git",
            _ => source,
        };
        self.run(&["fetch", "--quiet", "--depth", "1", "--filter=blob:none", source, &format!("{branch}:{tracking}")]).await?;
        self.check_origin(repo).await?;
        self.run(&["checkout", "--quiet", "-B", base, "FETCH_HEAD"]).await?;
        // Take the manifest before the final clean-tree check. Accept only
        // links recorded by the checked-out commit, never arbitrary links
        // appearing in the working directory or Git metadata.
        use std::os::unix::ffi::OsStrExt;
        let tree = self.run_bytes(&["ls-tree", "-r", "-z", "HEAD"]).await?;
        let links = tree.split(|b| *b == 0)
            .filter(|row| row.starts_with(b"120000 blob "))
            .filter_map(|row| row.splitn(2, |b| *b == b'\t').nth(1))
            .map(|name| PathBuf::from(std::ffi::OsStr::from_bytes(name)))
            .collect();
        let lease = Launcher::verified(self.dir.clone(), &links);
        self.verify(repo, &branch, &tracking).await?;
        Ok(lease)
    }

    async fn verify(&self, repo: &str, branch: &str, tracking: &str) -> Result<()> {
        self.check_origin(repo).await?;
        let head = self.run(&["rev-parse", "--verify", "HEAD^{commit}"]).await?;
        if self.dir.join(".git/index.lock").try_exists()?
            || self.run(&["symbolic-ref", "HEAD"]).await?.trim() != branch
            || self.run(&["rev-parse", "--verify", "FETCH_HEAD^{commit}"]).await? != head
            || self.run(&["rev-parse", "--verify", tracking]).await? != head
            || !self.run(&["status", "--porcelain", "--untracked-files=all", "--ignored=matching"]).await?.is_empty()
        {
            bail!("Incomplete cloud launcher checkout for {repo}");
        }
        Ok(())
    }
}

// Use the same Git environment and final working directory as preparation.
// No credential helper or network access is needed for a URL lookup.
fn local_git(dir: &Path) -> LauncherGit<'_> {
    LauncherGit {
        dir: dir.to_owned(),
        helper: "credential.helper=",
        #[cfg(test)]
        isolated_home: None,
    }
}

pub(super) async fn recheck(dir: &Path, repo: &str) -> Result<()> {
    if !dir.symlink_metadata()?.is_dir() || !dir.join(".git").symlink_metadata()?.is_dir() {
        bail!("Cloud launcher directory changed");
    }
    local_git(dir).check_origin(repo).await
}

#[cfg(test)]
pub(super) async fn fixture_git(dir: &Path, args: &[&str]) {
    let mut git = local_git(dir);
    git.isolated_home = Some(dir);
    git.run(args).await.unwrap();
}

pub(super) fn matches_destination(urls: &str, repo: &str) -> bool {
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

/// The caller receives a working directory only after a verified checkout.
pub(super) async fn prepare_launcher(st: &AppState, project: &Project) -> Result<Launcher> {
    let repo = project.github_repo.as_deref().context("Cloud workers need the project's GitHub repo (Project → Settings)")?;
    crate::github::check_repo(repo)?;
    if repo.split('/').any(|part| matches!(part, "." | "..")) {
        bail!("Invalid GitHub repository");
    }
    let base = project.base_branch.as_deref().unwrap_or("main");
    let parent = st.paths.data.join("projects").join(&project.id);
    let helper = gh_helper(st)?;
    LauncherGit::new(&parent, &helper)?.prepare(repo, base).await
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
    let repo = st.store.publication_repo(thread)?.context("No GitHub repo")?;
    if !project.github_repo.as_deref().is_some_and(|r| r.eq_ignore_ascii_case(&repo)) {
        bail!("Cloud repository changed");
    }
    let branch = thread.branch.as_deref().context("No branch")?;
    let head = crate::github::branch_head(st, &repo, branch).await?;
    st.store.publication_repo(thread)?;
    Ok(head)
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

    const REPO: &str = "Indenex-Studio/council";

    fn attempt(home: &Path) -> LauncherGit<'_> {
        let mut git = LauncherGit::new(home, "credential.helper=").unwrap();
        git.isolated_home = Some(home);
        git
    }

    #[test]
    fn accepts_only_the_configured_github_destination() {
        assert!(matches_destination("https://github.com/Indenex-Studio/council.git\n", REPO));
        assert!(matches_destination("git@github.com:indenex-studio/Council.git\n", REPO));
        for url in [
            "", "https://github.com/Indenex/council.git", "https://github.com.example/Indenex-Studio/council.git",
            "https://github.com/Indenex-Studio/council.git\nhttps://github.com/other/council.git\n",
        ] {
            assert!(!matches_destination(url, REPO));
        }
    }

    #[tokio::test]
    async fn rejects_effective_rewrites_in_the_actual_checkout_before_fetch() {
        for condition in ["", "onbranch:main", "gitdir"] {
            for rewrite in ["insteadOf", "pushInsteadOf"] {
                let tmp = tempfile::tempdir().unwrap();
                let home = tmp.path().canonicalize().unwrap();
                let git = attempt(&home);
                let rule = format!("[url \"https://unexpected.invalid/\"]\n {rewrite} = https://github.com/\n");
                let config = if condition.is_empty() {
                    rule
                } else {
                    fs::write(home.join("rewrite"), rule).unwrap();
                    let test = if condition == "gitdir" { format!("gitdir:{}/.git", git.dir.display()) } else { condition.to_owned() };
                    format!("[includeIf \"{test}\"]\n path = ./rewrite\n")
                };
                fs::write(home.join("gitconfig"), config).unwrap();
                let err = git.prepare(REPO, "main").await.err().expect("rewrite must fail");
                assert!(err.to_string().contains("Cannot verify"), "{err}");
                let trace = fs::read_to_string(home.join("git.trace")).unwrap();
                assert!(trace.contains("remote get-url"));
                assert!(!trace.contains("git fetch"));
            }
        }
    }

    #[tokio::test]
    async fn attempts_never_adopt_previous_launchers_or_incomplete_state() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let legacy = home.join("cloud-launcher");
        fs::create_dir(&legacy).unwrap();
        fs::write(legacy.join("work"), "untouched").unwrap();
        let old = attempt(home);
        old.initialize("Indenex/council", "main").await.unwrap();
        assert!(old.check_origin(REPO).await.is_err());
        let abandoned = attempt(home);
        abandoned.run(&["init", "--quiet"]).await.unwrap();
        let fresh = attempt(home);
        assert_ne!(fresh.dir, abandoned.dir);
        assert_ne!(fresh.dir, old.dir);
        fresh.initialize(REPO, "main").await.unwrap();
        fresh.check_origin(REPO).await.unwrap();
        old.check_origin("Indenex/council").await.unwrap();
        assert_eq!(fs::read_to_string(legacy.join("work")).unwrap(), "untouched");
        assert!(abandoned.dir.join(".git").exists());
    }

    // The fixture starts this test in disposable processes. A checkout filter
    // pauses the first Git child while it holds index.lock. Only file transport
    // to the test repository is enabled. No Council account or CLI is involved.
    #[tokio::test]
    async fn checkout_recovery() {
        if let Some(home) = std::env::var_os("COUNCIL_TEST_LAUNCHER_HOME") {
            let home = PathBuf::from(home);
            let lease = attempt(&home).prepare(REPO, "main").await.unwrap();
            let dir = lease.path().to_owned();
            assert_eq!(fs::read_link(dir.join("external-link")).unwrap(), Path::new("../outside"));
            if std::env::var_os("COUNCIL_TEST_RETIRE").is_some() {
                lease.retire().unwrap();
                assert!(!dir.exists());
                println!("RETIRED {}", dir.display());
                return;
            }
            println!("READY {}", dir.display());
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let name = std::thread::current().name().unwrap().to_owned();
        let status = std::process::Command::new("python3")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fakes/launcher_recovery.py"))
            .arg(tmp.path())
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture"])
            .status()
            .unwrap();
        if !status.success() {
            // A failing fixture may still have a live writer. Preserve it.
            panic!("Checkout fixture failed, retained at {}", tmp.keep().display());
        }
    }
}
