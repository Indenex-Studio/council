//! Autonomous handoffs (Settings → Workers → "Hand off finished work by itself").
//!
//! With the setting on, Council drives the ordinary lifecycle of a local worker without the user
//! or the coordinator model:
//!
//! 1. A worker's turn ends with committed work ahead of its base: Council starts an independent
//!    local read-only reviewer bound to that exact commit.
//! 2. The reviewer records its verdict with `record_review` and is marked done once its turn ends.
//! 3. A failed verdict goes back to the worker as a correction request. Its next commit is reviewed
//!    again by a fresh reviewer.
//! 4. A pass on the current head marks the worker done through the normal owner path
//!    (`projects::mark_done`), with every existing review, sign-off and queue gate. That releases
//!    its dependents through the existing queue.
//! 5. After too many failed reviews, or when no reviewer can be found, Council stops and tells the
//!    coordinator and the user once.
//!
//! Every step is decided from durable facts (the thread, its Git head and the recorded review
//! items) and claimed once in `autopilot_actions` before it runs. The same decision is
//! reconciled on every heartbeat tick, so a restart, a lost status event or a concurrent caller
//! cannot skip or repeat a handoff.
//!
//! The setting changes nothing else: approval answers (`auto_approve`, including Everything),
//! permission profiles, publication gates and visual sign-offs are unchanged. Visual work and the
//! explicit single-use review handoff stay with the coordinator and the user.
//!
//! Codex cloud workers follow the same lifecycle once their remote turn has completed. Their
//! head is the branch on GitHub (the same evidence `record_review` and publication check). Council
//! fetches that exact commit into the project's local repository and starts a *local* read-only
//! reviewer on it, because a read-only sandbox can't be verified remotely. Corrections go back to
//! the same cloud session. Claude Code cloud sessions report no reliable end of turn, so Council
//! tells the user once that their review and completion stay manual.
use super::{coordinator, git, Sink};
use crate::state::AppState;
use crate::backends::Account;
use crate::store::{now_ms, Item, Thread};
use anyhow::{Context, Result};
use rusqlite::params;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

/// Who started a reviewer this module owns.
pub const ORIGIN: &str = "autopilot";
/// Failed reviews a worker gets back to correct when its task sets no `max_retries`.
pub const DEFAULT_CORRECTIONS: u32 = 2;
/// A reviewer launch that saved no thread after this long was interrupted.
const ABANDONED_LAUNCH_MS: i64 = 5 * 60_000;

pub fn enabled(st: &AppState) -> bool {
    st.settings().autonomous_handoffs
}

fn init(c: &rusqlite::Connection) -> Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS autopilot_actions(
            thread_id TEXT NOT NULL, sha TEXT NOT NULL, action TEXT NOT NULL,
            detail TEXT, created_at INTEGER NOT NULL,
            PRIMARY KEY(thread_id, sha, action))",
    )?;
    Ok(())
}

/// Claim a step once. Only the caller that inserts the row runs it.
fn claim(st: &AppState, thread: &str, sha: &str, action: &str, detail: Option<&str>) -> Result<bool> {
    let c = st.store.conn();
    init(&c)?;
    Ok(c.execute(
        "INSERT OR IGNORE INTO autopilot_actions(thread_id,sha,action,detail,created_at) VALUES(?1,?2,?3,?4,?5)",
        params![thread, sha, action, detail, now_ms()],
    )? == 1)
}

/// Give a claim back when its step could not start, so the next pass can try again.
fn release(st: &AppState, thread: &str, sha: &str, action: &str) {
    let _ = st.store.conn().execute(
        "DELETE FROM autopilot_actions WHERE thread_id=?1 AND sha=?2 AND action=?3",
        params![thread, sha, action],
    );
}

fn set_detail(st: &AppState, thread: &str, sha: &str, action: &str, detail: &str) {
    let _ = st.store.conn().execute(
        "UPDATE autopilot_actions SET detail=?4 WHERE thread_id=?1 AND sha=?2 AND action=?3",
        params![thread, sha, action, detail],
    );
}

/// Steps already taken for a worker: (sha, action, detail).
pub(crate) fn history(st: &AppState, thread: &str) -> Result<Vec<(String, String, Option<String>)>> {
    let c = st.store.conn();
    init(&c)?;
    let mut q = c.prepare("SELECT sha,action,detail FROM autopilot_actions WHERE thread_id=? ORDER BY created_at, rowid")?;
    let rows = q.query_map([thread], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// One recorded verdict on a worker, as `record_review` saved it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Verdict {
    pub sha: String,
    pub passed: bool,
    pub by_thread: String,
    pub by_account: Option<String>,
    pub summary: String,
}

fn verdicts(items: &[Item]) -> Vec<Verdict> {
    items
        .iter()
        .filter(|i| i.kind == "review" && i.status.as_deref() != Some("stale"))
        .filter_map(|i| {
            let d = i.data.as_ref()?;
            if d["invalidated"] == true {
                return None;
            }
            Some(Verdict {
                sha: d["expected_sha"].as_str().or(d["commit"].as_str())?.to_string(),
                passed: d["passed"].as_bool()?,
                by_thread: d["by_thread"].as_str().unwrap_or_default().to_string(),
                by_account: d["by_account"].as_str().map(String::from),
                summary: i.text.clone(),
            })
        })
        .collect()
}

/// What a worker's saved state calls for. Pure, so the rules are tested without processes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Step {
    /// Nothing to do now (running, no commits, waiting for a reviewer, already handled).
    Wait,
    /// Uncommitted changes after a finished turn: ask the worker to commit once.
    Commit,
    /// Start `count` more reviewers for this head.
    Review { count: usize },
    /// Send the failed verdicts at this head back to the worker.
    Correct { findings: Vec<String> },
    /// Passed: mark done through the owner path.
    Done,
    /// Out of corrections or reviewers: tell the coordinator and the user once.
    Escalate { reason: String },
}

#[derive(Debug, Clone)]
pub(crate) struct Facts {
    pub idle: bool,
    pub head: String,
    pub ahead: bool,
    pub dirty: bool,
    pub verdicts: Vec<Verdict>,
    /// Reviewers already started for this head.
    pub reviewers: usize,
    /// Reviewers started for this head that ended without a verdict.
    pub silent_reviewers: usize,
    /// Correction requests already sent, for any head.
    pub corrections: u32,
    pub correction_limit: u32,
    /// Distinct passing accounts this worker needs (two for critical work).
    pub required: usize,
}

pub(crate) fn decide(f: &Facts) -> Step {
    if !f.idle {
        return Step::Wait;
    }
    if f.dirty {
        return Step::Commit;
    }
    if !f.ahead {
        return Step::Wait;
    }
    // The latest verdict per reviewer at this exact head. Earlier heads never count.
    let mut latest: Vec<&Verdict> = vec![];
    for v in f.verdicts.iter().filter(|v| v.sha == f.head) {
        latest.retain(|l| l.by_thread != v.by_thread);
        latest.push(v);
    }
    let failed: Vec<String> = latest.iter().filter(|v| !v.passed).map(|v| v.summary.clone()).collect();
    if !failed.is_empty() {
        if f.corrections >= f.correction_limit {
            return Step::Escalate {
                reason: format!("failed review {} times; the correction limit is {}", f.corrections + 1, f.correction_limit),
            };
        }
        return Step::Correct { findings: failed };
    }
    let mut accounts: Vec<&str> = latest.iter().filter(|v| v.passed).map(|v| v.by_account.as_deref().unwrap_or(v.by_thread.as_str())).collect();
    accounts.sort();
    accounts.dedup();
    if accounts.len() >= f.required {
        return Step::Done;
    }
    let outstanding = f.reviewers.saturating_sub(latest.len() + f.silent_reviewers);
    if outstanding > 0 {
        return Step::Wait;
    }
    if f.silent_reviewers > 0 && f.reviewers > f.required {
        return Step::Escalate { reason: "its reviewers ended without recording a verdict".into() };
    }
    Step::Review { count: f.required - accounts.len() }
}

/// Workers this module drives: edit workers with their own branch, either local (with their
/// worktree) or a Codex cloud task with a confirmed session.
fn eligible(t: &Thread) -> bool {
    t.kind == "worker"
        && !t.visual
        && t.created_by != ORIGIN
        && t.created_by != crate::orchestration::review_host::OWNER_REVIEW
        && matches!(t.profile.as_str(), "edit_in_worktree" | "edit_and_push")
        && t.branch.is_some()
        && if t.cloud { codex_cloud(t) } else { t.worktree_path.is_some() }
}

fn codex_cloud(t: &Thread) -> bool {
    t.cloud && t.backend == "codex" && t.session_id.is_some()
}

/// A Codex cloud task's remote turn has finished. An idle thread whose stream merely ended (or
/// that was restored without a completed turn) may still be working remotely.
fn cloud_turn_completed(t: &Thread) -> bool {
    t.cloud_monitor.as_ref().is_some_and(|m| m.state == "completed" && m.recovery.is_none())
}

/// The cloud task is still settled in the same completed turn as `seen`: idle, completed, the
/// same generation and turn, and no follow-up queued or in flight (a completed turn drains the
/// next queued message at once, which would start a new turn on top of the reviewed head).
fn cloud_settled(st: &AppState, seen: &Thread) -> Result<bool> {
    let now = st.store.thread(&seen.id)?;
    let turn = |t: &Thread| t.cloud_monitor.as_ref().map(|m| (m.since, m.last_event));
    Ok(now.status == "idle"
        && cloud_turn_completed(&now)
        && now.generation == seen.generation
        && turn(&now) == turn(seen)
        && st.store.cloud_head(&seen.id)?.is_none())
}

/// The worker a reviewer started by this module reviews: from its task facts, or from the step
/// that started it when routing evidence was unavailable and it launched on CLI defaults.
pub(crate) fn review_target(st: &AppState, t: &Thread) -> Option<String> {
    if t.created_by != ORIGIN || t.kind != "worker" {
        return None;
    }
    if let Some(id) = crate::orchestration::dispatch::facts(&st.store, &t.id).ok()?["review_of"].as_str() {
        return Some(id.to_string());
    }
    let c = st.store.conn();
    init(&c).ok()?;
    c.query_row(
        "SELECT thread_id FROM autopilot_actions WHERE detail=?1 AND action LIKE 'review:%' LIMIT 1",
        [&t.id],
        |r| r.get(0),
    )
    .ok()
}

fn local_facts(st: &AppState, t: &Thread) -> Result<Facts> {
    let wt = Path::new(t.worktree_path.as_deref().context("Missing worktree")?);
    let base = t.base.as_deref().context("Missing base")?;
    let head = git::git(wt, &["rev-parse", "HEAD"])?.trim().to_string();
    let ahead = git::git(wt, &["rev-list", "--count", &format!("{base}..HEAD")])?.trim().parse::<u64>().unwrap_or(0) > 0;
    let dirty = git::is_dirty(wt)?;
    facts_at(st, t, t.status == "idle", head, ahead, dirty)
}

/// A Codex cloud worker's facts: its pushed branch on GitHub. It counts as idle only once its
/// remote turn has completed; uncommitted remote work is invisible, so it is never "dirty".
async fn cloud_facts(st: &AppState, t: &Thread) -> Result<Facts> {
    if !cloud_settled(st, t)? {
        return facts_at(st, t, false, String::new(), false, false);
    }
    let project = st.store.project(&t.project_id)?;
    let Some(head) = super::cloud::remote_head(st, &project, t).await? else {
        return facts_at(st, t, true, String::new(), false, false);
    };
    anyhow::ensure!(head.len() == 40 && head.bytes().all(|b| b.is_ascii_hexdigit()), "Invalid cloud branch head");
    let repo = project.github_repo.as_deref().context("Missing cloud repository")?;
    let base = t.base.as_deref().context("Missing cloud base")?;
    let path = format!("repos/{repo}/compare/{base}...{head}");
    let ahead_by = crate::github::gh(st, &["api", &path, "-q", ".ahead_by"].map(String::from)).await?;
    let ahead = ahead_by.trim().parse::<u64>().context("Unexpected GitHub comparison")? > 0;
    // A follow-up may have started a new turn during the GitHub requests.
    if !cloud_settled(st, t)? {
        return facts_at(st, t, false, String::new(), false, false);
    }
    facts_at(st, t, true, head, ahead, false)
}

fn facts_at(st: &AppState, t: &Thread, idle: bool, head: String, ahead: bool, dirty: bool) -> Result<Facts> {
    let items = st.store.items(&t.id, None)?;
    // A reviewer claim whose launch never saved its thread (Council exited mid-launch) is given
    // back, so it neither blocks the worker forever nor counts as a started reviewer.
    let c = st.store.conn();
    init(&c)?;
    c.execute(
        "DELETE FROM autopilot_actions WHERE thread_id=?1 AND action LIKE 'review:%' AND detail IS NULL AND created_at < ?2",
        params![t.id, now_ms() - ABANDONED_LAUNCH_MS],
    )?;
    drop(c);
    let done = history(st, &t.id)?;
    let reviewer_ids: Vec<String> = done
        .iter()
        .filter(|(sha, action, _)| sha == &head && action.starts_with("review"))
        .filter_map(|(_, _, d)| d.clone())
        .collect();
    let verdicts = verdicts(&items);
    let silent_reviewers = reviewer_ids
        .iter()
        .filter(|id| !verdicts.iter().any(|v| &v.by_thread == *id && v.sha == head))
        .filter(|id| match st.store.thread(id) {
            Ok(r) => matches!(r.status.as_str(), "done" | "failed" | "stopped"),
            Err(_) => true,
        })
        .count();
    let facts = crate::orchestration::dispatch::facts(&st.store, &t.id).unwrap_or(Value::Null);
    let correction_limit = facts["max_retries"].as_u64().map(|n| n as u32).unwrap_or(DEFAULT_CORRECTIONS);
    let critical = crate::orchestration::dispatch::critical(&st.store, t).unwrap_or(false);
    Ok(Facts {
        idle,
        head: head.clone(),
        ahead,
        dirty,
        verdicts,
        reviewers: done.iter().filter(|(sha, a, _)| sha == &head && a.starts_with("review")).count(),
        silent_reviewers,
        corrections: done.iter().filter(|(_, a, _)| a == "correct").count() as u32,
        correction_limit,
        required: if critical { 2 } else { 1 },
    })
}

/// Run one pass for a thread: a worker, or a reviewer this module started.
pub async fn advance(st: &Arc<AppState>, sink: &Sink, thread_id: &str) {
    if !enabled(st) {
        return;
    }
    let Ok(t) = st.store.thread(thread_id) else { return };
    if let Some(target) = review_target(st, &t) {
        reviewer_finished(st, sink, &t, &target).await;
        return;
    }
    if super::claude_cloud::applies(&t) && t.kind == "worker" && t.status != "done" && t.created_by != ORIGIN {
        if claim(st, &t.id, "", "cloud-manual", None).unwrap_or(false) {
            super::note(st, sink, &t.id, "Council can't tell when a Claude Code cloud session has finished, so it won't review or complete this worker by itself. Confirm completion in Claude, then start a review and mark it done as usual.");
        }
        return;
    }
    if !eligible(&t) || t.status == "done" {
        return;
    }
    if let Err(e) = advance_worker(st, sink, &t).await {
        eprintln!("council: autonomous handoff for thread {} skipped: {e:#}", t.number);
    }
}

async fn advance_worker(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> Result<()> {
    let f = if t.cloud {
        cloud_facts(st, t).await?
    } else {
        // Marked done (and its files moved) by a concurrent pass since this thread was read.
        if !t.worktree_path.as_deref().is_some_and(|w| Path::new(w).exists()) {
            return Ok(());
        }
        tokio::task::block_in_place(|| local_facts(st, t))?
    };
    let head = f.head.clone();
    match decide(&f) {
        Step::Wait => {}
        Step::Commit => {
            if claim(st, &t.id, &head, "commit", None)? {
                let text = "Your turn ended with uncommitted changes. Commit the finished work on this branch (or discard what doesn't belong) so Council can send it for independent review.";
                if let Err(e) = super::send(st.clone(), sink.clone(), &t.id, text, "Council").await {
                    release(st, &t.id, &head, "commit");
                    return Err(e);
                }
            }
        }
        Step::Review { count } => {
            let project = st.store.project(&t.project_id)?;
            let used: Vec<String> = history(st, &t.id)?
                .into_iter()
                .filter(|(sha, a, _)| sha == &head && a.starts_with("review"))
                .filter_map(|(_, _, d)| d)
                .filter_map(|id| st.store.thread(&id).ok().and_then(|r| r.account_id))
                .collect();
            let accounts = match reviewer_accounts(st, &project, t, count, &used) {
                Ok(a) => a,
                Err(e) => return escalate(st, sink, t, &head, &format!("{e:#}")).await,
            };
            let started = f.reviewers;
            for (n, account) in accounts.into_iter().enumerate() {
                let action = format!("review:{}", started + n + 1);
                if !claim(st, &t.id, &head, &action, None)? {
                    continue;
                }
                if t.cloud && !cloud_settled(st, t)? {
                    release(st, &t.id, &head, &action);
                    return Ok(());
                }
                match start_reviewer(st, sink, &project, t, &head, &account).await {
                    Ok(reviewer) => {
                        set_detail(st, &t.id, &head, &action, &reviewer.id);
                        super::note(st, sink, &t.id, &format!("Council started an independent review of {} by thread {} ({}).", &head[..8], reviewer.number, account.name));
                    }
                    Err(e) => {
                        release(st, &t.id, &head, &action);
                        return escalate(st, sink, t, &head, &format!("Council could not start a reviewer: {e:#}")).await;
                    }
                }
            }
        }
        Step::Correct { findings } => {
            if claim(st, &t.id, &head, "correct", None)? {
                let mut text = if t.cloud {
                    format!(
                        "An independent review of your commit {} failed. Fix the findings below, run the relevant checks, commit, and push to `{}`. Council will send the pushed commit for review again.\n",
                        &head[..8],
                        t.branch.as_deref().unwrap_or_default()
                    )
                } else {
                    format!(
                        "An independent review of your commit {} failed. Fix the findings below, run the relevant checks, and commit. Council will send the new commit for review again.\n",
                        &head[..8]
                    )
                };
                for finding in &findings {
                    text.push_str(&format!("\n- {finding}"));
                }
                if let Err(e) = super::send(st.clone(), sink.clone(), &t.id, &text, "Council").await {
                    release(st, &t.id, &head, "correct");
                    return Err(e);
                }
                coordinator::note(st, sink, &t.project_id, format!("[Council] Thread {} \"{}\" failed review at {}. Council sent the findings back for correction.", t.number, t.title, &head[..8])).await;
            }
        }
        Step::Done => {
            if claim(st, &t.id, &head, "done", None)? {
                // Never stop a cloud task that started another turn after its head was read.
                if t.cloud && !cloud_settled(st, t)? {
                    release(st, &t.id, &head, "done");
                    return Ok(());
                }
                // The owner path skips the review gate for workers outside the queue. Check the
                // same evidence publication does (current head, invalidation, visual sign-off).
                let gate = super::publication::completion_gate(st, t).await.and_then(|commit| {
                    anyhow::ensure!(commit == head, "the reviewed commit is no longer the head");
                    Ok(())
                });
                if let Err(e) = gate {
                    release(st, &t.id, &head, "done");
                    return escalate(st, sink, t, &head, &format!("it passed review but its completion gate failed: {e:#}")).await;
                }
                if let Err(e) = super::mark_done(st, sink, &t.id).await {
                    release(st, &t.id, &head, "done");
                    return escalate(st, sink, t, &head, &format!("it passed review but could not be marked done: {e:#}")).await;
                }
                coordinator::note(st, sink, &t.project_id, format!("[Council] Thread {} \"{}\" passed independent review at {} and is done. Work that depends on it can start.", t.number, t.title, &head[..8])).await;
            }
        }
        Step::Escalate { reason } => escalate(st, sink, t, &head, &reason).await?,
    }
    Ok(())
}

async fn escalate(st: &Arc<AppState>, sink: &Sink, t: &Thread, head: &str, reason: &str) -> Result<()> {
    if claim(st, &t.id, head, "escalate", Some(reason))? {
        let text = format!("Council stopped handing off thread {} \"{}\" at {}: {reason}. It needs a decision.", t.number, t.title, &head[..8.min(head.len())]);
        super::note(st, sink, &t.id, &text);
        coordinator::note(st, sink, &t.project_id, format!("[Council] {text}")).await;
        coordinator::notify_desktop(st, "Work needs a decision", &text);
    }
    Ok(())
}

/// A reviewer's turn ended. With a verdict it is done; without one it gets one reminder.
async fn reviewer_finished(st: &Arc<AppState>, sink: &Sink, r: &Thread, target: &str) {
    if r.status != "idle" {
        return;
    }
    let Ok(items) = st.store.items(target, None) else { return };
    if verdicts(&items).iter().any(|v| v.by_thread == r.id) {
        if claim(st, &r.id, "", "done", None).unwrap_or(false) {
            if let Err(e) = super::mark_done(st, sink, &r.id).await {
                release(st, &r.id, "", "done");
                eprintln!("council: reviewer thread {} could not be marked done: {e:#}", r.number);
            }
        }
        Box::pin(advance(st, sink, target)).await;
        return;
    }
    if claim(st, &r.id, "", "remind", None).unwrap_or(false) {
        let text = "You haven't recorded a verdict yet. Call record_review now with the worker id, the exact expected_sha you inspected, passed true or false, and a summary of your checks and findings.";
        if super::send(st.clone(), sink.clone(), &r.id, text, "Council").await.is_err() {
            release(st, &r.id, "", "remind");
        }
    } else if claim(st, &r.id, "", "silent", None).unwrap_or(false) {
        // Stop it, so the target sees a silent reviewer and gets another or escalates.
        let _ = super::mark_done(st, sink, &r.id).await;
        Box::pin(advance(st, sink, target)).await;
    }
}

/// Independent accounts for `count` more reviewers. Prefers the project's reviewer account, then
/// another provider, then another account; never the author's account when it can be avoided.
pub(crate) fn reviewer_accounts(st: &AppState, project: &crate::store::Project, author: &Thread, count: usize, used: &[String]) -> Result<Vec<Account>> {
    let limited: Vec<String> = crate::chats::limits(st).into_iter().filter(|l| l.limited).map(|l| l.account_id).collect();
    let accounts = st.store.accounts()?;
    let require = crate::orchestration::dispatch::review_mode(&st.store, author)? == "require";
    let critical = crate::orchestration::dispatch::critical(&st.store, author)?;
    let author_account = author.account_id.clone().unwrap_or_default();
    pick_reviewers(&accounts, &limited, project.reviewer_account_id.as_deref(), &author.backend, &author_account, require, critical, count, used)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn pick_reviewers(accounts: &[Account], limited: &[String], preferred: Option<&str>, author_backend: &str, author_account: &str,
    require_other_provider: bool, critical: bool, count: usize, used: &[String]) -> Result<Vec<Account>> {
    let rank = |a: &Account| -> (u8, u8) {
        (if Some(a.id.as_str()) == preferred { 0 } else { 1 }, if a.kind.as_str() != author_backend { 0 } else { 1 })
    };
    let mut pool: Vec<&Account> = accounts
        .iter()
        .filter(|a| !limited.contains(&a.id) && !used.contains(&a.id))
        .filter(|a| !require_other_provider || a.kind.as_str() != author_backend)
        .collect();
    pool.sort_by_key(|a| (a.id == author_account, rank(a)));
    if critical || require_other_provider {
        pool.retain(|a| a.id != author_account);
    }
    let picked: Vec<Account> = pool.into_iter().take(count).cloned().collect();
    anyhow::ensure!(
        picked.len() == count,
        "no {} reviewer account is available{}",
        if require_other_provider { "independent-provider" } else { "independent" },
        if critical { " (critical work needs two accounts other than the author's)" } else { "" }
    );
    Ok(picked)
}

async fn start_reviewer(st: &Arc<AppState>, sink: &Sink, project: &crate::store::Project, t: &Thread, head: &str, account: &Account) -> Result<Thread> {
    let mut base = t.base.clone().unwrap_or_else(|| "main".into());
    let branch = t.branch.clone().unwrap_or_default();
    let repo = project.repo_path.clone().unwrap_or_default();
    if t.cloud {
        let repo = project.repo_path.as_deref().context("A cloud worker's review runs on this computer, so the project needs its local repository (Project → Settings)")?;
        base = tokio::task::block_in_place(|| fetch_cloud_commit(Path::new(repo), t, head))?;
    }
    let task = format!(
        "Independently review worker {number} \"{title}\" (id {id}) at commit {head} on branch {branch}, against base {base}.\n\n\
         The repository is at {repo}. Inspect exactly this commit read-only, for example `git -C {repo} diff {base}...{head}` and `git -C {repo} show {head}`. \
         Run read-only checks where they help. Do not change files.\n\n\
         The worker's task was:\n{task}\n\n\
         When you are done, call record_review with id \"{id}\", expected_sha \"{head}\", passed true or false, and a summary of what you checked. \
         For a failure, state exactly what must change.",
        number = t.number, title = t.title, id = t.id, task = t.task,
    );
    let risk = crate::orchestration::dispatch::facts(&st.store, &t.id).ok().and_then(|f| f.get("risk").cloned()).filter(|r| !r.is_null());
    let mut facts = json!({"task_kind":"review","review_of":t.id});
    if let Some(risk) = risk {
        facts["risk"] = risk;
    }
    let n = super::NewThread {
        project_id: t.project_id.clone(),
        title: format!("Review: {}", t.title),
        task,
        account_id: account.id.clone(),
        profile: "read_only".into(),
        model: None,
        created_by: ORIGIN.into(),
        issue: None,
        visual: false,
        cloud: false,
        device: Some(String::new()),
        start_from: None,
    };
    let critical = crate::orchestration::dispatch::critical(&st.store, t).unwrap_or(false);
    match super::start_configured(st.clone(), sink.clone(), n.clone(), json!({"task": facts})).await {
        // A review assignment asks the router for verified model evidence. Without any (no
        // confirmed subscription coverage yet), ordinary review still runs on the account's CLI
        // defaults; this module keeps the reviewer-to-worker link itself. Critical work never
        // drops its assignment, because its reviewer checks depend on it.
        Err(e) if !critical && e.to_string().contains("Routing blocked") => {
            super::start_configured(st.clone(), sink.clone(), n, json!({})).await
        }
        other => other,
    }
}

/// Bring a cloud worker's pushed commit (and its base) into the project's local repository, under
/// Council's own refs, so a local read-only reviewer can inspect that exact commit. Returns the
/// base commit to diff against. The commit is content-addressed, so the source remote doesn't
/// matter as long as the fetched SHA is the one GitHub reported.
fn fetch_cloud_commit(repo: &Path, t: &Thread, head: &str) -> Result<String> {
    let branch = t.branch.as_deref().context("Missing cloud branch")?;
    let base = t.base.as_deref().context("Missing cloud base")?;
    let refs = format!("refs/council/review/{}", t.id);
    git::git(repo, &["fetch", "--quiet", "--no-tags", "origin", &format!("+refs/heads/{branch}:{refs}/head"), &format!("+refs/heads/{base}:{refs}/base")])
        .context("Council could not fetch the cloud worker's branch into the local repository")?;
    git::git(repo, &["cat-file", "-e", &format!("{head}^{{commit}}")]).context("The fetched branch doesn't contain the commit GitHub reported; it may have moved")?;
    Ok(git::git(repo, &["rev-parse", "--verify", &format!("{refs}/base^{{commit}}")])?.trim().to_string())
}

/// One pass over every non-done worker. Runs on each heartbeat tick, so the lifecycle continues
/// after a restart or a missed status event.
pub async fn reconcile(st: &Arc<AppState>, sink: &Sink) {
    if !enabled(st) {
        return;
    }
    let Ok(projects) = st.store.projects() else { return };
    for p in projects {
        let Ok(threads) = st.store.threads(Some(&p.id)) else { continue };
        // Claude cloud workers are visited only for their one-time manual-handoff note.
        let visit = |t: &Thread| t.status == "idle" || (super::claude_cloud::applies(t) && t.status == "cloud_pending");
        for t in threads.into_iter().filter(|t| t.kind == "worker" && visit(t)) {
            advance(st, sink, &t.id).await;
        }
    }
}

/// Whether a project's thread is a reviewer this module started (for the UI and notes).
pub fn is_reviewer(t: &Thread) -> bool {
    t.created_by == ORIGIN
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::BackendKind;

    fn v(sha: &str, passed: bool, by: &str, account: &str) -> Verdict {
        Verdict { sha: sha.into(), passed, by_thread: by.into(), by_account: Some(account.into()), summary: format!("{by} says {passed}") }
    }

    fn facts() -> Facts {
        Facts { idle: true, head: "h1".into(), ahead: true, dirty: false, verdicts: vec![], reviewers: 0, silent_reviewers: 0, corrections: 0, correction_limit: 2, required: 1 }
    }

    #[test]
    fn running_or_empty_work_waits() {
        let mut f = facts();
        f.idle = false;
        assert_eq!(decide(&f), Step::Wait);
        let mut f = facts();
        f.ahead = false;
        assert_eq!(decide(&f), Step::Wait);
        let mut f = facts();
        f.dirty = true;
        assert_eq!(decide(&f), Step::Commit);
    }

    #[test]
    fn finished_work_gets_one_reviewer_then_waits() {
        let mut f = facts();
        assert_eq!(decide(&f), Step::Review { count: 1 });
        f.reviewers = 1;
        assert_eq!(decide(&f), Step::Wait);
    }

    #[test]
    fn failure_goes_back_then_escalates_at_the_limit() {
        let mut f = facts();
        f.reviewers = 1;
        f.verdicts = vec![v("h1", false, "r1", "a2")];
        assert_eq!(decide(&f), Step::Correct { findings: vec!["r1 says false".into()] });
        f.corrections = 2;
        assert!(matches!(decide(&f), Step::Escalate { .. }));
    }

    #[test]
    fn only_verdicts_at_the_current_head_count() {
        let mut f = facts();
        f.head = "h2".into();
        f.verdicts = vec![v("h1", false, "r1", "a2"), v("h1", true, "r1", "a2")];
        f.corrections = 1;
        assert_eq!(decide(&f), Step::Review { count: 1 });
        f.verdicts.push(v("h2", true, "r2", "a2"));
        f.reviewers = 1;
        assert_eq!(decide(&f), Step::Done);
    }

    #[test]
    fn a_reviewers_latest_verdict_supersedes_its_earlier_one() {
        let mut f = facts();
        f.reviewers = 1;
        f.verdicts = vec![v("h1", false, "r1", "a2"), v("h1", true, "r1", "a2")];
        assert_eq!(decide(&f), Step::Done);
    }

    #[test]
    fn critical_work_needs_two_distinct_accounts() {
        let mut f = facts();
        f.required = 2;
        assert_eq!(decide(&f), Step::Review { count: 2 });
        f.reviewers = 2;
        f.verdicts = vec![v("h1", true, "r1", "a2")];
        assert_eq!(decide(&f), Step::Wait);
        f.verdicts.push(v("h1", true, "r2", "a2"));
        assert_eq!(decide(&f), Step::Review { count: 1 }, "same account twice is one pass");
        f.verdicts.push(v("h1", true, "r3", "a3"));
        f.reviewers = 3;
        assert_eq!(decide(&f), Step::Done);
    }

    #[test]
    fn a_silent_reviewer_is_replaced_once_then_escalates() {
        let mut f = facts();
        f.reviewers = 1;
        f.silent_reviewers = 1;
        assert_eq!(decide(&f), Step::Review { count: 1 });
        f.reviewers = 2;
        f.silent_reviewers = 2;
        assert!(matches!(decide(&f), Step::Escalate { .. }));
    }

    #[test]
    fn invalidated_reviews_never_count() {
        let item = |status: &str, invalidated: bool| Item {
            id: "i".into(), thread_id: "w".into(), kind: "review".into(), label: "R".into(), text: "ok".into(),
            data: Some(json!({"passed": true, "expected_sha": "h1", "by_thread": "r1", "invalidated": invalidated})),
            status: Some(status.into()), ref_: None, created_at: 0,
        };
        assert_eq!(verdicts(&[item("passed", false)]).len(), 1);
        assert!(verdicts(&[item("stale", false)]).is_empty());
        assert!(verdicts(&[item("passed", true)]).is_empty());
    }

    fn account(id: &str, kind: BackendKind) -> Account {
        Account { id: id.into(), kind, name: id.into(), folder: None }
    }

    #[test]
    fn reviewers_prefer_another_provider_and_avoid_the_author() {
        let all = vec![account("c1", BackendKind::Claude), account("c2", BackendKind::Claude), account("x1", BackendKind::Codex)];
        let one = pick_reviewers(&all, &[], None, "claude", "c1", false, false, 1, &[]).unwrap();
        assert_eq!(one[0].id, "x1");
        let limited = pick_reviewers(&all, &["x1".into()], None, "claude", "c1", false, false, 1, &[]).unwrap();
        assert_eq!(limited[0].id, "c2");
        let preferred = pick_reviewers(&all, &[], Some("c2"), "claude", "c1", false, false, 1, &[]).unwrap();
        assert_eq!(preferred[0].id, "c2");
        let crit = pick_reviewers(&all, &[], None, "claude", "c1", false, true, 2, &[]).unwrap();
        assert_eq!(crit.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["x1", "c2"]);
        assert!(pick_reviewers(&all, &[], None, "claude", "c1", true, false, 2, &[]).is_err());
        // Only the author's account: allowed for ordinary review, never for required independence.
        let solo = vec![account("c1", BackendKind::Claude)];
        assert_eq!(pick_reviewers(&solo, &[], None, "claude", "c1", false, false, 1, &[]).unwrap()[0].id, "c1");
        assert!(pick_reviewers(&solo, &[], None, "claude", "c1", false, true, 1, &[]).is_err());
    }
}
