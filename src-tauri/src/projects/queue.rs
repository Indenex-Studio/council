//! The store owns launch identities. A wakeup only requests a fresh planner
//! check. Never reconstruct a task, resume an old run or replay a cloud turn.
use super::{coordinator, dispatch, overflow, queue_health::{Evidence, Pass}, worker, AppState, Sink, Thread};
use crate::optimization::{admission, notices};
use crate::orchestration::{review_host, review_outbox::Launch, web_refusal};
use serde_json::json;
use std::sync::Arc;

const STARTS: usize = 8;
/// Queue pages one pass may read before it yields to the next release or heartbeat.
const PAGES: usize = 8;

/// Startup and slot releases always start with the oldest waiter.
pub fn start_queued<'a>(st: &'a Arc<AppState>, sink: &'a Sink) -> super::Boxed<'a, ()> {
    Box::pin(async move {
        // Council's own waiting turns (corrections, reminders) take freed slots first.
        super::autopilot::run_waiting(st, sink).await;
        drain(st, sink, false).await;
    })
}

/// Only the queue's own pass, without waiting Council turns. For a start that was just put back in
/// the queue (`start_configured`), whose future can't also contain the autopilot's.
pub(super) async fn recheck(st: &Arc<AppState>, sink: &Sink) {
    drain(st, sink, false).await;
}

/// Run the queue's own pass after `ms`, from a plain function, so a cloud launch that waits for
/// its account (see cloud_capacity) can ask for one without its future containing the queue's.
pub(super) fn recheck_after(st: Arc<AppState>, sink: Sink, ms: u64) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        drain(&st, &sink, false).await;
    });
}

/// Returns what this pass learned about waiting workers, for diagnostics only.
pub(super) async fn catch_up(st: &Arc<AppState>, sink: &Sink) -> Option<Pass> {
    super::autopilot::run_held(st, sink).await;
    // Also runs (or clears) Council turns left waiting when no release followed.
    super::autopilot::run_waiting(st, sink).await;
    drain(st, sink, true).await
}

pub(super) fn stage(st: &AppState, sink: &Sink, t: &Thread) -> anyhow::Result<bool> {
    // Never let a rejected new assignment fall through to legacy admission.
    // Return the saved thread to MCP even on failure so it keeps its identity.
    if admission::stage(st, t).is_ok() {
        super::throughput::queued(st, t);
        return Ok(true);
    }
    let msg = "Could not validate this queue entry. Check the task and its prerequisites.";
    if st.store.fail_queued_setup(&t.id, msg)? {
        super::status_changed(st, &t.id, "queued", "failed");
        worker::emit(
            sink,
            &t.id,
            "status",
            json!({"status":"failed","error":msg,"generation":0,"project_id":t.project_id}),
        );
    }
    Ok(false)
}

pub(crate) fn eligible(st: &AppState, t: &Thread) -> bool {
    waiting_for(st, t).is_none()
}

/// Nothing starts on this account now: it is at a usage limit, or its usage can't be read.
pub(super) fn spent(st: &AppState, account: &str) -> bool {
    crate::chats::limits(st).iter().any(|l| l.account_id == account && l.limited)
        || !matches!(crate::orchestration::has_exhausted_window(&st.store, account), Ok(false))
}

/// Why a web session that waits here won't start on the account it was given.
pub(super) const REFUSED: &str = "Claude refuses to open web sessions on its account. Council gives it to another account on the next pass, or ends it if none can take it";

fn refused(st: &AppState, t: &Thread) -> bool {
    t.cloud && t.backend == "claude" && t.session_id.is_none() && t.account_id.as_deref().is_some_and(|a| web_refusal::held(&st.store, a))
}

/// A web session that waited here while Claude refused its account leaves that account: a worker goes
/// to another one. Anything else ends with the reason, and a review that Council started is given to
/// another reviewer. Waiting would only ask Claude again, one launch per hold.
fn leave_refused(st: &Arc<AppState>, sink: &Sink, t: &Thread) -> anyhow::Result<Option<Thread>> {
    let own = t.account_id.as_deref().unwrap_or_default();
    let Err(why) = web_refusal::check(&st.store, own) else { return Ok(None) };
    if t.profile != "read_only" && !dispatch::critical(&st.store, t)? {
        let (project, all) = (st.store.project(&t.project_id)?, st.store.accounts()?);
        let next = all.iter()
            .filter(|a| a.id != own && a.kind == crate::backends::BackendKind::Claude && !crate::chats::nearly_out(st, &a.id) && !st.gate.is_closed(&a.id))
            .filter(|a| crate::orchestration::launch(&st.store, &st.settings(), a, Some(&t.project_id), Some(&t.id), t.model.as_deref(), None).is_ok())
            .min_by_key(|a| coordinator::set_aside(&project, &all, a));
        if let Some(next) = next {
            let moved = Thread { account_id: Some(next.id.clone()), ..t.clone() };
            let facts = dispatch::facts(&st.store, &t.id)?;
            if st.store.move_unsent_web(t, &next.id, |tx| admission::reassign_in(tx, &moved, &facts))? {
                super::note(st, sink, &t.id, &format!("Claude refuses to open web sessions on {}, so Council starts this on {} instead.", st.store.account(own)?.name, next.name));
                worker::emit(sink, &t.id, "status", json!({"status":"queued","generation":t.generation,"project_id":t.project_id,"account_id":next.id}));
                return Ok(Some(st.store.thread(&t.id)?));
            }
            return Ok(None);
        }
    }
    let msg = format!("Not started: {why:#}");
    if st.store.fail_unsent_web(t, &msg)? {
        super::reviewer_refused(st, sink, t);
        super::status_changed(st, &t.id, "queued", "failed");
        worker::emit(sink, &t.id, "status", json!({"status":"failed","error":msg,"generation":t.generation,"project_id":t.project_id}));
    }
    Ok(None)
}

/// Why every new local worker waits while others run.
pub(super) const NO_SLOT: &str = "Every local worker slot on this computer is in use";

/// What holds this queued worker back right now, or None when it may start. The note on its
/// timeline only says what held it when it was queued.
pub(crate) fn waiting_for(st: &AppState, t: &Thread) -> Option<serde_json::Value> {
    let because = |reason: &str| Some(json!({"reason": reason}));
    if t.codex_history_only() {
        return because("history only");
    }
    if super::pause::is(st, &t.project_id) {
        return super::pause::plan(t)["blocked"].as_array().and_then(|b| b.first().cloned());
    }
    // A review that waited here while its commit got its verdict has nothing left to do.
    match super::autopilot::stale_review(st, t) {
        Ok(None) => {}
        Ok(Some(why)) => return because(why),
        Err(_) => return because("Council couldn't check whether its review is still needed"),
    }
    // Unreadable: don't start what may be a duplicate.
    if super::overtaken::held(st, &t.id).unwrap_or(true) {
        return Some(json!({"reason": "overtaken", "action": "Newer workers were started while this one was stuck. Remove it with remove_unstarted_worker, or start it with keep_queued_worker."}));
    }
    if !t.cloud && coordinator::running_workers(st, None) + super::autopilot::reserved_slots(st) >= st.settings().max_workers as usize {
        return because(NO_SLOT);
    }
    let Some(account) = t.account_id.as_deref() else {
        return because("It has no account");
    };
    if st.gate.is_closed(account) {
        return crate::account_gate::plan(t)["blocked"].as_array().and_then(|b| b.first().cloned());
    }
    if let Some(until) = super::cloud_capacity::waits_until(st, t) {
        return because(&format!("Its last launch failed before anything was sent; it tries again in {} min", (until - crate::store::now_ms() + 59_999) / 60_000));
    }
    // A new Codex cloud task waits for room on its account (see cloud_capacity).
    if let Some(reason) = super::cloud_capacity::hold(st, t) {
        return because(&reason);
    }
    // Claude refuses its account: that is the reason only once nothing else holds it, because it may end
    // for it (see leave_refused). Usage doesn't matter then: it has to go to another account anyway.
    let refused = refused(st, t);
    if !refused && spent(st, account) {
        return because("Its account is at a usage limit, or its usage can't be read");
    }
    let ready = || refused.then(|| json!({"reason": REFUSED}));
    match dispatch::snapshot(st, t) {
        Ok(None) => ready(),
        Ok(Some(plan)) if dispatch::check(&plan, t).is_ok() => ready(),
        Ok(Some(plan)) => plan["blocked"].as_array().into_iter().flatten().find(|b| b["id"] == t.id).cloned()
            .or_else(|| because("not ready")),
        Err(_) => because("The planner couldn't check it"),
    }
}

/// A refused admission is a hold. Unreadable evidence says nothing either way.
fn verdict(admitted: &anyhow::Result<bool>) -> Option<bool> {
    match admitted {
        Ok(ready) => Some(*ready),
        Err(e) if e.is::<rusqlite::Error>() || e.is::<serde_json::Error>() => None,
        Err(_) => Some(false),
    }
}

/// Check workers the start budget left behind, using the claim's own evidence.
/// The reservation always rolls back, so this cannot grant or use a send right.
pub(crate) async fn probe(
    st: &AppState,
    rest: impl IntoIterator<Item = admission::Selection>,
    evidence: &mut Evidence,
) {
    for selection in rest {
        let (Some(t), Some(e)) = (selection.worker, selection.entry) else { continue };
        let registry = st.workers.lock().await;
        // Only its one-use claim can verify a review's consent and checkout.
        let known = if review_host::assigned(&t) || registry.contains_key(&t.id) {
            None
        } else {
            verdict(&admission::preflight_review(st, &t, Some(&e)))
        };
        evidence.insert((e.task.project, e.task.id, e.generation), known);
    }
}

/// Start what can start now. A new cloud worker is launched after the pass, without the queue lock:
/// it downloads from GitHub first, and nothing else has to wait for that. Then the queue is read
/// again, because the next cloud worker waited for it.
async fn drain(st: &Arc<AppState>, sink: &Sink, heartbeat: bool) -> Option<Pass> {
    let mut launch = None;
    let pass = start_ready(st, sink, heartbeat, &mut launch).await;
    if heartbeat {
        if let Some(first) = launch {
            let (st, sink) = (st.clone(), sink.clone());
            tokio::spawn(async move { launch_waiting(&st, &sink, first).await });
        }
    } else if let Some(first) = launch {
        launch_waiting(st, sink, first).await;
    }
    pass
}

type CloudStart = (super::CloudClaim, tokio::sync::OwnedMutexGuard<()>);

async fn launch_waiting(st: &Arc<AppState>, sink: &Sink, first: CloudStart) {
    let mut launch = Some(first);
    while let Some((claimed, one)) = launch.take() {
        let _ = super::run_cloud_launch(st, sink, claimed).await;
        drop(one);
        start_ready(st, sink, false, &mut launch).await;
    }
}

/// One pass over the queue, under its lock. Puts the cloud worker it claimed, if any, in `launch`.
async fn start_ready(st: &Arc<AppState>, sink: &Sink, heartbeat: bool, launch: &mut Option<CloudStart>) -> Option<Pass> {
    let mut cursor = st.queue_lock.lock().await;
    let enabled = st.settings().heartbeat_minutes > 0;
    if heartbeat && !enabled {
        return None;
    }
    let ready = if heartbeat {
        admission::recover(st)
    } else {
        admission::repair(st)
    };
    if ready.is_err() {
        return None;
    }
    // Refused cloud launches go back in the cloud queue (never to this computer) and start like
    // any new cloud task once their account has room.
    super::cloud_rescue::requeue_refused(st, sink).await;
    let after = if heartbeat {
        *cursor
    } else {
        Default::default()
    };
    let mut evidence = Evidence::new();
    let mut remaining = STARTS;
    let mut reported_limit = false;
    // Ordinary releases revisit the head without losing heartbeat progress.
    let advance = enabled && (heartbeat || *cursor == Default::default());
    let mut next = after;
    let mut full;
    let mut pages = 0;
    // On a release, a page of held work must not hide ready work behind it
    // until later heartbeats walk the cursor there. Keep reading while starts remain.
    let page = loop {
        let Ok(page) = admission::page(&st.store, next, enabled) else {
            return None;
        };
        pages += 1;
        full = page.len() == admission::PAGE_SIZE;
        let mut page = page.into_iter();
        for selection in page.by_ref() {
            next = selection.after;
            let Some(mut t) = selection.worker else { continue };
            let mut entry = selection.entry;
            // Opt-in cloud overflow: waiting local work moves to a Codex cloud task when every
            // local slot is busy, then takes the ordinary cloud path below.
            if !t.cloud && !super::overtaken::held(st, &t.id).unwrap_or(true) {
                if let Some(moved) = overflow::offload(st, sink, &t) {
                    match admission::entry(&st.store, &moved.project_id, &moved.id) {
                        Ok(e) => {
                            t = moved;
                            entry = e;
                        }
                        // Unreadable enrollment: the next pass sees the moved worker.
                        Err(_) => continue,
                    }
                }
            }
            // Only when nothing else holds it: other work it needs, a paused project or a sign-in comes first.
            if refused(st, &t) && waiting_for(st, &t).is_some_and(|w| w["reason"] == REFUSED) {
                let moved = match leave_refused(st, sink, &t) {
                    Ok(moved) => moved,
                    Err(e) => {
                        eprintln!("council: thread {} stays queued on an account that Claude refuses: {e:#}", t.number);
                        None
                    }
                };
                let Some(moved) = moved else { continue };
                let Ok(e) = admission::entry(&st.store, &moved.project_id, &moved.id) else { continue };
                t = moved;
                entry = e;
            }
            let selected = entry.as_ref();
            let mut record = |ready: Option<bool>| {
                if let Some(e) = selected {
                    evidence.insert((e.task.project.clone(), e.task.id.clone(), e.generation), ready);
                }
            };
            // Visited. Any path that reaches no verdict below leaves it unknown.
            record(None);
            let review = review_host::assigned(&t);
            if review && (!enabled || selected.is_none() || t.cloud) {
                continue;
            }
            // Replan after every reservation, including those made by another
            // project. The launch paths revalidate placement, billing and generation.
            if eligible(st, &t) {
                // One cloud launch at a time. The pass after it takes the next one.
                let one = match t.cloud.then(|| st.cloud_start.clone().try_lock_owned()) {
                    Some(Err(_)) => continue,
                    Some(Ok(one)) => Some(one),
                    None => None,
                };
                // Preserve T208's definitive local preflight failure path. No
                // external launch is possible on a rejected route.
                if !t.cloud && enabled && !review {
                    if !matches!(admission::can_preflight(st, &t, selected), Ok(true)) {
                        continue;
                    }
                    let Some(a) = t
                        .account_id
                        .as_deref()
                        .and_then(|id| st.store.account(id).ok())
                    else {
                        continue;
                    };
                    if let Err(e) = crate::orchestration::launch(
                        &st.store,
                        &st.settings(),
                        &a,
                        Some(&t.project_id),
                        Some(&t.id),
                        t.model.as_deref(),
                        None,
                    ) {
                        failed(st, sink, &t, &e);
                        continue;
                    }
                }
                let intent = {
                    let registry = st.workers.lock().await;
                    if registry.contains_key(&t.id) {
                        continue;
                    }
                    let intent = if review {
                        match review_host::claim(st, &t, || admission::preflight_review(st, &t, selected)) {
                            Ok(launch) => {
                                crate::repeats::over("held-review", &t.id);
                                Some(launch)
                            }
                            Err(_) => {
                                crate::repeats::note("held-review", &t.id, "", format!("local review by thread {} held pending verified authorization or delivery", t.number));
                                record(Some(false));
                                continue;
                            }
                        }
                    } else { None };
                    match admission::claim_selected(st, &t, selected) {
                        Ok(true) => intent,
                        refused => {
                            record(verdict(&refused));
                            if let Err(e) = refused {
                                if e.is::<admission::ContextLimit>() && !reported_limit {
                                    crate::repeats::note("queue-limit", "", "", e.to_string());
                                    reported_limit = true;
                                }
                            }
                            continue;
                        }
                    }
                };
                if let Some(one) = one {
                    if let Ok(Some(claimed)) = super::claim_cloud_launch(st, &t) {
                        *launch = Some((claimed, one));
                    }
                } else {
                    start_local(st, sink, &t, intent).await;
                }
                remaining = remaining.saturating_sub(1);
                if enabled && remaining == 0 {
                    break;
                }
            } else {
                record(Some(false));
            }
        }
        // A heartbeat keeps its one-page budget and resumes from its cursor.
        if heartbeat || !full || remaining == 0 || pages == PAGES {
            break page;
        }
    };
    if advance {
        *cursor = if full || remaining == 0 {
            next
        } else {
            Default::default()
        };
    }
    if heartbeat && notices::enabled(st) {
        probe(st, page, &mut evidence).await;
    }
    Some(Pass { evidence, from_head: after == Default::default(), to_tail: !full })
}

async fn start_local(st: &Arc<AppState>, sink: &Sink, t: &Thread, review: Option<Launch>) {
    #[cfg(test)]
    super::test_hooks::admitted(t);
    let started = async {
        let spec = super::worker_spec(st, t).await?;
        worker::spawn_queued(st.clone(), sink.clone(), t, spec, review.as_ref()).await
    }
    .await;
    if let Err(e) = started {
        if review.is_some() {
            // A consumed review intent has no automatic retry path.
            eprintln!("council: review delivery uncertain, held for inspection");
        } else if dispatch::held(&e) {
            // Another start took the slot after this pass chose the worker. Registration refused
            // before anything launched, so it stays queued for the next slot release.
            if let Err(e) = admission::never_launched(st, t) {
                eprintln!("council: could not return a held start to the queue: {e:#}");
            }
        } else {
            failed(st, sink, t, &e);
        }
    }
}

fn failed(st: &AppState, sink: &Sink, t: &Thread, e: &anyhow::Error) {
    let msg = format!("Couldn't start from the queue: {e:#}");
    if st.store.fail_local_start(t, &msg).unwrap_or(false) {
        super::status_changed(st, &t.id, "queued", "failed");
        worker::emit(
            sink,
            &t.id,
            "status",
            json!({"status":"failed","error":msg,"generation":t.generation,"project_id":t.project_id}),
        );
    }
}
