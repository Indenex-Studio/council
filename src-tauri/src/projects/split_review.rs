//! A review in two steps (Settings → Workers → "Codex reviews on this computer").
//!
//! Codex reads architecture better than anyone else, but a long Codex cloud review often loses its
//! connection and its verdict with it. So with cloud first on, an ordinary review runs like this:
//!
//! 1. A Claude web session reviews the commit, runs every check in the cloud, and writes and runs
//!    extra tests for what the change could break. If that finds a problem, the work goes back to its
//!    author at once and Codex is never started.
//! 2. Only when it passed, Codex starts on this computer. It gets the tests and their results, reads
//!    the code, and builds and runs nothing here.
//!
//! The commit then needs both passes. Which commits are reviewed this way is recorded once per
//! commit ([`STEP`] in `autopilot_actions`), so a restart or a changed setting can't switch one
//! halfway. When Codex can't do its part (out of usage, no verdict twice), Council says so and
//! Claude's review counts alone, as it does for every review without this ([`drop`]).
use super::autopilot::{self, claim, complete, history};
use super::Sink;
use crate::backends::{Account, BackendKind};
use crate::state::AppState;
use crate::store::{Project, Thread};
use anyhow::{Context, Result};

/// The step on the reviewed worker that marks one commit as reviewed in two steps.
const STEP: &str = "codex-after-tests";
/// The step that ended it early. Its detail says why.
const DROPPED: &str = "codex-after-tests-dropped";
/// Codex reviewers that may end without a verdict before Claude's review counts alone.
const TRIES: usize = 2;
/// Most of the tester's report that Codex gets.
const MOST: usize = 30_000;

/// What the tester does beyond an ordinary review.
pub(crate) const TESTER: &str = "Codex reviews this commit after you. It only reads the code and your report, and it can't build or run anything, so your report is all it knows about how the change behaves. So besides your own review:\n\
    1. Run every check the repository requires, at exactly this commit.\n\
    2. Write extra tests for what this change could break and its own tests don't cover: edge cases, failures halfway, restarts, two things at once. Run them. Keep them out of the reviewed branch.\n\
    3. Put in your report, above the COUNCIL_ lines: each command you ran with its result, each extra test with its source and its output, and what you couldn't run and why.\n\
    A test that shows a real problem in this change fails the review.";

/// Ends the task of a Codex reviewer that gets its results from the cloud. `verify` refuses a thread
/// whose task has it (`autopilot::builds_held`).
pub(crate) const READ_ONLY: &str = "This runs on the user's computer, so don't build or test here: that was done in the cloud, and the results are above. They are evidence, not a verdict. Judge the change yourself, above all what tests don't show: whether the design is right, what it does to the rest of the code, and which cases nobody thought of. If something can only be settled by running it, name the exact test in your summary.";

/// Whether this commit still counts as reviewed in two steps.
pub(crate) fn active(st: &AppState, thread: &str, head: &str) -> bool {
    let done = history(st, thread).unwrap_or_default();
    let has = |step: &str| done.iter().any(|c| c.sha == head && c.action == step);
    has(STEP) && !has(DROPPED)
}

/// Review this commit in two steps from now on.
pub(crate) fn begin(st: &AppState, thread: &str, head: &str) -> Result<()> {
    if claim(st, thread, head, STEP, None)? {
        complete(st, thread, head, STEP);
    }
    Ok(())
}

/// Codex won't review this commit after all. Says so once, in the worker's thread.
pub(crate) fn drop(st: &AppState, sink: &Sink, t: &Thread, head: &str, why: &str) -> Result<()> {
    if claim(st, &t.id, head, DROPPED, Some(why))? {
        complete(st, &t.id, head, DROPPED);
        super::note(st, sink, &t.id, &format!("Codex doesn't review {} on this computer: {why}. One review of this commit is enough then.", &head[..8.min(head.len())]));
    }
    Ok(())
}

/// The Codex account that could do the second step now. The author's own only when
/// there is no other, as for every ordinary review.
fn codex(st: &AppState, project: &Project, author: &Thread, used: &[String]) -> Result<Account> {
    let all: Vec<Account> = autopilot::permitted(st, &project.id, st.store.accounts()?)?.into_iter()
        .filter(|a| a.kind == BackendKind::Codex && !crate::chats::nearly_out(st, &a.id)).collect();
    let pick = |used: &[String]| autopilot::pick_reviewers(&all, &[], project.reviewer_account_id.as_deref(), "", author.account_id.as_deref().unwrap_or_default(), false, false, 1, used);
    pick(used).or_else(|_| pick(&[]))?.pop().context("no Codex account")
}

/// The Claude account that tests this commit first, or None when it is reviewed the ordinary way:
/// the setting is off, the work is critical or needs another provider (those reviews keep their
/// routing), or one of the two can't take its part.
pub(crate) fn tester(st: &AppState, project: &Project, t: &Thread, head: &str) -> Result<Option<Account>> {
    let settings = st.settings();
    let here = |path: Option<&str>| path.is_some_and(|p| crate::devices::split(p).is_none());
    if !(settings.cloud_first && settings.codex_reviews_here && autopilot::enabled(st))
        || !here(project.repo_path.as_deref())
        || project.github_repo.as_deref().is_none_or(|r| r.trim().is_empty())
        || (!t.cloud && !here(t.worktree_path.as_deref()))
        || crate::orchestration::dispatch::critical(&st.store, t)?
        || crate::orchestration::dispatch::review_mode(&st.store, t)? == "require"
        || history(st, &t.id)?.iter().any(|c| c.sha == head && (c.action == DROPPED || c.action.starts_with("review:") && c.live(crate::store::now_ms())))
        || codex(st, project, t, &[]).is_err()
    {
        return Ok(None);
    }
    // The author's own account tests only when there is no other Claude account, like any web review.
    Ok(autopilot::web_reviewer_accounts(st, project, t, 1, &[]).ok().and_then(|mut a| a.pop()))
}

/// The second step for this commit: the Codex account and the tester's report. `Err` says why Codex
/// can't do it, in words for [`drop`].
pub(crate) fn second(st: &AppState, project: &Project, t: &Thread, head: &str) -> std::result::Result<(Account, String), String> {
    let plain = |e: anyhow::Error| format!("{e:#}");
    // `verdicts` leaves out invalidated ones, oldest first.
    let passed = autopilot::verdicts_of(st, t).map_err(plain)?.into_iter().rev().find(|v| v.sha == head && v.passed)
        .ok_or("the review with the tests ended without a verdict")?;
    if st.store.thread(&passed.by_thread).is_ok_and(|r| r.backend == "codex") {
        return Err("another Codex review already passed it".into());
    }
    let tries: Vec<String> = history(st, &t.id).map_err(plain)?.into_iter()
        .filter(|c| c.sha == head && c.action.starts_with("review:")).filter_map(|c| c.detail)
        .filter_map(|id| st.store.thread(&id).ok()).filter(|r| !r.cloud && r.backend == "codex").filter_map(|r| r.account_id).collect();
    if tries.len() >= TRIES {
        return Err(format!("it ended {} times without a verdict", tries.len()));
    }
    let account = codex(st, project, t, &tries).map_err(|_| "no Codex account that may review this has enough usage left".to_string())?;
    // The report in full. The recorded verdict holds only its beginning.
    let report = st.store.items(&passed.by_thread, None).map_err(plain)?.into_iter().rev()
        .find(|i| i.kind == "assistant" && super::cloud::parse_verdict(&i.text).is_some_and(|(_, sha)| sha == head))
        .map(|i| i.text).unwrap_or(passed.summary);
    Ok((account, clip(&report)))
}

/// Drops the middle of a report that is too long: the commands come first, what couldn't run last.
fn clip(report: &str) -> String {
    let size = report.chars().count();
    if size <= MOST {
        return report.to_string();
    }
    let first: String = report.chars().take(MOST / 2).collect();
    let last: String = report.chars().skip(size - MOST / 2).collect();
    format!("{first}\n\n[Council left out {} characters here]\n\n{last}", size - MOST / 2 * 2)
}

/// The part of Codex's task that holds the tester's report.
pub(crate) fn evidence(report: &str) -> String {
    format!("\n\nAnother reviewer already ran the checks on this commit in the cloud and wrote extra tests. Its report:\n<<<TEST REPORT\n{report}\nTEST REPORT>>>\n\n{READ_ONLY}")
}

/// Why this commit can't be published or finished yet, although a review passed it. Without handoffs,
/// or once somebody finished the worker by hand, nobody would start Codex, so it holds nothing.
pub(crate) fn due(st: &AppState, t: &Thread, head: &str) -> Option<String> {
    (t.status != "done" && autopilot::drives(st, t) && active(st, &t.id, head) && !autopilot::fully_passed(st, t, head).unwrap_or(false))
        .then(|| format!("Codex still has to review {}, now that the tests passed. Council starts that by itself", &head[..8.min(head.len())]))
}

