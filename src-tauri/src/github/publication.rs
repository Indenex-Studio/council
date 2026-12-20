//! Publication checks shared with the T12 permission implementation.
use super::{check_repo, enabled, gh_program};
use crate::state::AppState;
use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;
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
async fn open_prs(st: &AppState, repo: &str, owner: &str, branch: &str) -> Result<Vec<Value>> {
    enabled(st)?;
    check_repo(repo)?;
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
    serde_json::from_str(&super::gh(st, &args).await?)
        .context("Could not verify open pull requests for this branch")
}

fn check_draft(pr: &Value, repo: &str, branch: &str, base: &str, url: &str) -> Result<()> {
    super::check_pr_url(repo, url)?;
    let same_repo = |side: &str| {
        pr[side]["repo"]["full_name"].as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(repo))
    };
    ensure!(
        pr["html_url"] == url && pr["state"] == "open" && pr["draft"] == true
            && same_repo("head") && same_repo("base")
            && pr["head"]["ref"] == branch && pr["base"]["ref"] == base,
        "The open pull request is not the approved draft destination"
    );
    Ok(())
}

pub(crate) async fn check_open_prs(
    st: &AppState,
    repo: &str,
    branch: &str,
    base: &str,
    expected: Option<&str>,
) -> Result<()> {
    let (owner, _) = repo.split_once('/').context("Invalid repository")?;
    let prs = open_prs(st, repo, owner, branch).await?;
    match (expected, prs.as_slice()) {
        (None, []) => Ok(()),
        (Some(url), [pr]) => check_draft(pr, repo, branch, base, url),
        _ => bail!("Unexpected or ambiguous open pull requests for {repo} branch {branch}. Check GitHub before retrying."),
    }
}

/// A transfer redirects the API route, but GitHub still interprets the owner
/// in head=owner:branch literally. Pin the repository and viewer before create.
pub(super) struct DraftTarget<'a> {
    repo: &'a str,
    branch: &'a str,
    base: &'a str,
    canonical: String,
    owner: String,
    repo_id: u64,
    author_id: u64,
}

impl<'a> DraftTarget<'a> {
    pub(super) async fn preflight(
        st: &AppState,
        repo: &'a str,
        branch: &'a str,
        base: &'a str,
    ) -> Result<Self> {
        enabled(st)?;
        check_repo(repo)?;
        let args = super::a(&["api", &format!("repos/{repo}"), "--method", "GET"]);
        let meta: Value = serde_json::from_str(&super::gh(st, &args).await?)?;
        let canonical = meta["full_name"].as_str().context("Missing canonical repository")?;
        check_repo(canonical)?;
        let owner = meta["owner"]["login"].as_str().context("Missing GitHub owner")?;
        let repo_id = meta["id"].as_u64().context("Missing GitHub repository ID")?;
        ensure!(
            repo_id > 0 && !canonical.ends_with(".git")
                && canonical.split('/').all(|s| !matches!(s, "." | "..") && !s.starts_with('-'))
                && canonical.split('/').next() == Some(owner),
            "Invalid canonical GitHub repository"
        );
        ensure!(
            open_prs(st, repo, owner, branch).await?.is_empty(),
            "An open pull request already exists for {canonical} branch {branch}"
        );
        let args = super::a(&["api", "user", "--method", "GET", "--jq", ".id"]);
        let author_id: u64 = serde_json::from_str(&super::gh(st, &args).await?)?;
        ensure!(author_id > 0, "Invalid GitHub user ID");
        Ok(Self {
            repo,
            branch,
            base,
            canonical: canonical.to_owned(),
            owner: owner.to_owned(),
            repo_id,
            author_id,
        })
    }

    pub(super) async fn readback(
        &self,
        st: &AppState,
        reviewed: &str,
        receipt: &str,
    ) -> Result<String> {
        // Follow the approved route again. If it was reassigned, the repository IDs must fail.
        let prs = open_prs(st, self.repo, &self.owner, self.branch).await?;
        let url = self.created_url(&prs, reviewed, receipt)?;
        super::verify_pr(st, &self.canonical, self.branch, self.base, &url, reviewed).await?;
        Ok(url)
    }

    fn created_url(&self, prs: &[Value], reviewed: &str, receipt: &str) -> Result<String> {
        let [pr] = prs else {
            bail!("Expected exactly one open pull request for {} branch {}", self.canonical, self.branch);
        };
        let number = pr["number"].as_u64().context("Missing draft number")?;
        let url = format!("https://github.com/{}/pull/{number}", self.canonical);
        check_draft(pr, &self.canonical, self.branch, self.base, &url)?;
        // A successful create must name this PR, even if gh printed the old spelling.
        // Never adopt an unrelated draft just because its branch matches.
        ensure!(
            receipt.trim() == url
                || receipt.trim() == format!("https://github.com/{}/pull/{number}", self.repo),
            "Unexpected GitHub draft creation response"
        );
        ensure!(
            pr["user"]["id"] == self.author_id && pr["head"]["sha"] == reviewed
                && ["head", "base"].into_iter().all(|side| {
                    let repository = &pr[side]["repo"];
                    repository["id"] == self.repo_id
                        && repository["owner"]["login"] == self.owner
                }),
            "The draft repository, author or head differs from the reviewed publication"
        );
        Ok(url)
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transferred_draft_requires_one_matching_receipt_and_readback() {
        let target = DraftTarget {
            repo: "Indenex/council",
            branch: "codex/task",
            base: "main",
            canonical: "Indenex-Studio/council".into(),
            owner: "Indenex-Studio".into(),
            repo_id: 123,
            author_id: 42,
        };
        let sha = "a".repeat(40);
        let url = "https://github.com/Indenex-Studio/council/pull/7";
        let repo = json!({"id": 123, "full_name": target.canonical, "owner": {"login": target.owner}});
        let pr = json!({
            "number": 7, "html_url": url, "state": "open", "draft": true, "user": {"id": 42},
            "head": {"repo": repo, "ref": target.branch, "sha": sha},
            "base": {"repo": repo, "ref": target.base}
        });
        let check = |prs: &[Value], out: &str| target.created_url(prs, &sha, out);
        let one = std::slice::from_ref(&pr);
        assert_eq!(check(one, url).unwrap(), url);
        assert_eq!(check(one, "https://github.com/Indenex/council/pull/7\n").unwrap(), url);
        assert!(check(&[], url).is_err());
        assert!(check(&[pr.clone(), pr.clone()], url).is_err());
        for out in [
            "",
            "https://github.com/other/council/pull/7",
            "https://github.com/Indenex-Studio/council/pull/8",
            "https://github.com/Indenex/council/pull/8\nhttps://github.com/Indenex-Studio/council/pull/7",
        ] {
            assert!(check(one, out).is_err(), "accepted {out:?}");
        }
        for (path, wrong) in [
            ("/number", json!(8)),
            ("/html_url", json!("https://github.com/other/council/pull/7")),
            ("/state", json!("closed")),
            ("/draft", json!(false)),
            ("/user/id", json!(43)),
            ("/head/ref", json!("codex/Task")),
            ("/head/sha", json!("b".repeat(40))),
            ("/base/ref", json!("release")),
            ("/head/repo/full_name", json!("fork/council")),
            ("/base/repo/full_name", json!("Indenex-Studio/other")),
            ("/head/repo/id", json!(124)),
            ("/base/repo/id", json!(124)),
            ("/head/repo/owner/login", json!("fork")),
            ("/base/repo/owner/login", json!("other")),
        ] {
            for value in [wrong, Value::Null] {
                let mut changed = pr.clone();
                *changed.pointer_mut(path).unwrap() = value;
                assert!(check(&[changed], url).is_err(), "accepted invalid {path}");
            }
        }
    }
}
