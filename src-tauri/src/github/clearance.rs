//! The `cleared` label: how Council tells a repository that merges its own pull requests that a
//! review passed on the exact commit at the head. Council adds it only from its own publication
//! step, only where the repository already has that label, and takes it off again when it no longer
//! holds. It never merges, and no tool or worker can ask for the label.
use super::{a, check_pr_url, enabled, gh, names, verify_pr};
use crate::state::AppState;
use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;

pub(crate) const LABEL: &str = "cleared";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Clearance {
    Added,
    /// The label was already on this commit.
    Kept,
    /// The repository has no `cleared` label, so it doesn't merge by it. Council never creates it.
    Unused,
}

fn number(repo: &str, url: &str) -> Result<u64> {
    check_pr_url(repo, url)?;
    url.rsplit('/').next().and_then(|n| n.parse().ok()).context("Missing pull request number")
}

/// The one command that adds the label. `check_args` refuses it in every other form.
fn add_args(repo: &str, number: u64) -> Vec<String> {
    a(&["api", &format!("repos/{repo}/issues/{number}/labels"), "--method", "POST", "-f", &format!("labels[]={LABEL}")])
}

pub(super) fn is_add(args: &[String]) -> bool {
    let Some(path) = args.get(1).and_then(|p| p.strip_prefix("repos/")).and_then(|p| p.strip_suffix("/labels")) else { return false };
    let Some((repo, n)) = path.split_once("/issues/") else { return false };
    super::check_repo(repo).is_ok() && n.parse().is_ok_and(|n| args == add_args(repo, n))
}

struct Seen {
    head: String,
    open: bool,
    labelled: bool,
}

async fn look(st: &AppState, repo: &str, url: &str) -> Result<Seen> {
    enabled(st)?;
    check_pr_url(repo, url)?;
    let v: Value = serde_json::from_str(&gh(st, &a(&["pr", "view", url, "--json", "url,state,headRefOid,labels"])).await?)?;
    ensure!(v["url"] == url, "Unexpected pull request");
    Ok(Seen {
        head: v["headRefOid"].as_str().context("Missing pull request head")?.to_owned(),
        open: v["state"] == "OPEN",
        labelled: labelled(&v),
    })
}

/// Whether a pull request, as `gh pr view` or the REST API gives it, carries the label.
pub(super) fn labelled(pr: &Value) -> bool {
    names(&pr["labels"], "name").iter().any(|l| l.eq_ignore_ascii_case(LABEL))
}

/// Whether the open pull request's head is `sha`.
pub(crate) async fn at(st: &AppState, repo: &str, url: &str, sha: &str) -> Result<bool> {
    let pr = look(st, repo, url).await?;
    Ok(pr.open && pr.head == sha)
}

/// Label the open pull request as cleared at `sha`. GitHub can't tie a label to a commit, so the
/// head and the review (`check`) are read again afterwards, and the label comes off if either moved.
pub(crate) async fn add(st: &AppState, repo: &str, url: &str, branch: &str, base: &str, sha: &str, check: &(dyn Fn() -> Result<()> + Sync)) -> Result<Clearance> {
    enabled(st)?;
    let number = number(repo, url)?;
    let known: Value = serde_json::from_str(&gh(st, &a(&["label", "list", "--repo", repo, "--limit", "500", "--json", "name"])).await?)?;
    if !names(&known, "name").iter().any(|l| l.eq_ignore_ascii_case(LABEL)) {
        return Ok(Clearance::Unused);
    }
    let had = look(st, repo, url).await?.labelled;
    verify_pr(st, repo, branch, base, url, sha).await?;
    check()?;
    let added = if had { Ok(()) } else { gh(st, &add_args(repo, number)).await.map(|_| ()) };
    // Also after an unclear answer: the label may be on.
    let holds = async {
        added?;
        let pr = look(st, repo, url).await?;
        ensure!(pr.head == sha, "the pull request got a new commit meanwhile");
        ensure!(pr.labelled || !pr.open, "the label didn't stay on");
        check()
    }
    .await;
    if let Err(e) = holds {
        if let Err(left) = remove(st, repo, url).await {
            bail!("{e:#}. Council couldn't confirm that `{LABEL}` is off again ({left:#}): check {url} now, because the repository may merge it");
        }
        return Err(e);
    }
    Ok(if had { Clearance::Kept } else { Clearance::Added })
}

/// Take the label off an open pull request. Returns whether it was on.
pub(crate) async fn remove(st: &AppState, repo: &str, url: &str) -> Result<bool> {
    let number = number(repo, url)?;
    let pr = look(st, repo, url).await?;
    if !pr.open || !pr.labelled {
        return Ok(false);
    }
    gh(st, &a(&["api", &format!("repos/{repo}/issues/{number}/labels/{LABEL}"), "--method", "DELETE"])).await?;
    Ok(true)
}

/// Take the label off only if the pull request is still at `sha`: a verdict on another commit says
/// nothing about this one.
pub(crate) async fn remove_at(st: &AppState, repo: &str, url: &str, sha: &str) -> Result<bool> {
    Ok(at(st, repo, url, sha).await? && remove(st, repo, url).await?)
}

#[cfg(test)]
mod tests {
    use super::super::check_args;
    use super::*;

    #[test]
    fn only_the_clearance_step_can_add_the_label() {
        assert!(check_args(&add_args("X/H", 5)).is_ok());
        for bad in [
            &["api", "repos/X/H/issues/5/labels", "--method", "POST", "-f", "labels[]=Cleared"][..],
            &["api", "repos/X/H/issues/5/labels", "--method", "PUT", "-f", "labels[]=cleared"],
            &["api", "repos/X/H/issues/5/labels", "--method", "POST", "-f", "labels[]=bug", "-f", "labels[]=cleared"],
            &["api", "repos/X/H/issues/x/labels", "--method", "POST", "-f", "labels[]=cleared"],
            &["issue", "edit", "5", "--add-label", "bug,cleared"],
            &["issue", "edit", "5", "--add-label", " cleared "],
            &["issue", "edit", "5", "--add-label=cleared"],
            &["pr", "create", "--label", "cleared"],
        ] {
            assert!(check_args(&a(bad)).is_err(), "{bad:?}");
        }
    }
}
