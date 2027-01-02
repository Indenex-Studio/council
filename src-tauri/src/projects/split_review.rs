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
//! The commit then needs both passes: that tester's own, and one from a Codex reviewer. Nobody else's
//! review stands in for either ([`passed`]). Which commits are reviewed this way is recorded once per
//! commit ([`STEP`] in `autopilot_actions`), so a restart or a changed setting can't switch one
//! halfway. When Codex can't do its part (out of usage, no verdict twice), Council says so and
//! Claude's review counts alone, as it does for every review without this ([`drop`]).
use super::autopilot::{self, claim, complete, history, Verdict};
use super::Sink;
use crate::backends::{Account, BackendKind};
use crate::state::AppState;
use crate::store::{Project, Thread};
use anyhow::{Context, Result};
use std::sync::Arc;

/// The step on the reviewed worker that marks one commit as reviewed in two steps. Its detail is the
/// reviewer who tests.
pub(super) const STEP: &str = "codex-after-tests";
/// The step that ended it early. Its detail says why.
const DROPPED: &str = "codex-after-tests-dropped";
/// Codex reviewers that may end without a verdict before Claude's review counts alone.
const TRIES: usize = 2;
/// The step that says since when a reviewer can't start, for lack of a connection or held in the queue.
const OFFLINE: &str = "codex-after-tests-offline";
/// How long such a start is tried again before the commit is reviewed without the second step.
const OFFLINE_MS: i64 = 30 * 60_000;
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

/// Who tests this commit, once that review started.
fn tester_of(st: &AppState, thread: &str, head: &str) -> Option<String> {
    history(st, thread).ok()?.into_iter().find(|c| c.sha == head && c.action == STEP)?.detail
}

/// How many of its two steps this commit passed, or None when it isn't reviewed that way: its
/// tester's own pass, and one by a Codex reviewer, whoever started that.
pub(crate) fn passed(st: &AppState, thread: &str, head: &str, verdicts: &[Verdict]) -> Option<usize> {
    if !active(st, thread, head) {
        return None;
    }
    let tester = tester_of(st, thread, head);
    let mut latest = std::collections::HashMap::new();
    for v in verdicts.iter().filter(|v| v.sha == head) {
        latest.insert(v.by_thread.as_str(), v.passed);
    }
    let tests = tester.as_deref().is_some_and(|id| latest.get(id) == Some(&true));
    let codex = latest.iter().any(|(id, passed)| *passed && Some(*id) != tester.as_deref() && st.store.thread(id).is_ok_and(|r| r.backend == "codex"));
    Some(tests as usize + codex as usize)
}

fn offline(place: &autopilot::Place) -> String {
    format!("{OFFLINE}:{}", if matches!(place, autopilot::Place::AfterTests(_)) { "codex" } else { "tests" })
}

/// Whether to go on trying to start a reviewer that couldn't so far.
pub(crate) fn again(st: &AppState, thread: &str, head: &str, place: &autopilot::Place) -> Result<bool> {
    let step = offline(place);
    if claim(st, thread, head, &step, None)? {
        complete(st, thread, head, &step);
    }
    let since = history(st, thread)?.into_iter().find(|c| c.sha == head && c.action == step).map_or(0, |c| c.created_at);
    Ok(crate::store::now_ms() - since < OFFLINE_MS)
}

/// Codex won't review this commit after all. Says so once, in the worker's thread.
pub(crate) fn drop(st: &AppState, sink: &Sink, t: &Thread, head: &str, why: &str) -> Result<()> {
    if claim(st, &t.id, head, DROPPED, Some(why))? {
        complete(st, &t.id, head, DROPPED);
        super::note(st, sink, &t.id, &format!("Codex doesn't review {} on this computer: {why}. One review of this commit is enough then.", &head[..8.min(head.len())]));
    }
    Ok(())
}

/// Takes back this commit's reviewer if it still waits in the queue and nothing there will start it:
/// the queue keeps a worker whose account ran out until that has usage again, which can be days.
/// [`second`] then picks another account or ends the two steps.
pub(crate) async fn retire(st: &Arc<AppState>, sink: &Sink, t: &Thread, head: &str) -> Result<bool> {
    for id in history(st, &t.id)?.into_iter().filter(|c| c.sha == head && c.action.starts_with("review:")).filter_map(|c| c.detail) {
        let Ok(r) = st.store.thread(&id) else { continue };
        if r.status != "queued" {
            continue;
        }
        let Some((why, over)) = held(st, t, head, &r)? else { continue };
        // Only what never started: a launch that began meanwhile has another status.
        if !super::mark_done_if(st, sink, &r).await? {
            continue;
        }
        super::note(st, sink, &r.id, &format!("Not started: {why}."));
        if over {
            drop(st, sink, t, head, &why)?;
        }
        return Ok(true);
    }
    Ok(false)
}

/// Why this queued reviewer won't start, and whether that ends the two steps at once. None while it
/// only waits for its turn: for a slot, a sign-in or a paused project.
fn held(st: &AppState, t: &Thread, head: &str, r: &Thread) -> Result<Option<(String, bool)>> {
    let account = r.account_id.as_deref().unwrap_or_default();
    if !autopilot::permitted(st, &t.project_id, st.store.accounts()?)?.iter().any(|a| a.id == account) {
        return Ok(Some(("its account may not review this project any more".into(), false)));
    }
    if super::queue::spent(st, account) || r.backend == "codex" && crate::chats::nearly_out(st, account) {
        return Ok(Some(("its account has too little usage left".into(), false)));
    }
    let place = if r.cloud { autopilot::Place::CloudBeforeCodex } else { autopilot::Place::AfterTests(String::new()) };
    let wait = super::queue::waiting_for(st, r);
    let reason = wait.as_ref().map(|w| w["reason"].as_str().unwrap_or("not ready")).unwrap_or(super::queue::NO_SLOT);
    if reason == super::queue::NO_SLOT || st.gate.is_closed(account) || super::pause::is(st, &t.project_id) || autopilot::stale_review(st, r)?.is_some() {
        // Its turn may come at any time. Another hold later gets its own while.
        autopilot::release(st, &t.id, head, &offline(&place));
        return Ok(None);
    }
    // Anything else that holds it may pass, so it gets a while.
    Ok((!again(st, &t.id, head, &place)?).then(|| (format!("a reviewer waited too long in the queue ({reason})"), true)))
}

/// The Codex account that could do the second step now. The author's own only when
/// there is no other, as for every ordinary review.
fn codex(st: &AppState, project: &Project, author: &Thread, used: &[String]) -> Result<Account> {
    let all: Vec<Account> = autopilot::permitted(st, &project.id, st.store.accounts()?)?.into_iter()
        .filter(|a| a.kind == BackendKind::Codex && !crate::chats::nearly_out(st, &a.id)).collect();
    let aside = autopilot::aside(project, &all);
    let pick = |used: &[String]| autopilot::pick_reviewers(&all, &[], &aside, project.reviewer_account_id.as_deref(), "", author.account_id.as_deref().unwrap_or_default(), false, false, 1, used);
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
    let tester = tester_of(st, &t.id, head).ok_or("nobody ran its tests in the cloud first")?;
    if autopilot::is_blocked(st, &t.id, &tester) {
        return Err("the required checks can't run in the cloud environment".into());
    }
    // Only the tester's own word, its latest: somebody else's review says nothing about the tests.
    let passed = autopilot::verdicts_of(st, t).map_err(plain)?.into_iter().rev().find(|v| v.sha == head && v.by_thread == tester)
        .filter(|v| v.passed).ok_or("the review with the tests ended without a pass")?;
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
    if t.status == "done" || !autopilot::drives(st, t) || !active(st, &t.id, head) || autopilot::fully_passed(st, t, head).unwrap_or(false) {
        return None;
    }
    let short = &head[..8.min(head.len())];
    let given = autopilot::verdicts_of(st, t).unwrap_or_default();
    let tester = tester_of(st, &t.id, head);
    let tested = given.iter().rfind(|v| v.sha == head && Some(&v.by_thread) == tester.as_ref()).is_some_and(|v| v.passed);
    Some(if tested {
        format!("Codex still has to review {short}, now that the tests passed. Council starts that by itself")
    } else {
        let by = tester.and_then(|id| st.store.thread(&id).ok()).map(|r| format!(" by thread {}", r.number)).unwrap_or_default();
        format!("The review{by} that tests {short} in the cloud hasn't passed it yet, and no other review stands in for it")
    })
}
