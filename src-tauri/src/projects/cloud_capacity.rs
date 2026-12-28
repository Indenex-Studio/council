//! How many new Codex cloud tasks each account may start, and what to do when Codex refuses one.
//!
//! Codex limits how many cloud tasks one account can run at once, and its CLI says so only on
//! stderr, with no task ID on stdout. Before this module Council launched every waiting cloud
//! worker at once, so past that limit each launch failed for good ("No cloud task ID received").
//!
//! * A new cloud task starts only while its account runs fewer than `cloud_task_limit` Codex
//!   cloud tasks (Settings → Workers). A task whose stream was lost stops counting after 45 silent
//!   minutes, because nothing would ever report its end. A restart only stops Council's own monitors,
//!   so it is such a loss too, and frees nothing at once. The rest wait in the queue, as local work does for a slot.
//! * A launch that Codex refused outright (no output on stdout and an explicit concurrency or
//!   rate-limit error, so nothing was created) puts its account in a cooldown that doubles with
//!   each further refusal (1, 2, 4 … 30 min). New launches on that account wait until it ends.
//!   The limit it hit is remembered for half an hour after the last refusal, then the setting
//!   applies again.
//! * The refused worker goes back into the cloud queue as the same worker (`cloud_rescue`) and
//!   launches again after the cooldown, as often as it takes. It never falls back to this
//!   computer: local is a last resort, for work that has no cloud path at all.
//!
//! The state is per app (`AppState::cloud_capacity`), never a process-wide static.
use super::{status, AppState, Sink, Thread};
use crate::store::{now_ms, CloudDisconnect, CloudDisconnectCause, CloudMonitor, Store};
use std::collections::HashMap;
use std::sync::Arc;

/// Default for `cloud_task_limit`: running Codex cloud tasks per account.
pub const DEFAULT_LIMIT: u32 = 12;
/// Starts every error a refused launch leaves on its worker, so the autopilot can recognize it.
pub const REFUSED: &str = "Codex did not accept the cloud task";
/// How long a limit learned from a refusal holds.
const LEARNED_MS: i64 = 30 * 60_000;

#[cfg(not(test))]
const BACKOFF_MS: i64 = 60_000;
#[cfg(test)]
const BACKOFF_MS: i64 = 40;
const MAX_BACKOFF_MS: i64 = 30 * 60_000;

#[derive(Default)]
pub(crate) struct Book {
    accounts: HashMap<String, Account>,
    /// A cooldown for tests that must not see it end by itself (`set_cooldown`).
    #[cfg(test)]
    fixed: Option<i64>,
}

#[derive(Default, Clone)]
struct Account {
    /// Refusals since the last accepted launch.
    strikes: u32,
    /// No new launch on this account before this time.
    until: i64,
    /// Running tasks that Codex accepted at most, as learned from a refusal, and when.
    learned: Option<(usize, i64)>,
}

fn book(st: &AppState) -> std::sync::MutexGuard<'_, Book> {
    st.cloud_capacity.lock().unwrap_or_else(|p| p.into_inner())
}

/// Wait after the `strikes`-th refusal in a row.
pub fn backoff(strikes: u32) -> i64 {
    (BACKOFF_MS << strikes.saturating_sub(1).min(10)).min(MAX_BACKOFF_MS)
}

/// Codex cloud tasks on this account that are starting or running now. Idle tasks have finished
/// their turn in Codex, and queued ones haven't started. A task whose stream was lost counts only
/// until it is `lost`: Codex refuses a launch past its own limit, and that is handled. The same goes
/// for one whose monitor a restart stopped (`cut_off`), whatever its local status says.
pub fn running(st: &AppState, account: &str) -> usize {
    let now = now_ms();
    st.store.threads(None).unwrap_or_default().iter()
        .filter(|t| t.kind == "worker" && t.cloud && t.backend == "codex" && t.account_id.as_deref() == Some(account)
            && (status::RUNNING.contains(&t.status.as_str()) || cut_off(t)) && !lost(&st.store, t, now).unwrap_or(false))
        .count()
}

/// A restart stopped the monitor of this turn before its end was seen, so it may still run.
fn cut_off(t: &Thread) -> bool {
    t.codex_recovery_held() && t.cloud_monitor.as_ref().is_some_and(|m| !matches!(m.state.as_str(), "completed" | "failed"))
}

/// Council lost sight of this turn without a recorded cause or a recovery deadline, which is all
/// that `Thread::codex_lost_quiet` goes by, and the last sign of it is `QUIET_MS` old:
/// * a restart cut it off and nothing restored its monitor ("Resume after a restart" is off),
/// * Codex refused a message as busy, which ends the monitoring without a loss,
/// * only the local monitor was resumed, or it was lost before causes were recorded.
///
/// A turn that Council's own process still waits for is none of these, however silent it is.
fn unwatched_quiet(t: &Thread, now: i64) -> bool {
    let Some(m) = t.cloud_monitor.as_ref().filter(|_| t.cloud && t.backend == "codex" && t.kind == "worker") else {
        return false;
    };
    if !m.disconnected || m.disconnect.is_some() || m.recovery.is_some() || matches!(m.state.as_str(), "completed" | "failed" | "connecting") {
        return false;
    }
    let unwatched = t.codex_interrupted() || t.status == "working" && (m.passive || m.last_busy.is_some() || m.transport_error.is_some());
    unwatched && [Some(m.since), m.last_event, m.last_activity, m.last_check, m.last_busy, m.transport_error]
        .into_iter().flatten().max().is_some_and(|at| now - at >= CloudMonitor::QUIET_MS)
}

/// Council can't see this Codex turn any more, for long enough that it no longer keeps other work
/// from starting (`Thread::codex_lost_quiet`, `unwatched_quiet`). A follow-up on its way counts as work again. One that
/// was cut off may have arrived, and an earlier loss says nothing about it, so it gets its own time.
/// That is when Council last tried to send (`last_check`), because a message can wait for hours
/// first. A busy refusal is a sign too: only a turn that still runs refuses.
pub(crate) fn lost(store: &Store, t: &Thread, now: i64) -> anyhow::Result<bool> {
    if !t.codex_lost_quiet(now) && !unwatched_quiet(t, now) {
        return Ok(false);
    }
    let tried = t.cloud_monitor.as_ref().and_then(|m| m.last_check.max(m.last_busy));
    if tried.is_some_and(|at| now - at < CloudMonitor::QUIET_MS) {
        return Ok(false);
    }
    Ok(match store.cloud_head(&t.id)? {
        Some(i) => match i.status.as_deref() {
            Some("cloud_queued" | "cloud_sending" | "cloud_retry") => false,
            Some("cloud_uncertain") => now - i.created_at >= CloudMonitor::QUIET_MS,
            _ => true,
        },
        None => true,
    })
}

/// Council put another review in the place of this lost one (`autopilot::replace_lost`), its launcher
/// is gone, and it got nothing but Council's question for its verdict since. It writes nothing and
/// nobody waits for it any more, so it needs no slot in its project. It may still run in Codex, so its
/// account goes on counting it.
///
/// Council replaces a review while its launcher may still run, so the replacement alone proves nothing.
/// Anything that doesn't fit keeps the slot until the review is `lost`.
pub(crate) fn replaced_review(store: &Store, t: &Thread) -> anyhow::Result<bool> {
    if t.profile != "read_only" || !t.cloud || t.backend != "codex" {
        return Ok(false);
    }
    let Some(exit) = t.cloud_monitor.as_ref().and_then(|m| launcher_gone(m, now_ms())) else { return Ok(false) };
    // An open message is on its way or may have arrived, unless its own turn is the one that ended.
    if store.cloud_head(&t.id)?.is_some_and(|i| i.status.as_deref() != Some("cloud_uncertain") || Some(&i.id) != exit.item.as_ref()) {
        return Ok(false);
    }
    let c = store.conn();
    super::autopilot::init(&c)?;
    // Only Council's own question gives no work. The label alone doesn't show that it is one: it is the
    // sender's name, and a user can be named Council. Any other message is newer work if it was written
    // after the replacement, if its turn is the one that was lost, if it was sent after that turn's own
    // message (the first turn has none), or if it may have arrived and no end was seen. A message can
    // wait from before the replacement and be sent after it. The brief is a message too, without a delivery status.
    // The monitor's state is read as it was saved: reading a thread turns "connecting" into "stale".
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM autopilot_actions a WHERE a.action='lost:'||?1 AND a.completed=1
           AND (SELECT json_extract(t.cloud_monitor,'$.state') IN ('unknown','stale') FROM threads t WHERE t.id=?1)
           AND NOT EXISTS(SELECT 1 FROM thread_items i WHERE i.thread_id=?1 AND i.kind='user' AND NOT (i.label='Council' AND i.text=?3)
             AND (i.created_at>=a.created_at OR i.id=?2 OR (i.status GLOB 'cloud_*' AND (i.status NOT IN ('cloud_sent','cloud_failed')
               OR i.rowid>coalesce((SELECT l.rowid FROM thread_items l WHERE l.id=?2),0))))))",
        rusqlite::params![t.id, exit.item, super::autopilot::ASK_VERDICT], |r| r.get(0))?)
}

/// The exit of this turn's launcher, if that is the last thing that happened here. No other cause says
/// that it exited: a lost stream is recorded while Council still reads from it. An exit stays on record through the
/// next attempt, until Codex confirms a new turn, so that attempt must not have begun.
fn launcher_gone(m: &CloudMonitor, now: i64) -> Option<&CloudDisconnect> {
    let exit = m.disconnect.as_ref().filter(|d| d.cause == CloudDisconnectCause::LauncherExit)?;
    let newer = !m.disconnected || m.last_check.is_some_and(|at| at > exit.at)
        || m.receipt_turn.is_some() && m.receipt_turn != exit.turn
        || m.receipt_item.is_some() && m.receipt_item != exit.item
        || m.last_busy.is_some_and(|at| now - at < CloudMonitor::QUIET_MS);
    (!newer).then_some(exit)
}

/// The running-task limit for an account now: the setting, or one below the count Codex last
/// refused at, while that is recent.
pub fn limit(st: &AppState, account: &str) -> usize {
    let configured = st.settings().cloud_task_limit.max(1) as usize;
    let now = now_ms();
    match book(st).accounts.get(account).and_then(|a| a.learned) {
        Some((learned, at)) if now - at < LEARNED_MS => configured.min(learned.max(1)),
        _ => configured,
    }
}

/// A worker that would create a new Codex cloud task (rather than follow up on one).
pub fn creates(t: &Thread) -> bool {
    t.cloud && t.backend == "codex" && t.session_id.is_none() && t.generation == 0
}

/// Why a new Codex cloud task can't start on this account now, or None when it can.
pub fn hold(st: &AppState, t: &Thread) -> Option<String> {
    if !creates(t) {
        return None;
    }
    account_hold(st, t.account_id.as_deref()?)
}

/// Launches of one worker that may fail before the provider is asked, over about five hours.
const UNSENT_TRIES: u32 = 12;

/// When a worker whose launch never reached the provider may try again, if that is still to come.
pub fn waits_until(st: &AppState, t: &Thread) -> Option<i64> {
    let waits = st.cloud_waits.lock().unwrap_or_else(|p| p.into_inner());
    waits.get(&t.id).map(|(_, until)| *until).filter(|until| *until > now_ms())
}

/// The worker's launch went through: forget its earlier failures.
pub(super) fn launched(st: &AppState, id: &str) {
    st.cloud_waits.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
}

/// Whether launches wait to be tried again.
pub(super) fn waits(st: &AppState) -> bool {
    !st.cloud_waits.lock().unwrap_or_else(|p| p.into_inner()).is_empty()
}

/// The connection is back: nothing has to wait for its next try. True if something did. That try is
/// extra: a connection that comes and goes doesn't use up a launch's own.
pub(super) fn stop_waiting(st: &AppState) -> bool {
    let mut waits = st.cloud_waits.lock().unwrap_or_else(|p| p.into_inner());
    for (tries, until) in waits.values_mut().filter(|(_, until)| *until > 0) {
        (*tries, *until) = (tries.saturating_sub(1), 0);
    }
    !waits.is_empty()
}

/// A launch failed with `e`. True when the provider was never asked for anything and the cause can
/// pass: the worker is back in the cloud queue and starts again after a wait.
pub(super) async fn try_later(st: &Arc<AppState>, sink: &Sink, t: &Thread, e: &anyhow::Error) -> bool {
    // A lock file that a killed git left in the launcher checkout goes away too (`prepare_launcher`).
    if !super::autopilot::may_pass(e) && !format!("{e:#}").contains(".lock': File exists") {
        return false;
    }
    // The thread and its queue entry change together: a queue pass that saw only one of the two
    // would take the launch for a lost one, and the worker would wait for good.
    let queue = st.queue_lock.lock().await;
    let tries = st.cloud_waits.lock().unwrap_or_else(|p| p.into_inner()).get(&t.id).map_or(0, |(n, _)| *n) + 1;
    // While the connection is known to be away, a try says nothing about the launch.
    let tries = if super::net::link(st).away(now_ms()) { tries.min(UNSENT_TRIES) } else { tries };
    if tries > UNSENT_TRIES || !st.store.requeue_unsent_cloud(t).unwrap_or(false) {
        st.cloud_waits.lock().unwrap_or_else(|p| p.into_inner()).remove(&t.id);
        return false;
    }
    let wait = backoff(tries);
    st.cloud_waits.lock().unwrap_or_else(|p| p.into_inner()).insert(t.id.clone(), (tries, now_ms() + wait));
    // Its queue entry follows it. A worker launched directly gets its first one here.
    if let Err(e) = crate::optimization::admission::never_launched(st, t) {
        eprintln!("council: could not return cloud launch {} to the queue: {e:#}", t.number);
    }
    if !super::queue::stage(st, sink, t).unwrap_or(false) {
        return true;
    }
    drop(queue);
    super::note(st, sink, &t.id, &format!("This cloud launch failed before anything was sent ({e:#}). It tries again in {} min.", (wait + 59_999) / 60_000));
    super::worker::emit(sink, &t.id, "status", serde_json::json!({"status":"queued","generation":t.generation,"project_id":t.project_id}));
    super::status_changed(st, &t.id, "starting", "queued");
    super::queue::recheck_after(st.clone(), sink.clone(), wait as u64 + 50);
    true
}

/// Why this account can't take a new Codex cloud task now (a cooldown after a refusal, or its
/// running-task limit), or None when it can.
pub fn account_hold(st: &AppState, account: &str) -> Option<String> {
    let until = book(st).accounts.get(account).map_or(0, |a| a.until);
    let now = now_ms();
    if until > now {
        let mins = ((until - now) + 59_999) / 60_000;
        return Some(format!("Codex refused a new cloud task on this account; waiting {mins} min before starting more"));
    }
    let (running, limit) = (running(st, account), limit(st, account));
    (running >= limit).then(|| format!("{running} Codex cloud tasks are running on this account (limit {limit})"))
}

/// Codex refused a new task on this account while `running` others ran. Returns the wait before
/// the next try.
pub fn refused(st: &AppState, account: &str, running: usize) -> i64 {
    let now = now_ms();
    let mut guard = book(st);
    let b = &mut *guard;
    let a = b.accounts.entry(account.to_string()).or_default();
    // Launches refused in one burst (started before this cooldown) count as one strike.
    if a.until <= now {
        a.strikes += 1;
    }
    let wait = backoff(a.strikes.max(1));
    #[cfg(test)]
    let wait = b.fixed.unwrap_or(wait);
    a.until = a.until.max(now + wait);
    // A refusal with nothing else running says nothing about concurrency (sign-in, an outage).
    if running > 0 {
        let lower = a.learned.filter(|(_, at)| now - at < LEARNED_MS).map_or(running, |(n, _)| n.min(running));
        a.learned = Some((lower, now));
    }
    wait
}

/// From now on every refusal waits this long. None: the usual backoff, and running cooldowns end.
#[cfg(test)]
pub fn set_cooldown(st: &AppState, wait: Option<i64>) {
    let mut b = book(st);
    b.fixed = wait;
    if wait.is_none() {
        b.accounts.values_mut().for_each(|a| a.until = 0);
    }
}

/// Codex accepted a new task on this account: the cooldown ends, and a learned limit below what
/// runs now rises to it.
pub fn accepted(st: &AppState, account: &str) {
    let running = running(st, account);
    let mut b = book(st);
    let Some(a) = b.accounts.get_mut(account) else { return };
    a.strikes = 0;
    a.until = 0;
    if let Some((n, at)) = a.learned {
        if running > n {
            a.learned = Some((running, at));
        }
    }
}

/// True when the worker's error says that Codex refused to create its task. A launch that ended
/// without a task ID for any other reason (including every one older builds failed with
/// "No cloud task ID received") may exist in Codex, so it is never retried by itself.
pub fn never_created(error: Option<&str>) -> bool {
    error.is_some_and(|e| e.starts_with(REFUSED))
}

/// What the Codex CLI wrote on stderr names a capacity or rate limit, the only refusal that
/// waiting fixes. Sign-in, environment, model and usage errors don't match.
pub fn capacity_refusal(stderr: &str) -> bool {
    let e = stderr.to_ascii_lowercase();
    // A crash or a lost connection may come after Codex accepted the task: never a refusal.
    const UNCERTAIN: [&str; 14] = ["usage limit", "unauthorized", "log in", "login", "panicked", "panic", "error sending request",
        "connection", "reset", "timed out", "timeout", "broken pipe", "eof", "stream"];
    if UNCERTAIN.iter().any(|p| e.contains(p)) {
        return false;
    }
    const CAPACITY: [&str; 6] = ["too many concurrent", "concurrent task limit", "concurrent tasks limit", "rate limit", "rate-limited", "too many requests"];
    if CAPACITY.iter().any(|p| e.contains(p)) {
        return true;
    }
    // An HTTP 429 named as a status, never just the digits somewhere in an id or a path.
    let words: Vec<&str> = e.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    words.windows(2).any(|w| matches!(w[0], "http" | "status" | "code") && w[1] == "429")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_capacity_errors_count_as_refusals() {
        assert!(capacity_refusal("Error: too many concurrent cloud tasks (limit 30)"));
        assert!(capacity_refusal("HTTP 429: rate limit exceeded"));
        assert!(capacity_refusal("Error: request failed with status 429"));
        assert!(capacity_refusal("Error: too many concurrent tasks"));
        for other in ["Error: not logged in", "invalid --env", "unknown model", "Usage limit reached", "", "panicked at main.rs",
            "panicked at /src/lib.rs:429:17", "request 7f3a4290 failed: internal error", "req_4f429abc failed",
            "thread 'main' panicked: concurrent map access", "error sending request: connection reset; try again later",
            "rate limit: stream disconnected"] {
            assert!(!capacity_refusal(other), "{other}");
        }
    }

    #[test]
    fn backoff_doubles_up_to_half_an_hour() {
        assert_eq!(backoff(1), BACKOFF_MS);
        assert_eq!(backoff(2), 2 * BACKOFF_MS);
        assert_eq!(backoff(3), 4 * BACKOFF_MS);
        assert!(backoff(40) <= MAX_BACKOFF_MS);
    }

    #[test]
    fn refused_and_legacy_launches_are_recognized() {
        assert!(never_created(Some("Codex did not accept the cloud task: limit")));
        assert!(!never_created(Some("No cloud task ID received. Verify the task in Codex before creating another worker.")), "may exist in Codex");
        assert!(!never_created(Some("Routing blocked: no route")));
        assert!(!never_created(None));
    }
}
