//! Publication checks shared with the T12 permission implementation.
use super::{check_repo, enabled, gh_program};
use crate::state::AppState;
use anyhow::{bail, ensure, Context, Result};
use std::path::Path;

pub(crate) fn local_head(
    branch: &str,
    mut git: impl FnMut(&[&str]) -> Result<String>,
) -> Result<String> {
    ensure!(
        !branch.is_empty()
            && !branch.starts_with('-')
            && branch
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_./".contains(&c)),
        "Invalid worker branch"
    );
    let reference = format!("refs/heads/{branch}");
    git(&["check-ref-format", &reference])?;
    ensure!(
        git(&["symbolic-ref", "--quiet", "HEAD"])?.trim_end() == reference,
        "The worktree is not on the stored worker branch"
    );
    let head = git(&["rev-parse", "--verify", "HEAD^{commit}"])?
        .trim_end()
        .to_owned();
    ensure!(
        head.len() == 40 && head.bytes().all(|b| b.is_ascii_hexdigit()),
        "Expected a full GitHub commit id"
    );
    ensure!(
        git(&["rev-parse", "--verify", &format!("{reference}^{{commit}}")])?.trim_end() == head,
        "The worker branch changed during verification"
    );
    Ok(head)
}

fn destination(repo: &str, raw: &str) -> bool {
    let Some(url) = raw.strip_suffix('\n') else {
        return false;
    };
    [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .any(|prefix| {
        url.strip_prefix(prefix).is_some_and(|name| {
            name.eq_ignore_ascii_case(repo) || name.eq_ignore_ascii_case(&format!("{repo}.git"))
        })
    })
}

#[derive(Debug)]
pub struct Push {
    pub url: String,
    pub refspec: String,
}

pub(crate) fn prepare(
    repo: &str,
    branch: &str,
    approved: &str,
    mut git: impl FnMut(&[&str]) -> Result<String>,
) -> Result<Push> {
    ensure!(
        check_repo(repo).is_ok()
            && !repo.ends_with(".git")
            && !repo.split('/').any(|x| matches!(x, "." | "..")),
        "Invalid GitHub repository"
    );
    // Git expands insteadOf and pushInsteadOf here. Reject multiple destinations, even
    // when the first URL matches. Never include a potentially credentialed URL in errors.
    for args in [
        &["remote", "get-url", "--all", "origin"][..],
        &["remote", "get-url", "--push", "--all", "origin"],
    ] {
        ensure!(
            destination(repo, &git(args)?),
            "The worker origin or push destination differs from the approved GitHub repository"
        );
    }
    ensure!(
        local_head(branch, git)? == approved,
        "The branch changed after approval"
    );
    Ok(Push {
        url: format!("https://github.com/{repo}.git"),
        refspec: format!("{approved}:refs/heads/{branch}"),
    })
}

/// Look up the actual head repository and branch across *all* base branches.
/// Two results suffice to prove ambiguity. Never silently turn create into update.
pub(crate) async fn check_open_prs(
    st: &AppState,
    repo: &str,
    branch: &str,
    base: &str,
    expected: Option<&str>,
) -> Result<()> {
    enabled(st)?;
    check_repo(repo)?;
    let (owner, _) = repo.split_once('/').context("Invalid repository")?;
    let args = super::a(&[
        "api",
        &format!("repos/{repo}/pulls"),
        "--method",
        "GET",
        "-f",
        "state=open",
        "-f",
        &format!("head={owner}:{branch}"),
        "-f",
        "per_page=2",
    ]);
    let prs: Vec<serde_json::Value> = serde_json::from_str(&super::gh(st, &args).await?)
        .context("Could not verify open pull requests for this branch")?;
    match (expected, prs.as_slice()) {
        (None, []) => Ok(()),
        (Some(url), [pr]) => {
            super::check_pr_url(repo, url)?;
            let same_repo = |side: &str| pr[side]["repo"]["full_name"].as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(repo));
            ensure!(
                pr["html_url"] == url && pr["state"] == "open" && pr["draft"] == true
                && same_repo("head") && same_repo("base")
                && pr["head"]["ref"] == branch && pr["base"]["ref"] == base,
                "The open pull request is not the approved draft destination"
            );
            Ok(())
        }
        _ => bail!("Unexpected or ambiguous open pull requests for {repo} branch {branch}. Check GitHub before retrying."),
    }
}

/// The isolated push cannot update origin/* in the worker checkout. Remember
/// the old value before pushing so a concurrent fetch always wins.
pub(crate) struct Tracking {
    reference: String,
    previous: String,
}

impl Tracking {
    fn capture(worktree: &Path, branch: &str) -> Result<Self> {
        let reference = format!("refs/remotes/origin/{branch}");
        let refs = crate::projects::git::git(
            worktree,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname) %(symref)",
                &reference,
            ],
        )?;
        let previous = if refs.is_empty() {
            "0".repeat(40)
        } else {
            let fields: Vec<_> = refs.split_whitespace().collect();
            ensure!(
                fields.len() == 2 && fields[0] == reference,
                "Ambiguous or symbolic tracking ref"
            );
            fields[1].to_owned()
        };
        Ok(Self {
            reference,
            previous,
        })
    }

    /// Caller rechecks the reserved checkout, destination and reviewed SHA
    /// after verifying the remote. Never follow a symbolic ref or run hooks.
    pub(crate) fn verified(self, worktree: &Path, sha: &str) -> Result<()> {
        crate::projects::git::git(
            worktree,
            &[
                "-c",
                "core.hooksPath=/dev/null",
                "update-ref",
                "--no-deref",
                &self.reference,
                sha,
                &self.previous,
            ],
        )
        .context("Tracking ref changed or unavailable after push. Fetch origin to reconcile")?;
        Ok(())
    }
}

pub(crate) async fn push_branch(
    st: &AppState,
    repo: &str,
    worktree: &Path,
    branch: &str,
    base: &str,
    existing: Option<&str>,
    approved: &str,
    check: impl Fn() -> Result<()>,
) -> Result<Tracking> {
    enabled(st)?;
    check_repo(repo)?;
    if !worktree.is_absolute() {
        bail!("Publication requires a verified local worktree. Device pushes are unsupported.")
    }
    let git = |args: &[&str]| crate::projects::git::git(worktree, args);
    let objects = git(&[
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        "objects",
    ])?;
    let objects = Path::new(objects.trim_end());
    if !objects.is_absolute() || !objects.is_dir() {
        bail!("Invalid Git object directory")
    }
    let gh_path = gh_program(st)?;
    let gh = gh_path.to_str().context("Invalid gh path")?;
    if !gh_path.is_absolute()
        || !gh
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/-._+".contains(&c))
    {
        bail!("Choose a simple absolute gh executable path before publishing");
    }
    let dir = tempfile::Builder::new()
        .prefix("publish-")
        .tempdir_in(&st.paths.runtime)?;
    let isolated = || {
        let mut c = tokio::process::Command::new("git");
        for key in std::env::vars_os()
            .map(|(k, _)| k)
            .filter(|k| k.as_encoded_bytes().starts_with(b"GIT_"))
        {
            c.env_remove(key);
        }
        c.current_dir(dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "https")
            .env("GH_HOST", "github.com")
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        c
    };
    if !isolated()
        .args(["init", "--quiet", "--bare", "--template="])
        .output()
        .await?
        .status
        .success()
    {
        bail!("Could not isolate Git publication");
    }
    // Last network read before push. Revalidate local state after that await.
    check_open_prs(st, repo, branch, base, existing).await?;
    let plan = prepare(repo, branch, approved, git)?;
    let tracking = Tracking::capture(worktree, branch)?;
    check()?;
    let mut push = isolated();
    // Unit tests can only reach an isolated, local bare fixture.
    #[cfg(test)]
    let plan = {
        let remote = st.paths.runtime.join("test-origin.git");
        if remote.is_dir() {
            Push {
                url: remote.display().to_string(),
                ..plan
            }
        } else {
            plan
        }
    };
    #[cfg(test)]
    push.env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TRACE", st.paths.runtime.join("push.trace"));
    let out = push
        .env("GIT_OBJECT_DIRECTORY", objects)
        .args([
            "-c",
            "http.followRedirects=false",
            "-c",
            "credential.helper=",
            "-c",
            &format!("credential.helper={gh} auth git-credential"),
            "push",
            "--no-follow-tags",
            "--recurse-submodules=no",
            "--",
            &plan.url,
            &plan.refspec,
        ])
        .output()
        .await?;
    if !out.status.success() {
        bail!("Git refused to push the approved commit")
    }
    Ok(tracking)
}
