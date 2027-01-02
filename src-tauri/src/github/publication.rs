//! Publication checks shared with the T12 permission implementation.
use super::{check_repo, enabled, gh_program};
use crate::state::AppState;
use crate::store::Thread;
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

/// `original` is the old name that a verified transfer proved for this worker. Its checkout
/// may still use that name, but the push plan never does.
pub(crate) fn prepare(
    repo: &str,
    original: Option<&str>,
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
        let url = git(args)?;
        ensure!(
            destination(repo, &url) || original.is_some_and(|old| destination(old, &url)),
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

/// The repository a publication is approved for: the configured name, the name GitHub
/// uses for it now, and its immutable ID. Resolve it before asking the user, show it in
/// the question, and recheck it immediately before each write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Destination {
    configured: String,
    canonical: String,
    id: u64,
    /// The worker's reserved name, if the project already uses the new one. Only a
    /// verified transfer sets this.
    original: Option<String>,
}

async fn lookup(st: &AppState, repo: &str) -> Result<(String, u64)> {
    enabled(st)?;
    check_repo(repo)?;
    let args = super::a(&["api", &format!("repos/{repo}"), "--method", "GET"]);
    let meta: Value = serde_json::from_str(&super::gh(st, &args).await?)
        .context("Could not verify the GitHub repository")?;
    let name = meta["full_name"].as_str().context("Missing canonical repository")?;
    check_repo(name)?;
    let owner = meta["owner"]["login"].as_str().context("Missing GitHub owner")?;
    let id = meta["id"].as_u64().context("Missing GitHub repository ID")?;
    ensure!(
        id > 0 && !name.ends_with(".git")
            && name.split('/').all(|s| !matches!(s, "." | "..") && !s.starts_with('-'))
            && name.split('/').next() == Some(owner),
        "Invalid canonical GitHub repository"
    );
    Ok((name.to_owned(), id))
}

impl Destination {
    pub(crate) async fn resolve(st: &AppState, configured: &str) -> Result<Self> {
        let (canonical, id) = lookup(st, configured).await?;
        let found = Self { configured: configured.to_owned(), canonical, id, original: None };
        if found.moved() {
            // Writes use the new name, so it must lead to the same repository by itself.
            ensure!(
                lookup(st, &found.canonical).await? == (found.canonical.clone(), id),
                "Could not verify that {configured} moved to {}", found.canonical
            );
        }
        Ok(found)
    }

    /// The destination for one worker, with the old name its transfer proof covers, if any.
    pub(crate) async fn for_worker(st: &AppState, t: &Thread, configured: &str) -> Result<Self> {
        let mut found = Self::resolve(st, configured).await?;
        found.original = t.proven_original(configured)?.map(str::to_owned);
        found.check_worker(t)?;
        Ok(found)
    }

    /// The transfer proof and this destination come from separate lookups. They must agree
    /// on the repository ID. A proof never extends to a second, unproven move.
    pub(crate) fn check_worker(&self, t: &Thread) -> Result<()> {
        ensure!(
            t.proven_original(&self.configured)? == self.original.as_deref()
                && t.owner_rename.as_ref().is_none_or(|proof| proof.repository() == self.id && !self.moved()),
            "The worker's verified transfer does not lead to {}", self.describe()
        );
        Ok(())
    }

    /// Fails if an approved name now leads to another repository or another name.
    pub(crate) async fn recheck(&self, st: &AppState) -> Result<()> {
        let now = Self::resolve(st, &self.configured).await?;
        let same = match &self.original {
            Some(old) => lookup(st, old).await? == (self.canonical.clone(), self.id),
            None => true,
        };
        ensure!(
            same && now.canonical == self.canonical && now.id == self.id,
            "The GitHub repository behind {} changed after approval. Confirm the destination again.",
            self.configured
        );
        Ok(())
    }

    /// Only what GitHub plainly calls private counts: an organization's "internal" repository is
    /// open to everybody in its enterprise.
    async fn require_private(&self, st: &AppState) -> Result<()> {
        let args = super::a(&["api", &format!("repos/{}", self.canonical), "--method", "GET"]);
        let meta: Value = serde_json::from_str(&super::gh(st, &args).await?)
            .context("Could not verify the GitHub repository")?;
        ensure!(meta["id"] == self.id, "The GitHub repository behind {} changed", self.canonical);
        if meta["private"] != true || meta["visibility"] != "private" {
            return Err(NotPrivate(self.canonical.clone()).into());
        }
        Ok(())
    }

    /// The worker's origin must still be the configured or proven original name. Redirects are
    /// disabled for the push, so send it to the canonical name that was just verified.
    fn plan(&self, worktree: &Path, branch: &str, commit: &str) -> Result<Push> {
        Ok(Push {
            url: format!("https://github.com/{}.git", self.canonical),
            ..prepare(&self.configured, self.original.as_deref(), branch, commit, |args| crate::projects::git::git(worktree, args))?
        })
    }

    pub(crate) fn configured(&self) -> &str {
        &self.configured
    }

    pub(crate) fn canonical(&self) -> &str {
        &self.canonical
    }

    fn moved(&self) -> bool {
        !self.configured.eq_ignore_ascii_case(&self.canonical)
    }

    /// The old name, if GitHub redirects the configured one or this worker was reserved
    /// before a verified transfer. Only an explicit answer to a question that shows both
    /// names may then authorize a write.
    pub(crate) fn former(&self) -> Option<&str> {
        if self.moved() { Some(&self.configured) } else { self.original.as_deref() }
    }

    pub(crate) fn describe(&self) -> String {
        if let Some(old) = self.former() {
            format!("{} (GitHub repository ID {}; {old} now redirects there)", self.canonical, self.id)
        } else {
            format!("{} (GitHub repository ID {})", self.canonical, self.id)
        }
    }

    /// A saved draft may carry the name from before or after a transfer. Both lead to this
    /// verified repository. Refuse every other name, and return the current URL.
    pub(crate) fn draft_url(&self, saved: &str) -> Result<String> {
        ensure!(
            [Some(&self.canonical), Some(&self.configured), self.original.as_ref()]
                .into_iter()
                .flatten()
                .any(|repo| super::check_pr_url(repo, saved).is_ok()),
            "The saved pull request does not belong to the verified GitHub repository {}", self.canonical
        );
        let number: u64 = saved.rsplit('/').next().context("Missing pull request number")?.parse()?;
        Ok(format!("https://github.com/{}/pull/{number}", self.canonical))
    }
}

/// Look up the actual head repository and branch across *all* base branches.
/// Two results suffice to prove ambiguity. Never silently turn create into update.
/// A transfer redirects the API route, but GitHub still interprets the owner in
/// head=owner:branch literally, so both must use the canonical name.
async fn open_prs(st: &AppState, target: &Destination, branch: &str) -> Result<Vec<Value>> {
    enabled(st)?;
    let repo = target.canonical();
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
    serde_json::from_str(&super::gh(st, &args).await?)
        .context("Could not verify open pull requests for this branch")
}

/// A pull request as the list for its branch gives it.
pub(crate) struct Found {
    pub url: String,
    pub state: String,
    pub head: String,
}

/// The newest pull request for this branch, whatever became of it.
pub(crate) async fn latest_pr(st: &AppState, target: &Destination, branch: &str) -> Result<Option<Found>> {
    enabled(st)?;
    let repo = target.canonical();
    let (owner, _) = repo.split_once('/').context("Invalid repository")?;
    let args = super::a(&[
        "api", &format!("repos/{repo}/pulls"), "--method", "GET",
        "-f", "state=all", "-f", &format!("head={owner}:{branch}"), "-f", "per_page=1",
    ]);
    let found: Vec<Value> = serde_json::from_str(&super::gh(st, &args).await?).context("Could not look for pull requests of this branch")?;
    let Some(pr) = found.first() else { return Ok(None) };
    let state = if pr["merged_at"].is_string() { "merged" } else { pr["state"].as_str().context("Missing pull request state")? };
    Ok(Some(Found {
        url: pr["html_url"].as_str().context("Missing pull request URL")?.to_owned(),
        state: state.to_owned(),
        head: pr["head"]["sha"].as_str().context("Missing pull request head")?.to_owned(),
    }))
}

fn check_draft(pr: &Value, target: &Destination, branch: &str, base: &str, url: &str) -> Result<()> {
    super::check_pr_url(target.canonical(), url)?;
    let same_repo = |side: &str| {
        let repo = &pr[side]["repo"];
        repo["id"] == target.id
            && repo["full_name"].as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(target.canonical()))
    };
    ensure!(
        pr["html_url"] == url && pr["state"] == "open"
            && same_repo("head") && same_repo("base")
            && pr["head"]["ref"] == branch && pr["base"]["ref"] == base,
        "The open pull request is not the approved destination"
    );
    Ok(())
}

pub(crate) async fn check_open_prs(
    st: &AppState,
    target: &Destination,
    branch: &str,
    base: &str,
    expected: Option<&str>,
) -> Result<Option<Value>> {
    let mut prs = open_prs(st, target, branch).await?;
    match (expected, prs.as_slice()) {
        (None, []) => Ok(None),
        (Some(url), [pr]) => check_draft(pr, target, branch, base, url).map(|()| prs.pop()),
        _ => bail!("Unexpected or ambiguous open pull requests for {} branch {branch}. Check GitHub before retrying.", target.canonical()),
    }
}

/// Pin the viewer and the approved repository before create.
pub(super) struct DraftTarget<'a> {
    destination: &'a Destination,
    branch: &'a str,
    base: &'a str,
    author_id: u64,
}

impl<'a> DraftTarget<'a> {
    pub(super) async fn preflight(
        st: &AppState,
        destination: &'a Destination,
        branch: &'a str,
        base: &'a str,
    ) -> Result<Self> {
        ensure!(
            open_prs(st, destination, branch).await?.is_empty(),
            "An open pull request already exists for {} branch {branch}", destination.canonical()
        );
        let args = super::a(&["api", "user", "--method", "GET", "--jq", ".id"]);
        let author_id: u64 = serde_json::from_str(&super::gh(st, &args).await?)?;
        ensure!(author_id > 0, "Invalid GitHub user ID");
        Ok(Self { destination, branch, base, author_id })
    }

    pub(super) async fn readback(
        &self,
        st: &AppState,
        reviewed: &str,
        receipt: &str,
    ) -> Result<String> {
        // If either name was reassigned during create, this or the repository IDs must fail.
        self.destination.recheck(st).await?;
        let prs = open_prs(st, self.destination, self.branch).await?;
        let url = self.created_url(&prs, reviewed, receipt)?;
        super::verify_pr(st, self.destination.canonical(), self.branch, self.base, &url, reviewed).await?;
        Ok(url)
    }

    fn created_url(&self, prs: &[Value], reviewed: &str, receipt: &str) -> Result<String> {
        let canonical = self.destination.canonical();
        let [pr] = prs else {
            bail!("Expected exactly one open pull request for {canonical} branch {}", self.branch);
        };
        let number = pr["number"].as_u64().context("Missing draft number")?;
        let url = format!("https://github.com/{canonical}/pull/{number}");
        check_draft(pr, self.destination, self.branch, self.base, &url)?;
        // Council creates drafts and marks them ready only after verification, so a just-created PR
        // that isn't a draft is not the one this create made.
        ensure!(pr["draft"] == true, "The new pull request is not the draft Council created");
        // A successful create must name this PR. It was sent to the canonical name.
        // Never adopt an unrelated draft just because its branch matches.
        ensure!(receipt.trim() == url, "Unexpected GitHub draft creation response");
        let owner = canonical.split('/').next().context("Invalid repository")?;
        ensure!(
            pr["user"]["id"] == self.author_id && pr["head"]["sha"] == reviewed
                && ["head", "base"].into_iter()
                    .all(|side| pr[side]["repo"]["owner"]["login"] == owner),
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

/// Sends one exact commit from a worktree without any of its configuration, hooks or remotes.
struct Isolated {
    dir: tempfile::TempDir,
    objects: std::path::PathBuf,
    gh: String,
}

impl Isolated {
    async fn new(st: &AppState, worktree: &Path) -> Result<Self> {
        enabled(st)?;
        if !worktree.is_absolute() {
            bail!("Publication requires a verified local worktree. Device pushes are unsupported.")
        }
        let objects = crate::projects::git::git(worktree, &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ])?;
        let objects = Path::new(objects.trim_end()).to_owned();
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
        let found = Self { dir, objects, gh: gh.to_owned() };
        if !found.command()
            .args(["init", "--quiet", "--bare", "--template="])
            .output()
            .await?
            .status
            .success()
        {
            bail!("Could not isolate Git publication");
        }
        Ok(found)
    }

    fn command(&self) -> tokio::process::Command {
        let mut c = tokio::process::Command::new("git");
        for key in std::env::vars_os()
            .map(|(k, _)| k)
            .filter(|k| k.as_encoded_bytes().starts_with(b"GIT_"))
        {
            c.env_remove(key);
        }
        c.current_dir(self.dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "https")
            .env("GH_HOST", "github.com")
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        c
    }

    /// A plain push of that one refspec, never forced.
    async fn send(&self, _st: &AppState, plan: Push) -> Result<()> {
        let mut push = self.command();
        // Unit tests can only reach an isolated, local bare fixture.
        #[cfg(test)]
        let plan = {
            let remote = _st.paths.runtime.join("test-origin.git");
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
            .env("GIT_TRACE", _st.paths.runtime.join("push.trace"));
        let out = push
            .env("GIT_OBJECT_DIRECTORY", &self.objects)
            .args([
                "-c",
                "http.followRedirects=false",
                "-c",
                "credential.helper=",
                "-c",
                &format!("credential.helper={} auth git-credential", self.gh),
                "push",
                "--no-follow-tags",
                "--recurse-submodules=no",
                "--",
                &plan.url,
                &plan.refspec,
            ])
            .output();
        let out = tokio::time::timeout(crate::projects::git::NETWORK_LIMIT, out).await.context("git push timed out")??;
        if !out.status.success() {
            bail!("Git refused to push the approved commit")
        }
        Ok(())
    }
}

pub(crate) async fn push_branch(
    st: &AppState,
    target: &Destination,
    worktree: &Path,
    branch: &str,
    base: &str,
    existing: Option<&str>,
    approved: &str,
    check: impl Fn() -> Result<()>,
) -> Result<Tracking> {
    let isolated = Isolated::new(st, worktree).await?;
    // `cleared` belongs to the commit it was given for. Take it off before the head moves, so it
    // never covers a new commit, and so a repository that drops it on a push has nothing to drop
    // later, when Council may have cleared the new commit.
    if let (Some(url), Some(pr)) = (existing, check_open_prs(st, target, branch, base, existing).await?) {
        if super::clearance::labelled(&pr) && pr["head"]["sha"] != approved {
            check()?;
            super::clearance::remove(st, target.canonical(), url).await
                .context("Couldn't take the `cleared` label off before pushing a new commit")?;
        }
    }
    // Last network reads before push. Revalidate local state after those awaits.
    check_open_prs(st, target, branch, base, existing).await?;
    target.recheck(st).await?;
    let plan = target.plan(worktree, branch, approved)?;
    let tracking = Tracking::capture(worktree, branch)?;
    check()?;
    isolated.send(st, plan).await?;
    Ok(tracking)
}

/// Where private copies of unapproved work go. Not a branch or a tag: GitHub lists it nowhere,
/// starts no workflow for it and can't open a pull request from it, and a clone doesn't fetch it.
pub(crate) const COPIES: &str = "refs/council/unapproved/";

/// Copy the worker's exact commit to `reference`, in a private repository only. The worker's own
/// branch and its tracking ref stay as they are, so the work counts as unpublished as before.
pub(crate) async fn push_copy(
    st: &AppState,
    target: &Destination,
    worktree: &Path,
    branch: &str,
    commit: &str,
    reference: &str,
    check: impl Fn() -> Result<()>,
) -> Result<()> {
    ensure!(
        reference.strip_prefix(COPIES).is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_alphanumeric() || b"-/".contains(&b))),
        "Invalid place for a copy"
    );
    let isolated = Isolated::new(st, worktree).await?;
    target.recheck(st).await?;
    // The last read before the push: the repository may have been made public since the last copy.
    target.require_private(st).await?;
    let plan = Push { refspec: format!("{commit}:{reference}"), ..target.plan(worktree, branch, commit)? };
    check()?;
    isolated.send(st, plan).await
}

/// The repository isn't private, so unapproved work isn't copied there.
#[derive(Debug)]
pub(crate) struct NotPrivate(String);

impl std::fmt::Display for NotPrivate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} isn't a private repository", self.0)
    }
}

impl std::error::Error for NotPrivate {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transferred_draft_requires_one_matching_receipt_and_readback() {
        let destination = Destination {
            configured: "Indenex/council".into(),
            canonical: "Indenex-Studio/council".into(),
            id: 123,
            original: None,
        };
        let target = DraftTarget {
            destination: &destination,
            branch: "codex/task",
            base: "main",
            author_id: 42,
        };
        let sha = "a".repeat(40);
        let url = "https://github.com/Indenex-Studio/council/pull/7";
        let repo = json!({"id": 123, "full_name": "Indenex-Studio/council", "owner": {"login": "Indenex-Studio"}});
        let pr = json!({
            "number": 7, "html_url": url, "state": "open", "draft": true, "user": {"id": 42},
            "head": {"repo": repo, "ref": target.branch, "sha": sha},
            "base": {"repo": repo, "ref": target.base}
        });
        let check = |prs: &[Value], out: &str| target.created_url(prs, &sha, out);
        let one = std::slice::from_ref(&pr);
        assert_eq!(check(one, url).unwrap(), url);
        assert_eq!(check(one, &format!("{url}\n")).unwrap(), url);
        assert!(check(&[], url).is_err());
        assert!(check(&[pr.clone(), pr.clone()], url).is_err());
        for out in [
            "",
            // Create is sent to the canonical name, so the old one is not its receipt.
            "https://github.com/Indenex/council/pull/7",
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

    #[test]
    fn saved_draft_urls_are_bound_to_the_verified_destination() {
        let moved = Destination { configured: "org/demo".into(), canonical: "new-org/demo".into(), id: 123, original: None };
        let url = "https://github.com/new-org/demo/pull/7";
        for saved in [url, "https://github.com/org/demo/pull/7", "https://github.com/Org/Demo/pull/7"] {
            assert_eq!(moved.draft_url(saved).unwrap(), url);
        }
        for saved in [
            "",
            "https://github.com/other/demo/pull/7",
            "https://github.com/new-org/demo/pull/0",
            "https://github.com/new-org/demo/pull/7/files",
            "https://example.com/new-org/demo/pull/7",
        ] {
            assert!(moved.draft_url(saved).is_err(), "accepted {saved:?}");
        }
        assert!(moved.moved() && moved.describe().contains("new-org/demo") && moved.describe().contains("123"));
        // The project uses the new name. Only a transfer proof admits the old one.
        let current = Destination { configured: "new-org/demo".into(), ..moved.clone() };
        let old = "https://github.com/org/demo/pull/7";
        assert!(current.former().is_none() && current.draft_url(old).is_err());
        let proven = Destination { original: Some("org/demo".into()), ..current };
        assert_eq!(proven.draft_url(old).unwrap(), url);
        assert_eq!(proven.former(), Some("org/demo"));
        assert!(proven.describe().contains("new-org/demo (") && proven.describe().contains("; org/demo now"));
        // Someone reused the old name. A draft saved under the new one isn't theirs.
        let reused = Destination { configured: "org/demo".into(), canonical: "org/demo".into(), id: 999, original: None };
        assert!(reused.former().is_none() && reused.draft_url(url).is_err());
        // GitHub names are case-insensitive, so this is not a transfer.
        assert!(!Destination { configured: "Org/Demo".into(), ..reused }.moved());
    }
}
