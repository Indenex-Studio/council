//! Going on as soon as a lost connection is back.
//!
//! A turn that loses its connection ends "failed" ([`cut_off`]), and so does the next one while the
//! connection is still away. While such a coordinator, local worker or local review waits, or a cloud
//! launch waits for GitHub, Council looks every few seconds whether it can connect to anything, and
//! continues them all the moment it can again (`watch`). Nothing is asked and nothing is sent, so a
//! look costs next to nothing.
//!
//! The look can be wrong: behind a proxy a direct connection never works, and a service can be down
//! while the network is fine. So it only decides how soon a waiting turn is tried again ([`due`]),
//! never whether.
use super::{autopilot, coordinator, heartbeat, queue, Sink};
use crate::state::AppState;
use crate::store::{now_ms, Thread};
use std::sync::Arc;
use std::time::Duration;

const LOOK_EVERY: Duration = Duration::from_secs(5);
const LOOK_FOR: Duration = Duration::from_secs(3);
/// Any one of them answering means that the network works.
const PLACES: [&str; 3] = ["api.anthropic.com:443", "api.openai.com:443", "github.com:443"];
/// A look older than this says nothing any more.
const FRESH_MS: i64 = 30_000;
/// First wait before another try. Doubles per try, capped at [`MAX_RETRY_MS`].
const RETRY_MS: i64 = 30_000;
const MAX_RETRY_MS: i64 = 10 * 60_000;
/// An older failure isn't picked up any more: the user has moved on.
pub(super) const CUT_OFF_MS: i64 = 24 * 60 * 60_000;

/// What the looks have shown.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Link {
    /// The newest look: when, and whether anything answered.
    last: Option<(i64, bool)>,
    /// A look worked before, so one that doesn't means something.
    worked: bool,
    /// When the connection was last seen to come back.
    back_at: i64,
}

impl Link {
    /// Record a look. True when the connection has just come back.
    pub(crate) fn saw(&mut self, up: bool, now: i64) -> bool {
        let back = up && self.last.is_some_and(|(_, up)| !up);
        if back {
            self.back_at = now;
        }
        self.last = Some((now, up));
        self.worked |= up;
        back
    }

    pub(crate) fn away(&self, now: i64) -> bool {
        self.worked && self.last.is_some_and(|(at, up)| !up && now - at < FRESH_MS)
    }
}

pub(crate) fn link(st: &AppState) -> Link {
    *st.link.lock().unwrap_or_else(|p| p.into_inner())
}

/// The wait after the `n`th try in a row.
pub(super) fn backoff(n: u32) -> i64 {
    RETRY_MS.saturating_mul(1 << n.saturating_sub(1).min(10)).min(MAX_RETRY_MS)
}

/// Whether a turn that was cut off at `failed_at` may be tried again, after `tries` in a row, the
/// last one at `tried_at`: at once when the connection came back since, else at growing distances.
/// While it is known to be away, only now and then, in case that is wrong.
pub(super) fn due(link: &Link, failed_at: i64, tried_at: Option<i64>, tries: u32, now: i64) -> bool {
    if link.away(now) {
        return now >= tried_at.unwrap_or(0).max(failed_at) + MAX_RETRY_MS;
    }
    tried_at.is_none_or(|at| link.back_at > at || now >= at + backoff(tries))
}

/// When this thread's last turn failed on a lost connection, if it did and nobody has written to it since.
/// A worker that Council took on in time stays due, however long the connection is away.
pub(crate) fn cut_off(st: &AppState, t: &Thread) -> Option<i64> {
    due_since(st, t, last(st, t).ok()?)
}

/// As [`cut_off`], for what [`last`] read.
pub(super) fn due_since(st: &AppState, t: &Thread, last: Last) -> Option<i64> {
    let Last::Lost(id, at) = last else { return None };
    (now_ms() - at < CUT_OFF_MS || autopilot::completed_at(st, &t.id, "", &taken_on(&id)).is_some()).then_some(at)
}

/// The step that records that Council continues this worker after this failure.
pub(super) fn taken_on(error: &str) -> String {
    format!("drop:{error}")
}

/// The error a failed thread's last turn ended on, and when, if that is a lost connection.
pub(super) fn lost(st: &AppState, t: &Thread) -> Option<(String, i64)> {
    match last(st, t).ok()? {
        Last::Lost(id, at) => Some((id, at)),
        _ => None,
    }
}

/// How long a message may take to reach a thread. Starting its process again is part of that.
const UNDER_WAY_MS: i64 = 5 * 60_000;

/// What a failed thread's timeline ends on.
#[derive(Debug, PartialEq)]
pub(super) enum Last {
    /// A message sent since it failed: it is about to go on, so its old failure is nobody's concern any more.
    Message,
    /// The error of a lost connection, and when it came. A message of Council's own that never reached
    /// the thread (an exit cut it off) doesn't hide it.
    Lost(String, i64),
    Other,
}

/// One read answers both, at one moment. A message is saved, refused or too old at any time, and between
/// two reads it can hide the drop from the first and be gone for the second: a drop that passes for a crash.
///
/// A process can also end by itself after the drop, just as a message is handed to it. Its end then writes
/// the status later than the message, and may leave an error of its own. While the turn said nothing in
/// between, the drop is still what cut the thread off.
pub(super) fn last(st: &AppState, t: &Thread) -> rusqlite::Result<Last> {
    if t.status != "failed" {
        return Ok(Last::Other);
    }
    let (failed_at, sent_after) = (t.updated_at.unwrap_or(i64::MAX), now_ms() - UNDER_WAY_MS);
    let c = st.store.conn();
    let mut q = c.prepare("SELECT id,kind,text,created_at,coalesce(label,'')='Council',coalesce(status,'') FROM thread_items
        WHERE thread_id=?1 AND kind<>'system' AND coalesce(status,'')<>'failed' ORDER BY rowid DESC")?;
    let mut rows = q.query([&t.id])?;
    // The process ended after what is read next. A message was saved before the status was.
    let (mut ended, mut handed_over) = (false, false);
    while let Some(r) = rows.next()? {
        let (kind, at, council): (String, i64, bool) = (r.get(1)?, r.get(3)?, r.get(4)?);
        if kind == "user" {
            // One that was handed over before the process ended went down with it.
            let under_way = at >= sent_after && !(ended && r.get::<_, String>(5)? == "sent");
            if under_way && at >= failed_at {
                return Ok(Last::Message);
            }
            if !under_way && !council {
                return Ok(Last::Other);
            }
            handed_over |= under_way;
            continue;
        }
        if kind != "error" {
            return Ok(Last::Other);
        }
        if crate::backends::connection_lost(&r.get::<_, String>(2)?) {
            return Ok(if handed_over { Last::Message } else { Last::Lost(r.get(0)?, at) });
        }
        // What the turn itself failed on has the worker's name.
        if !council {
            return Ok(Last::Other);
        }
        ended = true;
    }
    Ok(Last::Other)
}

/// Whether a message was sent to this failed thread since it failed.
pub(super) fn message_under_way(st: &AppState, t: &Thread) -> bool {
    matches!(last(st, t), Ok(Last::Message))
}

/// The threads that wait for the connection.
fn waiting(st: &AppState) -> Vec<Thread> {
    let ids: Vec<String> = {
        let c = st.store.conn();
        let _ = autopilot::init(&c);
        let Ok(mut q) = c.prepare("SELECT id FROM threads WHERE status='failed' AND cloud=0 AND kind IN ('coordinator','worker') AND (updated_at>?1
            OR EXISTS(SELECT 1 FROM autopilot_actions a WHERE a.thread_id=threads.id AND a.action LIKE 'drop:%'))") else { return vec![] };
        q.query_map([now_ms() - CUT_OFF_MS], |r| r.get(0)).map(|r| r.flatten().collect()).unwrap_or_default()
    };
    ids.iter().filter_map(|id| st.store.thread(id).ok())
        .filter(|t| if t.kind == "coordinator" { cut_off(st, t).is_some() } else { autopilot::reconnects(st, t) })
        .collect()
}

async fn look() -> bool {
    let tries = PLACES.map(|p| Box::pin(async move {
        match tokio::time::timeout(LOOK_FOR, tokio::net::TcpStream::connect(p)).await {
            Ok(Ok(_)) => Ok(()),
            _ => Err(()),
        }
    }));
    futures_util::future::select_ok(tries).await.is_ok()
}

pub fn watch(st: Arc<AppState>) {
    tokio::spawn(async move {
        // What works normally, so that a later failure means something.
        let up = look().await;
        st.link.lock().unwrap_or_else(|p| p.into_inner()).saw(up, now_ms());
        loop {
            tokio::time::sleep(LOOK_EVERY).await;
            if waiting(&st).is_empty() && !super::cloud_capacity::waits(&st) {
                continue;
            }
            let up = look().await;
            seen(&st, &st.sink(), up).await;
        }
    });
}

/// Record a look, and continue everything that waits when the connection has just come back.
pub(super) async fn seen(st: &Arc<AppState>, sink: &Sink, up: bool) {
    let back = st.link.lock().unwrap_or_else(|p| p.into_inner()).saw(up, now_ms());
    if !back {
        return;
    }
    let waiting = waiting(st);
    eprintln!("council: the connection is back; {} threads were waiting for it", waiting.len());
    for t in waiting {
        if t.kind == "coordinator" {
            let (st, sink) = (st.clone(), sink.clone());
            // Side by side: starting one can take a while.
            tokio::spawn(async move { heartbeat::wake(&st, &sink, t).await });
        } else {
            autopilot::spawn_advance(st.clone(), sink.clone(), t.id);
        }
    }
    if super::cloud_capacity::stop_waiting(st) {
        queue::recheck_after(st.clone(), sink.clone(), 0);
    }
}

/// Told in place of the lost message: the session has that already, and all the turn did.
pub(super) const GO_ON: &str = "A lost connection cut off your last turn. Continue where you left off. Everything you already did in that turn stands, so don't do it again. A command or tool call whose result you never saw may have gone through: check (`git status`, for example) before you repeat it.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_is_tried_at_once_when_the_connection_is_back() {
        const MIN: i64 = 60_000;
        let mut l = Link::default();
        assert!(due(&l, 0, None, 0, 0), "the first try doesn't wait");
        assert!(!due(&l, 0, Some(MIN), 5, 2 * MIN));
        // A look that never worked proves nothing (a proxy): the usual distances hold.
        assert!(!l.saw(false, 2 * MIN));
        assert!(!l.away(2 * MIN) && due(&l, 0, Some(MIN), 1, 2 * MIN));
        // Back: at once, but once.
        assert!(l.saw(true, 3 * MIN));
        assert!(due(&l, 0, Some(2 * MIN), 5, 3 * MIN));
        assert!(!due(&l, 0, Some(3 * MIN), 5, 3 * MIN + 1));
        assert!(!l.saw(true, 4 * MIN), "it didn't come back, it stayed");
        // Known to be away: only every ten minutes.
        assert!(!l.saw(false, 5 * MIN));
        assert!(!due(&l, 5 * MIN, None, 0, 5 * MIN));
        l.saw(false, 15 * MIN);
        assert!(due(&l, 5 * MIN, None, 0, 15 * MIN) && !due(&l, 5 * MIN, Some(6 * MIN), 1, 15 * MIN));
        // Nobody has looked for a while.
        assert!(!l.away(16 * MIN));
    }
}
