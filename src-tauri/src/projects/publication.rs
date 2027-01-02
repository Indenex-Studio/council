//! Bind confirmation, publication and the final timeline entry to the same reviewed snapshot.
use super::autopilot::ClearWait;
use super::{current_head, emit, emit_item, git, note, verify_review_sha};
use crate::{
    chats::Sink,
    github::{self, clearance::Clearance, publication::Destination},
    state::AppState,
    store::{now_ms, Item, Thread},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::json;
use std::{path::Path, sync::Arc, time::Duration};

pub struct Approval {
    pub commit: String,
    pub repo: String,
    pub(super) review: Item,
    signoff: Option<Item>,
    /// The commit is already the head of its pull request, so the worker's checkout doesn't matter.
    on_github: bool,
    /// Council publishes this by itself, so a message to the worker since its review stops it.
    pub(super) unattended: bool,
    /// The user's own click, which also counts in a paused project.
    by_user: bool,
}

/// Somebody else publishes the same work, which says nothing about it.
#[derive(Debug)]
pub(super) struct Underway(String);

impl std::fmt::Display for Underway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Underway {}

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

fn enforce(st:&AppState,t:&Thread,head:&str,review:&Item)->Result<()> {
    if crate::orchestration::dispatch::review_mode(&st.store,t)? == "require" {
        let d=review.data.as_ref().context("Missing review data")?;
        ensure!(matches!(d["by_backend"].as_str(), Some("claude" | "codex") if d["by_backend"] != t.backend),"An independent provider must review this commit");
    }
    if crate::orchestration::dispatch::critical(&st.store,t)? {
        crate::orchestration::dispatch::critical_verdicts(&st.store,t,head)?;
    }
    Ok(())
}

/// No other reviewer's failure of this commit, and no open finding.
fn settled(st: &AppState, t: &Thread, head: &str, review: &Item) -> Result<()> {
    let items = st.store.items_of(&t.id, "review")?;
    // A newer verdict replaced the one that was approved: say that, whatever the newer one says.
    ensure!(items.iter().rev().find(|i| i.kind == "review").is_none_or(|i| i.id == review.id),
        "Review or visual sign-off changed during publication. Confirm again.");
    standing(&items, head)?;
    if let Some(r) = super::autopilot::open_failures(st, t, head)?.first() {
        return Err(Failed(format!("Thread {} failed this commit in a report that isn't complete yet. That stands until the same reviewer passes it or a new commit is reviewed", r.number)).into());
    }
    if crate::orchestration::dispatch::critical(&st.store, t)? && super::delivery::enrolled(&st.store, &t.id)? {
        ensure!(super::delivery::whole_readers(&items) >= 2, "Critical work has to be read in full by two accounts, and so far only one did");
    }
    let parts: Vec<String> = super::delivery::parts_of(&st.store, &t.id)?.into_iter().filter(super::delivery::Part::open).map(|p| p.output).collect();
    ensure!(parts.is_empty(), "Parts of this work aren't in its branch yet: {}. Take them in, or settle them with settle_part", parts.join("; "));
    if let Some(why) = super::split_review::due(st, t, head) {
        bail!("{why}");
    }
    let open = super::delivery::open_ids(&st.store, &t.id)?;
    ensure!(open.is_empty(), "Review findings are still open: {}. A review has to confirm each one resolved", open.join(", "));
    Ok(())
}

/// A reviewer failed this commit, and that stands.
#[derive(Debug)]
pub(crate) struct Failed(String);

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failed {}

/// A failure stands until the reviewer who gave it passes the same commit, or a new commit is
/// reviewed. Somebody else's pass doesn't answer it.
pub(crate) fn standing(items: &[Item], head: &str) -> Result<()> {
    let mut latest = std::collections::HashMap::new();
    for i in items.iter().filter(|i| i.kind == "review") {
        if let Some(d) = i.data.as_ref().filter(|d| d["commit"] == head) {
            latest.insert(d["by_thread"].as_str().unwrap_or_default().to_string(), (d["passed"] == true, i));
        }
    }
    if let Some((_, i)) = latest.values().find(|(passed, _)| !passed) {
        return Err(Failed(format!("{} failed this commit, and another reviewer's pass doesn't settle that. Correct the work, or have the same reviewer check it again: {}", i.label, i.text)).into());
    }
    Ok(())
}

async fn capture(st: &AppState, sink: &Sink, t: &Thread) -> Result<Approval> {
    // A read-only cloud worker's branch is never published (a cloud reviewer can push to it).
    ensure!(!(t.profile == "read_only" && t.cloud), "Read-only cloud workers are never published");
    let (commit, review, signoff) = evidence(st, sink, t).await?;
    let repo = st
        .store
        .project(&t.project_id)?
        .github_repo
        .context("Set the project's GitHub repo first")?;
    let approval = Approval {
        commit,
        repo,
        review,
        signoff,
        on_github: false,
        unattended: false,
        by_user: false,
    };
    approval.check(st, t, None)?;
    Ok(approval)
}

/// The approval for `head`, which GitHub gives as the head of the worker's open pull request. The
/// same evidence and reservation as `capture`, whatever became of the worker's own checkout.
pub(super) fn published(st: &AppState, t: &Thread, head: &str) -> Result<Approval> {
    ensure!(!(t.profile == "read_only" && t.cloud), "Read-only cloud workers are never published");
    let (review, signoff) = evidence_at(st, None, t, head)?;
    let repo = st.store.project(&t.project_id)?.github_repo.context("Set the project's GitHub repo first")?;
    let approval = Approval { commit: head.to_owned(), repo, review, signoff, on_github: true, unattended: false, by_user: false };
    approval.check(st, t, None)?;
    Ok(approval)
}

/// The local review and sign-off evidence for the current head, without any GitHub destination.
/// Autonomous completion uses this before marking passed work done. Returns the reviewed commit.
pub(crate) async fn completion_gate(st: &AppState, t: &Thread) -> Result<String> {
    Ok(evidence(st, &st.sink(), t).await?.0)
}

/// Completion evidence for a local worker in a project with no GitHub repository, where nothing
/// is ever published. The same review, independence, critical, reservation and visual sign-off
/// rules as `review_gate` apply to the current head; only the publication destination checks
/// are left out, because there is no destination. Returns the reviewed commit.
pub(crate) async fn local_completion_gate(st: &AppState, t: &Thread) -> Result<String> {
    ensure!(!t.cloud, "Cloud work completes through its GitHub repository");
    let project = st.store.project(&t.project_id)?;
    ensure!(project.github_repo.is_none(), "This project publishes to GitHub");
    let branch = t.branch.as_deref().context("No worker branch")?;
    let base = t.base.as_deref().context("Missing base")?;
    ensure!(
        branch != base && !matches!(branch, "main" | "master" | "prod" | "production"),
        "Only worker branches can complete"
    );
    let wt = Path::new(t.worktree_path.as_deref().context("Missing worker checkout")?);
    ensure!(wt.is_absolute(), "Council cannot verify a worker checkout on a device");
    ensure!(
        !git::has_uncommitted_work(wt)?,
        "The worktree has uncommitted changes"
    );
    let (commit, review, signoff) = evidence(st, &st.sink(), t).await?;
    st.store.local_completion_checkpoint(t, &review, signoff.as_ref())?;
    Ok(commit)
}

async fn evidence(st: &AppState, sink: &Sink, t: &Thread) -> Result<(String, Item, Option<Item>)> {
    let commit = current_head(st, t).await?;
    let (review, signoff) = evidence_at(st, Some(sink), t, &commit)?;
    Ok((commit, review, signoff))
}

/// `stale`: where to report that a review of another commit no longer counts for this worker.
fn evidence_at(st: &AppState, stale: Option<&Sink>, t: &Thread, commit: &str) -> Result<(Item, Option<Item>)> {
    let items = [st.store.items_of(&t.id, "review")?, st.store.items_of(&t.id, "signoff")?].concat();
    let latest = |kind: &str| items.iter().rev().find(|i| i.kind == kind);
    let review =
        latest("review").context("No review yet: start a read-only reviewer on this branch")?;
    enforce(st,t,commit,review)?;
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
        || verify_review_sha(d["expected_sha"].as_str(), commit).is_err()
    {
        if let Some(sink) = stale {
            invalidate(st, sink, review)?;
        }
        bail!("The review does not identify the current branch and commit. Review it again.");
    }
    settled(st, t, commit, review)?;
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
    Ok((review.clone(), signoff))
}

impl Approval {
    /// Whether everything still holds.
    pub(super) fn recheck(&self, st: &AppState, t: &Thread) -> Result<()> {
        self.check(st, t, None).map(|_| ())
    }

    fn check(
        &self,
        st: &AppState,
        t: &Thread,
        finish: Option<(&str, &str)>,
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
        } else if !self.on_github {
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
                !git::has_uncommitted_work(wt)?,
                "The worktree has uncommitted changes"
            );
            github::publication::prepare(&self.repo, t.proven_original(&self.repo)?, branch, &self.commit, |args| {
                git::git(wt, args)
            })?;
        }
        enforce(st,t,&self.commit,&self.review)?;
        settled(st, t, &self.commit, &self.review)?;
        st.store
            .publication_checkpoint(t, &self.repo, &self.review, self.signoff.as_ref(), finish)
    }
}

pub async fn open_pr(
    st: &AppState,
    sink: &Sink,
    thread_id: &str,
    title: &str,
    closes: bool,
) -> Result<String> {
    // The user's own click in the app ends any hold.
    super::auto_publish::release(st, thread_id)?;
    let mut t = st.store.thread(thread_id)?;
    github::reservation::verify(st, &mut t).await?;
    let mut approved = capture(st, sink, &t).await?;
    approved.by_user = true;
    let destination = Destination::for_worker(st, &t, &approved.repo).await?;
    // This entry point asks nothing, so nobody has seen or approved a new name here.
    if let Some(old) = destination.former() {
        bail!(
            "GitHub now redirects {old} to {}. Open this draft through the coordinator so you can confirm the new destination.",
            destination.canonical()
        );
    }
    let found = super::auto_publish::find_lost(st, &mut t, &destination).await?;
    Ok(publish_reviewed(st, sink, &t, &approved, &destination, title, closes, found.as_deref()).await?.url)
}

#[derive(Debug)]
pub(crate) struct Published {
    pub url: String,
    /// Whether it is ready and can merge by itself, for the coordinator.
    pub merging: String,
}

/// Mark a verified pull request ready and add `cleared` to it, where the repository uses that.
pub(super) async fn try_clear(st: &AppState, t: &Thread, repo: &str, url: &str, sha: &str, check: &(dyn Fn() -> Result<()> + Sync)) -> Result<Clearance> {
    let (branch, base) = (t.branch.as_deref().context("Missing branch")?, t.base.as_deref().context("Missing base")?);
    github::verify_pr(st, repo, branch, base, url, sha).await?;
    check()?;
    super::player_reports::ensure_may_merge(st, t)?;
    github::mark_ready(st, repo, url).await?;
    github::clearance::add(st, repo, url, branch, base, sha, waited(st, t, sha), check).await
}

/// Whether Council has already waited until the repository's robot accepts this commit.
fn waited(st: &AppState, t: &Thread, sha: &str) -> bool {
    super::autopilot::clear_wait(st, &t.id, sha).is_some_and(|w| w.until <= now_ms())
}

/// The reviewed commit is too new for the repository's robot: `clear_sweep` clears it in time.
pub(super) fn clear_later(st: &AppState, t: &Thread, url: &str, sha: &str, minutes: i64, mut wait: ClearWait) -> Result<String> {
    // Asked for again meanwhile: the wait that is under way goes on.
    if let Some(before) = super::autopilot::clear_wait(st, &t.id, sha) {
        wait.until = wait.until.min(before.until);
    }
    super::autopilot::wait_to_clear(st, &t.id, sha, &wait)?;
    let left = ((wait.until - now_ms()).max(0) + 59_999) / 60_000;
    Ok(format!("{url} passed at {sha}. The repository's merge robot refuses `cleared` on a commit pushed less than {minutes} minutes ago, so Council adds it by itself in about {left} minutes. It needs no new review, commit or open_pr."))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Who {
    Council,
    Coordinator,
    User,
}

/// Mark a verified pull request ready and, where the repository merges by the `cleared` label, add
/// it. The caller has just matched the review with `sha`; `check` repeats that around the write.
/// `who`: whose decision that is.
#[allow(clippy::too_many_arguments)]
async fn clear(st: &AppState, sink: &Sink, t: &Thread, repo: &str, url: &str, sha: &str, who: Who, check: &(dyn Fn() -> Result<()> + Sync)) -> String {
    // Before the first check: what comes in from here on is looked at again when a wait is over.
    let at = now_ms();
    // Council itself never clears work that a newer thread replaces.
    let known = if who == Who::Council { Ok(None) } else { super::web_watch::successor(&st.store, t) };
    // Somebody took the label off this commit after Council had put it on: that is a hold.
    if super::autopilot::completed_at(st, &t.id, sha, "clear").is_some() {
        let left = match github::clearance::look(st, repo, url).await {
            Ok(pr) if pr.labelled || !pr.open => None,
            Ok(_) => Some(format!("Somebody took `cleared` off {url} at {sha} after Council had added it, so Council leaves it off. Find out why on the pull request. When the user lets it go, call hold_pr with hold=false.")),
            Err(e) => Some(format!("Council couldn't check whether {url} may be cleared ({e:#}). Once that is solved, call open_pr again.")),
        };
        if let Some(text) = left {
            note(st, sink, &t.id, &text);
            return text;
        }
    }
    let text = if let Err(e) = check() {
        format!("Couldn't clear {url} for merging: {e:#}.")
    } else if let Err(e) = github::mark_ready(st, repo, url).await {
        format!("Couldn't mark {url} ready for review ({e:#}); it stays a draft.")
    } else {
        let branch = t.branch.as_deref().unwrap_or_default();
        let base = t.base.as_deref().unwrap_or_default();
        // A fix for a player's report waits for the user first, where a label is all it takes to merge.
        let held = match super::player_reports::ensure_may_merge(st, t) {
            Ok(()) => Ok(None),
            Err(_) => match github::clearance::used(st, repo).await {
                Ok(false) => Ok(None),
                // Without the yes the label must not stay on either.
                Ok(true) => match super::player_reports::keep_uncleared(st, sink, t, repo, url).await {
                    Ok(_) => super::player_reports::hold(st, sink, t, url, sha, true),
                    Err(e) => {
                        let text = format!("{url} fixes a player report that the user hasn't said yes to, but Council couldn't confirm that `cleared` is off ({e:#}). Check it now: GitHub may merge it.");
                        note(st, sink, &t.id, &text);
                        return text;
                    }
                },
                Err(e) => Err(e),
            },
        };
        match held {
            Ok(None) => {}
            Ok(Some(text)) => {
                note(st, sink, &t.id, &text);
                return text;
            }
            Err(e) => {
                let text = format!("Couldn't ask the user whether {url} may merge ({e:#}), so it isn't cleared. Call open_pr again.");
                note(st, sink, &t.id, &text);
                return text;
            }
        }
        match github::clearance::add(st, repo, url, branch, base, sha, waited(st, t, sha), check).await {
            Ok(Clearance::Unused) => return "It's ready for review.".into(),
            Ok(Clearance::Waits { until, minutes }) => match known.and_then(|next| {
                let by_user = who == Who::User;
                let unattended = !by_user && super::clear_sweep::allowed(st);
                clear_later(st, t, url, sha, minutes, ClearWait { at, until, unattended, by_user, successor: next.map(|n| n.id) })
            }) {
                Ok(text) => text,
                Err(e) => format!("{url} is too new for the repository's merge robot, and Council couldn't note to clear it later ({e:#}). Call open_pr again in {minutes} minutes."),
            },
            Ok(Clearance::Kept) => {
                super::autopilot::settle(st, &t.id, sha);
                return format!("It has the `cleared` label at {sha}, so GitHub can merge it once its checks pass.");
            }
            Ok(Clearance::Added) => {
                super::autopilot::settle(st, &t.id, sha);
                format!("Added `cleared` to {url} for the reviewed commit {sha}, so GitHub can merge it once its checks pass.")
            }
            Err(e) => {
                let why = format!("{e:#}");
                // Council took it off itself, so it may go back on.
                if !why.contains(github::clearance::TAKEN_OFF) {
                    super::autopilot::unsettle(st, &t.id, sha);
                }
                format!("Couldn't clear {url} for merging: {why}. Once that is solved, call open_pr again.")
            }
        }
    };
    note(st, sink, &t.id, &text);
    text
}

/// After a pass: clear the worker's open pull request if it is already at the reviewed commit, as
/// when a cloud worker pushed its correction itself. Otherwise `open_pr` still has to push it.
/// Returns what to tell the coordinator.
pub(super) async fn clear_reviewed(st: &AppState, sink: &Sink, t: &Thread) -> Result<String> {
    let Some(saved) = t.pr_url.as_deref() else { return Ok(String::new()) };
    let settings = st.settings();
    // Council's own write, so only without "Ask before changing GitHub".
    if !settings.github_enabled || settings.github_confirm_writes {
        return Ok(String::new());
    }
    if let Some(why) = super::auto_publish::held(st, &t.id) {
        return Ok(format!("Its pull request is on hold ({why}), so Council didn't clear it."));
    }
    if super::pause::is(st, &t.project_id) {
        return Ok("The project is paused, so Council looks at its pull request after the resume.".into());
    }
    let mut t = t.clone();
    github::reservation::verify(st, &mut t).await?;
    let approved = capture(st, sink, &t).await?;
    let destination = Destination::for_worker(st, &t, &approved.repo).await?;
    if destination.former().is_some() {
        return Ok(String::new());
    }
    let url = destination.draft_url(saved)?;
    let pr = github::clearance::look(st, destination.canonical(), &url).await?;
    if !pr.open || pr.head != approved.commit {
        return Ok(format!("{url} isn't open at this commit: call open_pr to publish it."));
    }
    // Council marks what it publishes ready, so somebody put this one back to hold it.
    if pr.draft {
        return Ok(format!("{url} was put back to draft, so Council left it alone: call open_pr when it may merge."));
    }
    if let Some(next) = super::web_watch::successor(&st.store, &t)?.filter(|_| !pr.labelled) {
        return Ok(format!("Thread {} \"{}\" replaces or continues this work, so Council didn't clear {url}. Call open_pr if it should still merge on its own.", next.number, next.title));
    }
    github::verify_pr(st, destination.canonical(), t.branch.as_deref().unwrap_or_default(), t.base.as_deref().unwrap_or_default(), &url, &approved.commit).await?;
    let check = || super::auto_publish::not_held(st, &t.id).and_then(|_| super::pause::going(st, &t.project_id)).and_then(|_| approved.check(st, &t, None).map(|_| ()));
    check()?;
    Ok(clear(st, sink, &t, destination.canonical(), &url, &approved.commit, Who::Council, &check).await)
}

/// Why a commit no longer has the evidence it was cleared on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Withdrawn {
    FailedReview,
    VisualChanges,
    VisualRequest,
}

impl Withdrawn {
    fn why(self) -> &'static str {
        match self {
            Self::FailedReview => "a review of it failed",
            Self::VisualChanges => "the user asked for changes to its visuals",
            Self::VisualRequest => "it waits for the user's visual approval",
        }
    }

    /// The timeline entry that has to be a new one before the commit counts as passed again.
    fn evidence(self) -> &'static str {
        if self == Self::FailedReview { "review" } else { "signoff" }
    }
}

/// `sha` lost its evidence: take `cleared` off a pull request that is still at that commit, before
/// GitHub merges it. This only ever holds a merge back, so it doesn't wait for "Ask before changing
/// GitHub". When GitHub can't be reached it says so and goes on in the background.
pub(crate) async fn withdraw_clearance(st: &Arc<AppState>, sink: &Sink, t: &Thread, sha: &str, why: Withdrawn) {
    if t.pr_url.is_none() || !st.settings().github_enabled {
        return;
    }
    // Council cleared this commit. If GitHub or a merge robot has merged the main branch into it since,
    // the label went along to the new commit, and comes off there too.
    let cleared = super::autopilot::cleared(st, &t.id, sha);
    // From here on `clear_sweep` needs newer evidence to clear this commit.
    super::autopilot::turn_down(st, &t.id, sha, why.evidence());
    let latest = move |st: &AppState, id: &str| super::autopilot::newest(st, id, why.evidence());
    let before = latest(st, &t.id);
    if withdraw(st, sink, t, sha, why, cleared, Try::First).await {
        return;
    }
    let (st, sink, t, sha) = (st.clone(), sink.clone(), t.clone(), sha.to_owned());
    tokio::spawn(async move {
        for (n, wait) in WITHDRAW_WAITS.iter().enumerate() {
            tokio::time::sleep(*wait).await;
            // Passed again in the meantime, so the label may be a new and valid one. Only on newer
            // evidence: with GitHub away the failed verdict may not have been recorded, and the
            // pass it overrules still stands.
            let newer = matches!((&before, latest(&st, &t.id)), (Ok(old), Ok(new)) if *old != new);
            let mut now = t.clone();
            if newer && github::reservation::verify(&st, &mut now).await.is_ok() && capture(&st, &sink, &now).await.is_ok_and(|a| a.commit == sha) {
                return;
            }
            let turn = if n + 1 == WITHDRAW_WAITS.len() { Try::Last } else { Try::Again };
            if withdraw(&st, &sink, &t, &sha, why, cleared, turn).await {
                return;
            }
        }
    });
}

#[derive(PartialEq)]
enum Try {
    First,
    Again,
    Last,
}

#[cfg(not(test))]
const WITHDRAW_WAITS: [Duration; 4] = [Duration::from_secs(3), Duration::from_secs(15), Duration::from_secs(60), Duration::from_secs(180)];
#[cfg(test)]
const WITHDRAW_WAITS: [Duration; 2] = [Duration::from_millis(100), Duration::from_secs(3)];

/// One try. False when it isn't known whether the label is off: the first and last try report that.
async fn withdraw(st: &Arc<AppState>, sink: &Sink, t: &Thread, sha: &str, why: Withdrawn, cleared: bool, turn: Try) -> bool {
    let evidence = why.evidence();
    let why = why.why();
    let url = t.pr_url.as_deref().unwrap_or_default();
    let repo = url.strip_prefix("https://github.com/").and_then(|r| r.split_once("/pull/")).map(|(r, _)| r).unwrap_or_default();
    let mut seen = github::clearance::remove_at(st, repo, url, sha).await;
    // The label on a later commit that Council never cleared was put on for `sha`.
    let carried = match &seen {
        Ok(Some(pr)) if cleared && pr.head != sha && (pr.labelled || pr.merged) && !super::autopilot::cleared(st, &t.id, &pr.head) => Some(pr.head.clone()),
        _ => None,
    };
    if let (Some(head), Ok(Some(pr))) = (&carried, &seen) {
        if pr.open {
            super::autopilot::turn_down(st, &t.id, head, evidence);
            seen = github::clearance::remove_at(st, repo, url, head).await;
        }
    }
    let (settled, text) = match seen {
        Ok(Some(pr)) if pr.merged && carried.as_ref() == Some(&pr.head) => (true, format!("{url} was already merged at {}, which followed on {sha}, though {why}. Decide whether that has to be undone.", pr.head)),
        Ok(None) if carried.is_some() => (true, format!("Took `cleared` off {url}: {why}. That was about {sha}. Its label had stayed on the later commit {}, which nobody cleared.", carried.unwrap_or_default())),
        Ok(Some(pr)) if pr.merged && pr.head == sha => (true, format!("{url} was already merged at {sha}, though {why}. Decide whether that has to be undone.")),
        Ok(Some(_)) if turn == Try::First => return true,
        // The first try said that Council would report back.
        Ok(Some(_)) => (true, format!("GitHub can be reached again: {url} isn't cleared at {sha} any more.")),
        Ok(None) => (true, format!("Took `cleared` off {url} at {sha}: {why}. Once that commit or a newer one has passed everything, call open_pr again.")),
        Err(_) if turn == Try::Again => return false,
        Err(e) if turn == Try::First => (false, format!("GitHub couldn't be reached ({e:#}), so `cleared` may still be on {url} at {sha}, though {why}. Council keeps trying for about 4 minutes and reports back. If Council is closed before that, check it on GitHub.")),
        Err(e) => (false, format!("Council couldn't check that `cleared` is off {url} at {sha}, though {why} ({e:#}). Check it now: GitHub may merge it.")),
    };
    note(st, sink, &t.id, &text);
    super::coordinator::note(st, sink, &t.project_id, format!("[Council] Thread {}: {text}", t.number)).await;
    settled
}

/// The only publication of a worker's work under way.
struct Publishing<'a>(&'a AppState, String);

impl<'a> Publishing<'a> {
    /// Refused while another one runs, or when one has finished since `t` was read. Neither says
    /// anything about the review.
    fn start(st: &'a AppState, t: &Thread) -> Result<Self> {
        if !st.publishing.lock().unwrap_or_else(|p| p.into_inner()).insert(t.id.clone()) {
            bail!(Underway("This work is being published right now. Look at its pull request in a minute.".into()));
        }
        let running = Self(st, t.id.clone());
        let now = st.store.thread(&t.id)?.pr_url;
        if let Some(url) = now.filter(|url| t.pr_url.as_ref() != Some(url)) {
            bail!(Underway(format!("{url} has just been opened for this work.")));
        }
        Ok(running)
    }
}

impl Drop for Publishing<'_> {
    fn drop(&mut self) {
        self.0.publishing.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.1);
    }
}

/// `destination` is the one resolved before, and shown in, the user's confirmation.
/// It is never resolved afresh here, only rechecked.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn publish_reviewed(
    st: &AppState,
    sink: &Sink,
    t: &Thread,
    approved: &Approval,
    destination: &Destination,
    title: &str,
    closes: bool,
    existing: Option<&str>,
) -> Result<Published> {
    let repo = destination.canonical();
    let branch = t.branch.as_deref().context("Missing branch")?;
    let base = t.base.as_deref().context("Missing base")?;
    let sha = &approved.commit;
    // One at a time for each worker: Council and its coordinator may both get to it.
    let _publishing = Publishing::start(st, t)?;
    let wanted = || {
        super::auto_publish::not_held(st, &t.id)?;
        if !approved.by_user { super::pause::going(st, &t.project_id)? }
        if approved.unattended { super::clear_sweep::asked_for_more(st, t) } else { Ok(()) }
    };
    let check = || wanted().and_then(|_| approved.check(st, t, None).map(|_| ()));
    let result: Result<Published> = async {
        check()?;
        ensure!(
            destination.configured() == approved.repo,
            "The confirmed destination belongs to another repository setting"
        );
        // Any transfer proof predates the user's answer. Repeat it, then tie it to the
        // destination they saw.
        github::reservation::reverify(st, t).await?;
        destination.check_worker(t)?;
        destination.recheck(st).await?;
        check()?;
        let existing = if let Some(url) = existing {
            ensure!(Some(url) == t.pr_url.as_deref(), "Unexpected pull request");
            Some(destination.draft_url(url)?)
        } else if let Some(url) = t.pr_url.as_deref() {
            // Desktop entry points must not turn an update into a new PR. Check again
            // after an MCP confirmation in case a closed PR was reopened.
            let url = destination.draft_url(url)?;
            let pr = github::pr_state(st, &url).await?;
            ensure!(
                pr.url == url && matches!(pr.state.as_str(), "CLOSED" | "MERGED"),
                "An existing pull request must be verified as an update"
            );
            check()?;
            None
        } else {
            None
        };
        let tracking = if !t.cloud {
            let wt = Path::new(t.worktree_path.as_deref().context("No worktree")?);
            let tracking = github::publication::push_branch(
                st, destination, wt, branch, base, existing.as_deref(), sha, &check,
            )
            .await?;
            check()?;
            Some((wt, tracking))
        } else {
            None
        };
        let url = if let Some(url) = existing {
            github::publication::check_open_prs(st, destination, branch, base, Some(&url)).await?;
            github::verify_pr(st, repo, branch, base, &url, sha).await?;
            url
        } else {
            let summary = st
                .store
                .items(&t.id, None)?
                .into_iter()
                .rev()
                .find(|i| i.kind == "assistant")
                .map(|i| i.text)
                .unwrap_or_default();
            let closes = closes || super::player_reports::fixes_report(st, t)?;
            // Its card has others in it that aren't completed: Council closes that issue after the last one.
            let closes = closes && !t.issue.is_some_and(|n| crate::design::plan::holds_open(st, &t.project_id, n).unwrap_or(false));
            let body = github::pr_body(&t.backend, t.issue, closes, &summary);
            let title = if title.trim().is_empty() {
                &t.title
            } else {
                title.trim()
            };
            github::open_pr_for_pushed(
                st, destination, branch, base, title, &body, &t.backend, sha, &check,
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
        let text = format!("Verified {url} at {sha}; marked ready for review.");
        let item = approved
            .check(st, t, Some((&url, &text)))?
            .context("Publication was not recorded")?;
        emit_item(sink, &item);
        // The review (and, for graphical work, the user's visual sign-off) still holds for this exact
        // commit, checked just above: ready for review, and cleared for a repository that merges by
        // itself. Council still never merges.
        let saved = Thread { pr_url: Some(url.clone()), ..t.clone() };
        let who = if approved.by_user { Who::User } else if approved.unattended { Who::Council } else { Who::Coordinator };
        let merging = clear(st, sink, &saved, repo, &url, sha, who, &|| wanted().and_then(|_| approved.check(st, &saved, None).map(|_| ()))).await;
        emit(sink, &t.id, "pr", json!({"url": url}));
        Ok(Published { url, merging })
    }
    .await;
    if let Err(e) = &result {
        // A GitHub that is slow or away says nothing about the review. It keeps counting for its
        // commit, and every check above runs again on the next try.
        // Neither does a hold, a message or a pause that came in meanwhile.
        if !super::autopilot::may_pass(e) && !super::pause::caused(e) && wanted().is_ok() {
            invalidate(st, sink, &approved.review)?;
        }
        note(
            st,
            sink,
            &t.id,
            &format!("Publication unverified. Inspect GitHub before retrying. {e:#}"),
        );
    }
    result
}
