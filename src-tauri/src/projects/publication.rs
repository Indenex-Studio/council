//! Bind confirmation, publication and the final timeline entry to the same reviewed snapshot.
use super::{current_head, emit, emit_item, git, note, verify_review_sha};
use crate::{
    chats::Sink,
    github,
    state::AppState,
    store::{Item, Thread},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::json;
use std::path::Path;

pub struct Approval {
    pub commit: String,
    pub repo: String,
    pub(super) review: Item,
    signoff: Option<Item>,
    consent: Option<String>,
}

pub(super) fn local_head(t: &Thread) -> Result<String> {
    let wt = Path::new(t.worktree_path.as_deref().context("Missing worktree")?);
    let branch = t.branch.as_deref().context("Missing worker branch")?;
    github::publication::local_head(branch, |args| git::git(wt, args))
}

fn invalidate(st: &AppState, sink: &Sink, review: &Item) -> Result<()> {
    let mut data = review.data.clone().unwrap_or_default();
    data["invalidated"] = json!(true);
    let item = st
        .store
        .update_item(&review.id, None, Some(&data), Some("stale"))?;
    emit(
        sink,
        &review.thread_id,
        "item_updated",
        json!({"item": item}),
    );
    Ok(())
}

pub async fn review_gate(st: &AppState, t: &Thread) -> Result<Approval> {
    capture(st, &st.sink(), t).await
}

async fn capture(st: &AppState, sink: &Sink, t: &Thread) -> Result<Approval> {
    let consent = crate::store::auto_merge::consent(&st.store.conn(), &t.project_id)?;
    let commit = current_head(st, t).await?;
    let items = st.store.items(&t.id, None)?;
    let latest = |kind: &str| items.iter().rev().find(|i| i.kind == kind);
    let review =
        latest("review").context("No review yet: start a read-only reviewer on this branch")?;
    let d = review.data.as_ref().context("Missing review data")?;
    ensure!(
        d["invalidated"] != true,
        "The previous review is stale. Review the current head again."
    );
    ensure!(
        review.status.as_deref() == Some("passed") && d["passed"] == true,
        "The latest review failed: {}",
        review.text
    );
    if d["branch"].as_str() != t.branch.as_deref()
        || d["commit"] != commit
        || verify_review_sha(d["expected_sha"].as_str(), &commit).is_err()
    {
        invalidate(st, sink, review)?;
        bail!("The review does not identify the current branch and commit. Review it again.");
    }
    // Older workers can have visual decisions without the graphical-work flag.
    // Their latest sign-off is just as binding as a graphical worker's.
    let signoff = if t.visual || latest("signoff").is_some() {
        let item = latest("signoff").context("The user hasn't signed off the visuals yet")?;
        let data = item.data.as_ref().context("Missing visual decision data")?;
        ensure!(
            item.status.as_deref() == Some("approved") && data["approved"] == true,
            "The user asked for changes to the visuals: {}",
            item.text
        );
        ensure!(
            data["branch"].as_str() == t.branch.as_deref() && data["commit"] == commit,
            "The visual sign-off no longer matches the worker branch and commit"
        );
        Some(item.clone())
    } else {
        None
    };
    let repo = st
        .store
        .project(&t.project_id)?
        .github_repo
        .context("Set the project's GitHub repo first")?;
    let approval = Approval {
        commit,
        repo,
        review: review.clone(),
        signoff,
        consent,
    };
    approval.check(st, t, None, false)?;
    Ok(approval)
}

impl Approval {
    pub(crate) fn enrollment_notice(&self) -> &'static str {
        if self.consent.is_some() {
            " For eligible Council drafts this also authorizes GitHub auto-merge after you mark ready. Later pushes may merge after fresh GitHub review and checks."
        } else {
            ""
        }
    }

    fn check(
        &self,
        st: &AppState,
        t: &Thread,
        finish: Option<(&str, &str, bool)>,
        claim: bool,
    ) -> Result<Option<Item>> {
        let branch = t.branch.as_deref().context("No worker branch")?;
        let base = t.base.as_deref().context("Missing base")?;
        github::check_repo(&self.repo)?;
        ensure!(
            self.repo
                .split('/')
                .all(|s| !matches!(s, "." | "..") && !s.starts_with('-'))
                && !self.repo.ends_with(".git"),
            "Invalid publication repository"
        );
        ensure!(
            branch != base && !matches!(branch, "main" | "master" | "prod" | "production"),
            "Only worker branches may be published"
        );
        if t.cloud {
            st.store.require_cloud_session(t)?;
        } else {
            let wt = Path::new(
                t.worktree_path
                    .as_deref()
                    .context("Missing worker checkout")?,
            );
            ensure!(wt.is_absolute(), "Council cannot isolate publication on a device. Publish from a verified local checkout.");
            let project = st.store.project(&t.project_id)?;
            let root = Path::new(
                project
                    .repo_path
                    .as_deref()
                    .context("Missing project checkout")?,
            );
            let common = |dir: &Path| {
                git::git(
                    dir,
                    &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                )
            };
            ensure!(
                common(wt)? == common(root)?,
                "Worker checkout belongs to a different repository"
            );
            ensure!(
                git::git(wt, &["status", "--porcelain", "--untracked-files=normal"])?.is_empty(),
                "The worktree has uncommitted changes"
            );
            github::publication::prepare(&self.repo, branch, &self.commit, |args| {
                git::git(wt, args)
            })?;
        }
        st.store.publication_checkpoint(
            t,
            &self.repo,
            &self.review,
            self.signoff.as_ref(),
            finish,
            self.consent.as_deref(),
            claim,
        )
    }
}

pub async fn open_pr(
    st: &AppState,
    sink: &Sink,
    thread_id: &str,
    title: &str,
    closes: bool,
) -> Result<String> {
    let t = st.store.thread(thread_id)?;
    // This command is also exposed to paired devices. Only the separate
    // desktop action or an explicitly confirmed MCP publication can opt in.
    let mut approved = capture(st, sink, &t).await?;
    approved.consent = None;
    publish_reviewed(st, sink, &t, &approved, title, closes, None).await
}

pub(crate) async fn publish_reviewed(
    st: &AppState,
    sink: &Sink,
    t: &Thread,
    approved: &Approval,
    title: &str,
    closes: bool,
    existing: Option<&str>,
) -> Result<String> {
    let repo = &approved.repo;
    let branch = t.branch.as_deref().context("Missing branch")?;
    let base = t.base.as_deref().context("Missing base")?;
    let sha = &approved.commit;
    let check = || approved.check(st, t, None, false).map(|_| ());
    let result: Result<String> = async {
        check()?;
        if let Some(url) = existing {
            ensure!(Some(url) == t.pr_url.as_deref(), "Unexpected pull request");
            github::check_pr_url(repo, url)?;
        } else if let Some(url) = t.pr_url.as_deref() {
            // Desktop entry points must not turn an update into a new PR. Check again
            // after an MCP confirmation in case a closed PR was reopened.
            github::check_pr_url(repo, url)?;
            let pr = github::pr_state(st, url).await?;
            ensure!(
                pr.url == url && matches!(pr.state.as_str(), "CLOSED" | "MERGED"),
                "An existing pull request must be verified as an update"
            );
            check()?;
        }
        let tracking = if !t.cloud {
            let wt = Path::new(t.worktree_path.as_deref().context("No worktree")?);
            let tracking =
                github::publication::push_branch(st, repo, wt, branch, base, existing, sha, &check)
                    .await?;
            check()?;
            Some((wt, tracking))
        } else {
            None
        };
        let url = if let Some(url) = existing {
            github::publication::check_open_prs(st, repo, branch, base, Some(url)).await?;
            github::verify_pr(st, repo, branch, base, url, sha).await?;
            url.to_owned()
        } else {
            let summary = st
                .store
                .items(&t.id, None)?
                .into_iter()
                .rev()
                .find(|i| i.kind == "assistant")
                .map(|i| i.text)
                .unwrap_or_default();
            let body = github::pr_body(&t.backend, t.issue, closes, &summary);
            let title = if title.trim().is_empty() {
                &t.title
            } else {
                title.trim()
            };
            github::open_pr_for_pushed(
                st, repo, branch, base, title, &body, &t.backend, sha, &check,
            )
            .await?
        };
        ensure!(
            github::branch_head(st, repo, branch).await?.as_ref() == Some(sha),
            "Remote branch changed after review"
        );
        if let Some((wt, tracking)) = tracking {
            check()?;
            tracking.verified(wt, sha)?;
        }
        let text = format!(
            "Verified draft {url} at {sha}. Check its current head again before marking ready."
        );
        let item = approved
            .check(st, t, Some((&url, &text, existing.is_none())), false)?
            .context("Publication was not recorded")?;
        emit_item(sink, &item);
        emit(sink, &t.id, "pr", json!({"url": url}));
        Ok(url)
    }
    .await;
    if let Err(e) = &result {
        invalidate(st, sink, &approved.review)?;
        note(
            st,
            sink,
            &t.id,
            &format!("Publication unverified. Inspect GitHub before retrying. {e:#}"),
        );
    }
    result
}

/// Read fresh GitHub state even after submission. Never retry an ambiguous
/// mutation or undo a maintainer's decision to turn auto-merge off.
pub(crate) async fn auto_merge_status(st: &AppState, id: &str) -> Result<Option<&'static str>> {
    use crate::store::auto_merge::candidate;
    use github::auto_merge::{self, Status};
    let t = st.store.thread(id)?;
    let Some(url) = t.pr_url.as_deref() else {
        return Ok(None);
    };
    let Some((epoch, sha, attempted)) = candidate(&st.store.conn(), id, url)? else {
        return Ok(None);
    };
    github::enabled(st)?;
    let repo = st
        .store
        .project(&t.project_id)?
        .github_repo
        .context("Missing project repository")?;
    let target = auto_merge::Target {
        repo: &repo,
        url,
        branch: t.branch.as_deref().context("Missing branch")?,
        base: t.base.as_deref().context("Missing base")?,
        sha: &sha,
    };
    // Preserve evidence of an existing enrollment even after the worker moves.
    let approval = if attempted {
        Err(anyhow::anyhow!(
            "Enrollment was already attempted. Inspect the PR on GitHub."
        ))
    } else {
        review_gate(st, &t).await
    };
    let validate = || {
        let a = approval.as_ref().map_err(|e| anyhow::anyhow!("{e}"))?;
        ensure!(
            a.consent.as_deref() == Some(&epoch) && a.commit == sha && a.repo == repo,
            "Consent or reviewed commit changed"
        );
        Ok(a)
    };
    let status = auto_merge::check(st, &target, || {
        github::enabled(st)?;
        validate()?.check(st, &t, None, true)?;
        Ok(())
    })
    .await?;
    if status != Status::Pending && !attempted {
        crate::store::auto_merge::retire(&st.store.conn(), id, &epoch, url, &sha)?;
    }
    Ok(match status {
        Status::Closed => None,
        Status::EnrolledChanged => Some("Enrolled · The head or destination changed. Check GitHub immediately and cancel there if needed."),
        Status::Enrolled => Some("Enrolled · GitHub controls the merge. Later pushes can remain enrolled."),
        Status::Pending => {
            let a = validate()?;
            let draft = crate::store::auto_merge::Draft {
                epoch: &epoch, url, sha: &sha, review: &a.review.id,
                signoff: a.signoff.as_ref().map(|item| item.id.as_str()),
            };
            ensure!(draft.matches_pending(&st.store.conn(), id)?,
                "Consent, review or visual sign-off changed. Confirm the draft again.");
            Some("Pending · Check the current head, then mark the draft ready on GitHub.")
        }
    })
}

pub(crate) fn start_auto_merge(st: crate::state::Shared) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(180)).await;
            if !st.settings().github_enabled {
                continue;
            }
            let Ok(ids) = crate::store::auto_merge::pending(&st.store.conn()) else {
                continue;
            };
            for id in ids {
                // The desktop checks the same state on demand. Never notify
                // coordinators or append repeated failures to the timeline.
                let _ = auto_merge_status(&st, &id).await;
            }
        }
    });
}
