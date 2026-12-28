//! The accounts a project allows for work Council places by itself. Ticking worker accounts in a
//! project's settings leaves the others out: Council never picks one of those for a review, for the
//! replacement of a lost or failed one, or to move work to when an account runs out. None ticked
//! means no restriction, as before. Within the allowed accounts every other rule stays as it is
//! (another provider first, never the author's account when that can be avoided, two accounts
//! for critical work).
//!
//! Only new launches ask here. A turn that already started goes on, and its verdict counts. A
//! review that still waits in the queue is held once its account is left out; Council then replaces
//! its own ones with a review on an allowed account.
//!
//! An account the user picks for a worker by hand is their own decision and stays.

use super::{autopilot, AppState, Project, Sink, Thread};
use crate::backends::{Account, BackendKind};
use crate::orchestration::dispatch;
use anyhow::{ensure, Result};
use serde_json::Value;
use std::sync::Arc;

/// In every reason that comes from the project's choice (see [`barred`]).
const CHOICE: &str = "among this project's worker accounts";
const HOW: &str = "Tick another account under \"Default worker accounts\" in the project's settings to allow it";

pub(crate) fn restricted(project: &Project) -> bool {
    !project.default_worker_accounts.is_empty()
}

/// An account that was removed since still restricts: its place is never taken by one left out.
pub(crate) fn allows(project: &Project, account: &str) -> bool {
    !restricted(project) || project.default_worker_accounts.iter().any(|id| id == account)
}

pub(crate) fn allowed(st: &AppState, project: &Project) -> Result<Vec<Account>> {
    Ok(st.store.accounts()?.into_iter().filter(|a| allows(project, &a.id)).collect())
}

pub(crate) fn no_codex(st: &AppState, project: &Project) -> Result<bool> {
    Ok(restricted(project) && !allowed(st, project)?.iter().any(|a| a.kind == BackendKind::Codex))
}

/// Task facts, or a coordinator's arguments, that make this a review.
pub(crate) fn is_review(facts: &Value) -> bool {
    facts["review_of"].is_string() || matches!(facts["task_kind"].as_str(), Some("review" | "code_review" | "design_review"))
}

/// A named account for a review must be an allowed one.
pub(crate) fn check_named(project: &Project, account: &Account) -> Result<()> {
    ensure!(allows(project, &account.id), "{} is not {CHOICE}, so it can't review here. {HOW}", account.name);
    Ok(())
}

/// Why no `count` allowed accounts can review `author`, account by account.
pub(crate) fn none_left(st: &AppState, project: &Project, author: &Thread, require: bool, critical: bool, count: usize, used: &[String]) -> Result<String> {
    let mut each = vec![];
    for a in allowed(st, project)? {
        let why = if used.contains(&a.id) {
            "already has a review of this commit"
        } else if require && a.kind.as_str() == author.backend {
            "same provider as the author, and the review policy requires another"
        } else if (require || critical) && Some(a.id.as_str()) == author.account_id.as_deref() {
            "wrote this work"
        } else if crate::chats::exhausted(st, &a.id) {
            "at its usage limit"
        } else {
            "available"
        };
        each.push(format!("{}: {why}", a.name));
    }
    let each = if each.is_empty() { "none of them is set up any more".into() } else { each.join("; ") };
    let need = match (critical, count) {
        (true, _) => " (critical work needs two accounts other than the author's)".to_string(),
        (_, 0 | 1) => String::new(),
        (_, n) => format!(" ({n} are needed)"),
    };
    Ok(format!("no independent reviewer account is available {CHOICE}{need}: {each}. The review stays pending and starts by itself when one can take it. {HOW}"))
}

/// Why work stays where it is although an account that was left out could take it.
pub(crate) fn no_move() -> String {
    format!("no account {CHOICE} can take it now. {HOW}")
}

/// Whether this reason is one the project's choice of accounts gave.
pub(crate) fn barred(reason: &str) -> bool {
    reason.contains(CHOICE)
}

/// Why this review must not start on its account, or None. Only for one that never started and
/// whose account Council or the coordinator picked.
pub(crate) fn hold(st: &AppState, t: &Thread) -> Result<Option<String>> {
    if t.kind != "worker" || t.session_id.is_some() || t.generation != 0 || !matches!(t.status.as_str(), "queued" | "starting") {
        return Ok(None);
    }
    let review = match t.created_by.as_str() {
        // Without routing evidence its own reviews start without task facts.
        autopilot::ORIGIN => true,
        "coordinator" | "cloud-review" => is_review(&dispatch::facts(&st.store, &t.id)?),
        _ => false,
    };
    let Some(account) = t.account_id.as_deref().filter(|_| review) else { return Ok(None) };
    let project = st.store.project(&t.project_id)?;
    if allows(&project, account) {
        return Ok(None);
    }
    let name = st.store.account(account).map(|a| a.name).unwrap_or_else(|_| "Its account".into());
    Ok(Some(format!("{name} is no longer {CHOICE}, so this review doesn't start on it")))
}

/// On a heartbeat, for a review that [`hold`] keeps in the queue. One Council started gives way to a
/// review on an allowed account, as soon as there is one: the old one is removed first, and it never
/// ran, so there are never two. The coordinator hears once about one it started itself.
pub(super) async fn requeue(st: &Arc<AppState>, sink: &Sink, r: &Thread) -> Result<()> {
    if r.status != "queued" {
        return Ok(());
    }
    let Some(why) = hold(st, r)? else { return Ok(()) };
    if r.created_by != autopilot::ORIGIN {
        let text = format!("The review by thread {} \"{}\" waits: {why}. Take it back with remove_unstarted_worker and start it again without naming an account. {HOW}.", r.number, r.title);
        autopilot::report_once(st, sink, r, "", "account-left-out", &text)?;
        return Ok(());
    }
    autopilot::replace_unstarted(st, sink, r, &why).await
}
