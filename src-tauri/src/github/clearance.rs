//! The `cleared` label: how Council tells a repository that merges its own pull requests that a
//! review passed on the exact commit at the head. Council adds it only from its own publication
//! step, only where the repository already has that label, and takes it off again when it no longer
//! holds. It never merges, and no tool or worker can ask for the label.
use super::{a, check_pr_url, enabled, gh, names, robot, verify_pr};
use crate::state::AppState;
use crate::store::now_ms;
use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;

pub(crate) const LABEL: &str = "cleared";
/// In the error of [`add`] when somebody else took a label off that was on.
pub(crate) const TAKEN_OFF: &str = "somebody took the label off meanwhile";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Clearance {
    Added,
    /// The label was already on this commit.
    Kept,
    /// The repository has no `cleared` label, so it doesn't merge by it. Council never creates it.
    Unused,
    /// The repository's robot refuses a label on a commit pushed less than `minutes` ago, and then
    /// wants another review. So the label isn't on yet: it may go on from `until` (milliseconds).
    Waits { until: i64, minutes: i64 },
}

const MINUTE: i64 = 60_000;
/// Waited on top, for a clock that differs a little from GitHub's.
const MARGIN: i64 = MINUTE;

/// The wait that the repository's robot still wants for this commit. `waited`: Council has already
/// waited for it once, so a push that GitHub's log still doesn't show no longer counts as a new one.
async fn wait(st: &AppState, repo: &str, branch: &str, sha: &str, waited: bool) -> Result<Option<Clearance>> {
    let Some(minutes) = robot::clear_window(st, repo).await? else { return Ok(None) };
    let now = now_ms();
    let pushed = match robot::pushed_at(st, repo, branch, sha).await? {
        Some(at) => at,
        None if waited => return Ok(None),
        None => now,
    };
    let until = pushed + minutes * MINUTE + MARGIN;
    Ok((now < until).then_some(Clearance::Waits { until, minutes }))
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

pub(crate) struct Seen {
    pub head: String,
    pub open: bool,
    pub merged: bool,
    pub draft: bool,
    /// Labelled to keep it from merging.
    pub held: bool,
    pub labelled: bool,
}

pub(crate) async fn look(st: &AppState, repo: &str, url: &str) -> Result<Seen> {
    enabled(st)?;
    check_pr_url(repo, url)?;
    let v: Value = serde_json::from_str(&gh(st, &a(&["pr", "view", url, "--json", "url,state,isDraft,headRefOid,labels"])).await?)?;
    ensure!(v["url"] == url, "Unexpected pull request");
    Ok(Seen {
        head: v["headRefOid"].as_str().context("Missing pull request head")?.to_owned(),
        open: v["state"] == "OPEN",
        merged: v["state"] == "MERGED",
        draft: v["isDraft"] == true,
        held: on_hold(&v),
        labelled: labelled(&v),
    })
}

/// An open pull request, as [`open_now`] reads it.
#[derive(Debug, Clone)]
pub(crate) struct OpenPr {
    pub head: String,
    pub labelled: bool,
    pub held: bool,
}

/// The repository's open pull requests by URL. None when
/// there are more than one read returns, so that a missing one isn't taken for closed.
pub(crate) async fn open_now(st: &AppState, repo: &str) -> Result<Option<std::collections::HashMap<String, OpenPr>>> {
    const MOST: usize = 300;
    enabled(st)?;
    super::check_repo(repo)?;
    let args = a(&["pr", "list", "--repo", repo, "--state", "open", "--limit", &MOST.to_string(), "--json", "url,labels,headRefOid"]);
    let found: Vec<Value> = serde_json::from_str(&super::gh_within(st, &args, std::time::Duration::from_secs(15)).await?)?;
    if found.len() >= MOST {
        return Ok(None);
    }
    Ok(Some(found.iter().filter_map(|v| {
        let head = v["headRefOid"].as_str().unwrap_or_default().to_owned();
        Some((v["url"].as_str()?.to_owned(), OpenPr { head, labelled: labelled(v), held: on_hold(v) }))
    }).collect()))
}

fn on_hold(pr: &Value) -> bool {
    names(&pr["labels"], "name").iter().any(|l| ["hold", "do-not-merge"].iter().any(|h| l.eq_ignore_ascii_case(h)))
}

/// Whether a pull request, as `gh pr view` or the REST API gives it, carries the label.
pub(super) fn labelled(pr: &Value) -> bool {
    names(&pr["labels"], "name").iter().any(|l| l.eq_ignore_ascii_case(LABEL))
}

/// Whether the repository has the label, and so may merge by it.
pub(crate) async fn used(st: &AppState, repo: &str) -> Result<bool> {
    enabled(st)?;
    super::check_repo(repo)?;
    let known: Value = serde_json::from_str(&gh(st, &a(&["label", "list", "--repo", repo, "--limit", "500", "--json", "name"])).await?)?;
    Ok(names(&known, "name").iter().any(|l| l.eq_ignore_ascii_case(LABEL)))
}

/// Whether somebody ever turned this pull request back into a draft, as opposed to one that was
/// opened as a draft and never marked ready.
pub(crate) async fn put_back_to_draft(st: &AppState, repo: &str, url: &str) -> Result<bool> {
    enabled(st)?;
    let path = format!("repos/{repo}/issues/{}/events?per_page=100", number(repo, url)?);
    // One count for each page.
    let out = gh(st, &a(&["api", &path, "--method", "GET", "--paginate", "--jq", r#"[.[]|select(.event=="convert_to_draft")]|length"#])).await?;
    let counts = out.split_whitespace().map(|n| n.parse::<u64>().context("Unexpected pull request events")).collect::<Result<Vec<_>>>()?;
    ensure!(!counts.is_empty(), "Unexpected pull request events");
    Ok(counts.iter().any(|n| *n > 0))
}

/// Label the open pull request as cleared at `sha`. GitHub can't tie a label to a commit, so the
/// head and the review (`check`) are read again afterwards. On any failure the label comes off, also
/// one that was already on, and the error says whether that worked. When the repository's robot would
/// refuse the label because the commit is too new, it isn't put on (see [`Clearance::Waits`]).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn add(st: &AppState, repo: &str, url: &str, branch: &str, base: &str, sha: &str, waited: bool, check: &(dyn Fn() -> Result<()> + Sync)) -> Result<Clearance> {
    enabled(st)?;
    let number = number(repo, url)?;
    let done: Result<Clearance> = async {
        if !used(st, repo).await? {
            return Ok(Clearance::Unused);
        }
        let had = look(st, repo, url).await?.labelled;
        if !had {
            if let Some(waits) = wait(st, repo, branch, sha, waited).await? {
                check()?;
                return Ok(waits);
            }
        }
        verify_pr(st, repo, branch, base, url, sha).await?;
        check()?;
        if !had {
            gh(st, &add_args(repo, number)).await?;
        }
        let pr = look(st, repo, url).await?;
        ensure!(pr.head == sha, "the pull request got a new commit meanwhile");
        ensure!(pr.labelled || !pr.open, "{}", if had { TAKEN_OFF } else { "the label didn't stay on" });
        check()?;
        Ok(if had { Clearance::Kept } else { Clearance::Added })
    }
    .await;
    match done {
        Ok(c) => Ok(c),
        Err(e) => match remove(st, repo, url).await {
            Ok(()) => bail!("{e:#}. The label is off, so GitHub won't merge it by itself"),
            Err(left) => bail!("{e:#}. Council couldn't confirm that `{LABEL}` is off ({left:#}): check {url} now, because GitHub may merge it"),
        },
    }
}

/// Take the label off, whatever an earlier read said: an add of unknown outcome may have landed.
/// Success means it was read as off afterwards.
pub(crate) async fn remove(st: &AppState, repo: &str, url: &str) -> Result<()> {
    let number = number(repo, url)?;
    let sent = gh(st, &a(&["api", &format!("repos/{repo}/issues/{number}/labels/{LABEL}"), "--method", "DELETE"])).await;
    // "Not found" is also the answer when it was off already. The read below decides.
    if let Err(e) = sent {
        if !format!("{e:#}").contains("HTTP 404") {
            return Err(e);
        }
    }
    ensure!(!look(st, repo, url).await?.labelled, "the label is still on");
    Ok(())
}

/// Take the label off only if the pull request is still open at `sha`: a verdict on another commit
/// says nothing about this one. Returns None when it took the label off, else what it saw instead.
pub(crate) async fn remove_at(st: &AppState, repo: &str, url: &str, sha: &str) -> Result<Option<Seen>> {
    let pr = look(st, repo, url).await?;
    if !pr.open || pr.head != sha || !pr.labelled {
        return Ok(Some(pr));
    }
    remove(st, repo, url).await?;
    Ok(None)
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
            &["label", "create", "Cleared", "--repo", "X/H"],
            // `gh` reads a label argument as CSV.
            &["issue", "edit", "5", "--add-label", "\"cleared\""],
            &["issue", "edit", "5", "--add-label", "cleared\nx"],
            &["issue", "edit", "5", "--add-label", "\"cle\"\"ared\""],
        ] {
            assert!(check_args(&a(bad)).is_err(), "{bad:?}");
        }
    }
}
