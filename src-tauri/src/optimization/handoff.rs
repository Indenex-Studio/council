//! Coordinator handoff proposals. Pure, bounded and independent of Tauri.
//!
//! Integration contract for Studio c3c98b56 and T208
//!
//! * Capture the queue owner, project and task at the write site, and the
//!   target worker's Thread and Ctx::stream_turn. Use the registered generation
//!   and account (worker::run_sink), even on failure. Only worker threads
//!   qualify. Several turns can share a generation. Never reconstruct this
//!   identity from a delayed StatusChange, assistant text or thread number.
//! * In projects/worker.rs use Ctx::apply's BackendEvent::TurnDone before
//!   interrupting is cleared, after a successful generation-guarded write.
//!   CloudTurn::Done and the parsed completion represent the same turn.
//!   Capture failed/usage_limit in Ctx::set_status and finish. Also capture
//!   projects::start_thread's set_thread_kind_status_queued, finish_cloud_launch
//!   and coordinator::start_queued's failure. Some bypass status_changed.
//!   Use projects::mark_done's successful Store::mark_worker_done for "done".
//!   Only that observation suggests rechecking dependents in the T208 planner.
//! * worker::report_branch supplies system Item.data.branch_head. Claude web
//!   delivery from claude_cloud::delivery can be a checkpoint. Recheck
//!   Store::check_worker_target, check_branch_owner, cloud session where
//!   applicable and projects::current_head independently before setting
//!   Task.key.sha. A receipt, PR URL or monitor state cannot supply a SHA.
//! * Project the TARGET of mcp::tools::call("record_review") and the latest
//!   review Item, including publication::invalidate updates. Keep review_gate,
//!   independent reviewer, signoff and publication checks in Council.
//! * work_queue.rs owns the durable claim. Append compact observations with
//!   the source mutation, deduplicated by source identity, with a dense
//!   increasing sequence per Scope. Item timestamps, raw per-thread events,
//!   pending_notes and status_tx cannot serve as this journal. Include a
//!   Reconcile observation when a task loses its next action, its verified
//!   head changes, or a worker becomes unavailable. On startup also check
//!   pending rows in bounded pages with inspect, including preflight requests
//!   rejected by cloud::check_profile before a Thread exists.
//! * On commit notification, startup, coordinator idle or explicit refresh,
//!   read a page after the saved cursor and its high water mark together.
//!   Atomically compare the old cursor and task versions, persist proposals
//!   keyed by (scope, sequence) and save the returned cursor including wake
//!   debt. On conflict discard the page and reread. Revalidate owner, worker,
//!   version and verified SHA again at claim. Never act on a stale proposal.
//!   Signal only after commit. At restart/idle recover pending() even with no
//!   new rows. Acknowledge only after durable consumption, never on send.
//!   No calls here to coordinator::wake (can spawn), a planner or a timer.

/// Maximum observations, lookups and proposals per call. No history or free
/// text is copied into the queue. Identity fields are bounded individually.
pub const PAGE_SIZE: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope<'a> {
    pub project_id: &'a str,
    /// Stable queue owner, independent of the coordinator's running process.
    pub owner_id: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Worker<'a> {
    pub thread_id: &'a str,
    pub account_id: &'a str,
    /// Zero is valid for queued workers and Claude web reservations.
    pub generation: i64,
    pub turn_id: Option<&'a str>,
    pub branch: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key<'a> {
    pub scope: Scope<'a>,
    pub task_id: &'a str,
    /// Absent only for a queue request with no assigned worker.
    pub worker: Option<Worker<'a>>,
    /// Full output commit when known. None never matches a known revision.
    pub sha: Option<&'a str>,
}

fn token(s: &str) -> bool {
    (1..=256).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic())
}

fn sha(s: &str) -> bool {
    s.len() == 40
        && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && s.bytes().any(|b| b != b'0')
}

impl Scope<'_> {
    fn valid(self) -> bool {
        token(self.project_id) && token(self.owner_id)
    }
}

impl Key<'_> {
    fn valid(self) -> bool {
        self.scope.valid()
            && token(self.task_id)
            && self.worker.map_or(true, |w| {
                token(w.thread_id)
                    && token(w.account_id)
                    && w.generation >= 0
                    && w.turn_id.map_or(true, token)
                    && w.branch.map_or(true, token)
            })
            && self.sha.map_or(true, |s| {
                sha(s) && self.worker.and_then(|w| w.branch).is_some()
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work<'a> {
    Closed,
    /// The queue confirms a live claim. Another task's claim never counts.
    Active,
    /// Only a live, task-linked action for this step qualifies. Exclude
    /// expired claims, generic project reminders and in-memory notes.
    Pending {
        next_action: Option<Key<'a>>,
    },
}

/// Current authoritative queue projection. Version changes on every relevant
/// change, including review invalidation, branch movement and cancellation.
#[derive(Clone, Copy, Debug)]
pub struct Task<'a> {
    pub key: Key<'a>,
    pub version: u64,
    pub work: Work<'a>,
    pub status: &'a str,
    pub cloud: bool,
    pub profile: &'a str,
    pub available: bool,
    /// Latest target review's (item.id, current status), including updates.
    pub latest_review: Option<(&'a str, &'a str)>,
}

#[derive(Clone, Copy, Debug)]
pub enum Signal<'a> {
    Status(&'a str),
    TurnDone {
        ok: bool,
        interrupting: bool,
    },
    /// Set the event key's SHA from data.branch_head.
    BranchHead,
    /// Set the event key's SHA from data.commit, thread from item.thread_id.
    Review {
        item_id: &'a str,
        status: &'a str,
        passed: bool,
        invalidated: bool,
        expected_sha: &'a str,
        branch: &'a str,
        by_thread: &'a str,
    },
    Reconcile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    CloudReadOnly,
    UnsupportedProfile,
    Unavailable,
    UsageLimit,
    NeedsUser,
    Stopped,
}

/// Facts requiring coordinator attention. None grants execution, a retry,
/// a profile or account switch, a passing gate or completion of the task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transition {
    TurnFinished,
    RecheckDependents,
    Failed,
    Queued,
    CheckOutput,
    ReconcileStatus,
    ReviewPassed,
    ReviewFailed,
    ReviewStale,
    MissingFollowUp,
    Blocked(Block),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Proposal<'a> {
    pub key: Key<'a>,
    pub expected_version: u64,
    pub transition: Transition,
    pub missing_next_action: bool,
}

fn status_change(status: &str) -> Option<Transition> {
    use Transition::*;
    Some(match status {
        "queued" => Queued,
        "failed" => Failed,
        "usage_limit" => Blocked(Block::UsageLimit),
        "waiting_for_you" => Blocked(Block::NeedsUser),
        "stopped" => Blocked(Block::Stopped),
        // Startup, reconnect and interrupted turns can all become idle.
        _ => return None,
    })
}

impl<'a> Task<'a> {
    fn block(self) -> Option<Block> {
        match self.profile {
            "read_only" if self.cloud => Some(Block::CloudReadOnly),
            "read_only" | "edit_in_worktree" | "edit_and_push" => {
                (!self.available || self.key.worker.is_none()).then_some(Block::Unavailable)
            }
            _ => Some(Block::UnsupportedProfile),
        }
    }

    fn missing_next_action(self) -> bool {
        matches!(self.work, Work::Pending { next_action } if next_action != Some(self.key))
    }

    fn output(self) -> Option<Transition> {
        self.key.sha?;
        Some(match self.status {
            "idle" | "done" => Transition::CheckOutput,
            // A push during a run or after a failed/lost monitor may be a
            // checkpoint. Never overwrite the worker's status from it.
            _ => Transition::ReconcileStatus,
        })
    }

    fn translate(self, signal: Signal<'_>) -> Option<Transition> {
        use Transition::*;
        if let Some(reason) = self.block() {
            return Some(Blocked(reason));
        }
        let worker = self.key.worker?;
        match signal {
            Signal::Status(s) if s == self.status => status_change(s),
            Signal::TurnDone {
                ok,
                interrupting: false,
            } if worker.turn_id.is_some() => match (ok, self.status) {
                (true, "idle") => Some(TurnFinished),
                (false, "failed" | "usage_limit") => status_change(self.status),
                _ => None,
            },
            Signal::BranchHead => self.output(),
            Signal::Review {
                item_id,
                status,
                passed,
                invalidated,
                expected_sha,
                branch,
                by_thread,
            } if token(item_id)
                && Some((item_id, status)) == self.latest_review
                && token(by_thread)
                && by_thread != worker.thread_id
                && Some(branch) == worker.branch
                && Some(expected_sha) == self.key.sha =>
            {
                match (status, passed, invalidated) {
                    ("stale", _, _) | (_, _, true) => Some(ReviewStale),
                    ("passed", true, false) => Some(ReviewPassed),
                    ("failed", false, false) => Some(ReviewFailed),
                    _ => None,
                }
            }
            Signal::Reconcile if self.missing_next_action() => Some(
                self.output()
                    .or_else(|| status_change(self.status))
                    .unwrap_or(MissingFollowUp),
            ),
            Signal::Reconcile if self.status != "idle" && self.status != "done" => self.output(),
            _ => None,
        }
    }
}

/// Also usable with Signal::Reconcile for a pending row with no notification.
/// The host may journal a finding once per task version for normal delivery.
pub fn inspect<'a>(task: Task<'a>, observed: Key<'_>, signal: Signal<'_>) -> Option<Proposal<'a>> {
    if !task.key.valid() || task.key != observed {
        return None;
    }
    // A closed parent can still release dependents. Never reopen the parent.
    let transition = if matches!(signal, Signal::Status("done"))
        && task.status == "done"
        && observed.worker.is_some()
    {
        Transition::RecheckDependents
    } else if task.work == Work::Closed {
        return None;
    } else {
        task.translate(signal)?
    };
    Some(Proposal {
        key: task.key,
        expected_version: task.version,
        transition,
        missing_next_action: task.missing_next_action(),
    })
}

#[derive(Clone, Copy, Debug)]
pub struct Event<'a> {
    pub sequence: u64,
    pub key: Key<'a>,
    pub signal: Signal<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wake<'a> {
    pub scope: Scope<'a>,
    pub through: u64,
}

/// Restore all three fields from the same durable row. Start at (0, None).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor<'a> {
    pub scope: Scope<'a>,
    pub through: u64,
    pub wake_through: Option<u64>,
}

impl<'a> Cursor<'a> {
    pub fn pending(self) -> Option<Wake<'a>> {
        Some(Wake {
            scope: self.scope,
            through: self.wake_through?,
        })
    }

    /// Compare and clear in the queue transaction. An older coordinator read
    /// must not clear arrivals during consumption. On false, reread pending().
    pub fn acknowledge(&mut self, consumed: Wake<'_>) -> bool {
        if self.pending() != Some(consumed) {
            return false;
        }
        self.wake_through = None;
        true
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Page<'a> {
    pub cursor: Cursor<'a>,
    pub proposals: Vec<(u64, Proposal<'a>)>,
    /// A single edge for the whole burst, even across pages. Receiver reads
    /// the latest pending() before consuming. Lost edges leave that debt intact.
    pub notify: bool,
    pub more: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidCursor,
    InvalidKey,
    WrongScope,
    Gap,
    Lookup,
}

/// One bounded step. Supply the ordered journal after cursor.through (a
/// previously consumed prefix is harmless). Never use a notification's
/// sequence as the cursor. None from lookup means a confirmed tombstone.
/// Return Err(Lookup) for missing reads, including unavailable snapshots.
/// A gap requires the missing rows or an authoritative queue resnapshot.
/// Errors return no partial page, leaving the committed cursor untouched.
pub fn catch_up<'a>(
    cursor: Cursor<'a>,
    high_water: u64,
    events: &[Event<'_>],
    mut lookup: impl FnMut(&str) -> Result<Option<Task<'a>>, Error>,
) -> Result<Page<'a>, Error> {
    if !cursor.scope.valid()
        || cursor.through > high_water
        || cursor
            .wake_through
            .is_some_and(|w| w == 0 || w > cursor.through)
    {
        return Err(Error::InvalidCursor);
    }
    let mut next = cursor;
    let mut proposals = Vec::new();
    for event in events.iter().take(PAGE_SIZE) {
        if event.key.scope != cursor.scope {
            return Err(Error::WrongScope);
        }
        if event.sequence <= cursor.through {
            continue;
        }
        if next.through.checked_add(1) != Some(event.sequence) || event.sequence > high_water {
            return Err(Error::Gap);
        }
        if !event.key.valid() {
            return Err(Error::InvalidKey);
        }
        if let Some(task) = lookup(event.key.task_id)? {
            if task.key.scope != cursor.scope || task.key.task_id != event.key.task_id {
                return Err(Error::WrongScope);
            }
            if !task.key.valid() {
                return Err(Error::InvalidKey);
            }
            if let Some(proposal) = inspect(task, event.key, event.signal) {
                proposals.push((event.sequence, proposal));
                next.wake_through = Some(event.sequence);
            }
        }
        // Superseded observations and confirmed deletions are covered too.
        next.through = event.sequence;
    }
    if next.through == cursor.through && next.through < high_water {
        return Err(Error::Gap);
    }
    Ok(Page {
        cursor: next,
        notify: cursor.wake_through.is_none() && !proposals.is_empty(),
        proposals,
        more: next.through < high_water,
    })
}
