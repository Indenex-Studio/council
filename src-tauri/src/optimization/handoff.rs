//! Coordinator handoff proposals. Pure, bounded and independent of Tauri.
//!
//! # Output contract for T222 and the integration owner
//!
//! `inspect` returns one optional `Proposal`. `catch_up` returns a `Page` with
//! at most 32 `(event_sequence, Proposal)` pairs, in source order. Persist
//! each pair once under `(project_id, owner_id, event_sequence)`. Values
//! borrow the host snapshot. Copy the fields before releasing that snapshot.
//!
//! | Proposal field | Source and meaning |
//! | --- | --- |
//! | `key.scope.project_id`, `key.task_id` | Saved T222 `Attempt.project`, `Attempt.id` |
//! | `key.scope.owner_id` | `Entry.task.owner` checked against the project's current owner registry |
//! | `key.attempt_generation`, `key.input_revision` | Saved `Attempt.generation`, `Attempt.input_revision` from `Entry::attempt()` |
//! | `key.worker` | Target `Thread.id`, `account_id`, `generation`, `branch` and `Ctx::stream_turn` as `turn_id` when present |
//! | `key.sha` | Independently verified full output commit, or `None` when unknown |
//! | `expected_version` | Host `Task.version` for compare-and-set, separate from both generations and FIFO position |
//! | `transition` | Proposed handling below. T222 retains all claim authority |
//! | `missing_next_action` | Independent flag on any proposal. Request a current task-linked next step from the named owner |
//!
//! ## Host event hooks (Studio c3c98b56, T208 c81fa71)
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
//!   T208 also writes queued and failed cloud state in Store::queue_cloud_launch
//!   and Store::fail_cloud_start. Capture the committed reservation there.
//!   Use projects::mark_done's successful Store::mark_worker_done for "done".
//!   T226 (3d82f87a) moves queued start failures to queue::start_local
//!   and Store::fail_local_start.
//! * worker::report_branch supplies system Item.data.branch_head. Claude web
//!   delivery from claude_cloud::delivery can be a checkpoint. Recheck
//!   Store::check_worker_target, check_branch_owner, cloud session where
//!   applicable and projects::current_head independently before setting
//!   Task.key.sha. A receipt, PR URL or monitor state cannot supply a SHA.
//! * Project the TARGET of mcp::tools::call("record_review") and the latest
//!   review Item. On publication::invalidate journal the stale item and a
//!   Reconcile for the current target. Keep review_gate, independent
//!   reviewer, signoff and publication checks in Council.
//!
//! ## Integration owner and T222 (7d1b4956)
//!
//! Save the original attempt and owner at reservation. Project `Phase::Done`
//! as `Work::Closed`. For `Phase::Queued` use `Work::pending` with the current
//! action. A requeue retains its generation and may have no assigned worker.
//! Keep the worker identity on loss of contact. Only supply verified completion
//! for `Running`, `Uncertain`, `LaunchUnknown` or `WorkerMissing` with independent
//! evidence for this exact attempt, worker, current input and output.
//!
//! | Transition | Host action |
//! | --- | --- |
//! | `RecordCompletion` | Revalidate and call `work_queue::record_completion` with the saved attempt and fresh **input** revision. Never pass the output SHA as input |
//! | `RecheckDependents`, `Queued` | Request fresh `work_queue::inspect`. Leave `claim_next` and `begin_launch` to T222 |
//! | `TurnFinished`, `CheckOutput`, `ReconcileStatus` | Check delivery and current status. A finished turn or a push alone cannot release dependents |
//! | `ReviewPassed`, `ReviewFailed`, `ReviewStale` | Recheck the latest target verdict and existing gates. No publication authority |
//! | `Failed`, `Blocked(Unavailable)` | Preserve the reservation. Only use `reconcile` with `WorkerDied` or `Missing` after independent host confirmation |
//! | Other `Blocked` reasons | Surface the reason. Preserve profile, account and placement. Never retry or raise authority |
//! | `MissingFollowUp` | Request a next action from the owner. No implied dispatch |
//!
//! Only `Change::Applied` on completion signals the scheduler. `Unchanged`
//! and `Stale` are quiet. For `Stalled { owner, action }` surface the remedy
//! once to that owner. On recovery repeat queue inspection even if a signal
//! was lost. T222 owns its transactions. Consume persisted proposals after
//! committing the host page, rechecking the original key and version first.
//!
//! ## Host journal and coordinator wakeups
//!
//! * The host must supply a change journal and cursor. T222 seq is mutable
//!   FIFO order and cannot track updates. Append compact observations with
//!   the source mutation, deduplicated by source identity, with a dense
//!   increasing sequence per Scope. Item timestamps, raw per-thread events,
//!   pending_notes and status_tx cannot serve as this journal. Include a
//!   Reconcile observation when a task loses its next action, its verified
//!   head changes, or a worker becomes unavailable. On startup also check
//!   a stable snapshot of work_queue::entries in pages of PAGE_SIZE with
//!   inspect(task, task.key, Signal::Reconcile), plus preflight requests
//!   rejected by cloud::check_profile before a Thread exists.
//! * On commit notification, startup, coordinator idle or explicit refresh,
//!   read a page after the saved cursor and its high water mark together.
//!   Atomically compare the old cursor and task versions, persist proposals
//!   keyed by (scope, sequence) and save the returned cursor and pending
//!   wake together. On conflict discard the page and reread. Revalidate the
//!   owner, worker, version, input and verified SHA at claim. After any await
//!   rerun the host checks. A proposal never caches a positive gate decision.
//!   Signal only after commit. At restart/idle recover pending() even with no
//!   new rows. Acknowledge only after durable consumption, never on send.
//!   No calls here to coordinator::wake (can spawn), a planner or a timer.

/// Maximum observations, lookups and proposals per call. No history or free
/// text is copied into the queue. IDs are limited to 256 bytes. Work::pending
/// checks up to 4 KiB of action text.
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
    /// T222 Attempt.generation, independent of Thread.generation.
    pub attempt_generation: i64,
    /// Immutable T222 input, a Git object ID or a 64-digit content digest.
    pub input_revision: &'a str,
    /// Absent for a request before assignment. Preserve the recorded worker
    /// key if it disappears and mark the assignment unavailable.
    pub worker: Option<Worker<'a>>,
    /// Full output commit when known. None never matches a known revision.
    pub sha: Option<&'a str>,
}

// Match T222's canonical keys without trimming or normalizing identities.
fn canonical(s: &str, limit: usize) -> bool {
    (1..=limit).contains(&s.len()) && s.trim() == s && !s.chars().any(char::is_control)
}

fn token(s: &str) -> bool {
    (1..=256).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic())
}

fn revision(s: &str) -> bool {
    matches!(s.len(), 40 | 64)
        && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && s.bytes().any(|b| b != b'0')
}

impl Scope<'_> {
    fn valid(self) -> bool {
        canonical(self.project_id, 256) && canonical(self.owner_id, 256)
    }
}

impl Key<'_> {
    fn valid(self) -> bool {
        self.scope.valid()
            && canonical(self.task_id, 256)
            && self.attempt_generation >= 0
            && revision(self.input_revision)
            && self.worker.map_or(true, |w| {
                token(w.thread_id)
                    && token(w.account_id)
                    && w.generation >= 0
                    && w.turn_id.map_or(true, token)
                    && w.branch.map_or(true, token)
            })
            && self.sha.map_or(true, |s| {
                s.len() == 40 && revision(s) && self.worker.and_then(|w| w.branch).is_some()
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
        next_action: Option<&'a Key<'a>>,
    },
}

impl<'a> Work<'a> {
    /// Check T222 next_action or a subsequent step without retaining the text.
    /// An initial objective does not cover a later review or delivery step.
    pub fn pending(key: &'a Key<'a>, action: &str) -> Self {
        let valid = canonical(action, 4096);
        Self::Pending {
            next_action: valid.then_some(key),
        }
    }
}

/// Current authoritative queue projection. Version changes on every relevant
/// change, including review invalidation, branch movement and cancellation.
#[derive(Clone, Copy, Debug)]
pub struct Task<'a> {
    pub key: Key<'a>,
    pub version: u64,
    pub work: Work<'a>,
    /// Current Thread.status, independent of the last observed event.
    pub status: &'a str,
    pub cloud: bool,
    pub profile: &'a str,
    /// False for a missing or unusable assignment, including an unavailable
    /// cloud monitor. A normally finished process need not still be running.
    /// A queued task may be waiting for its first or a subsequent assignment.
    pub available: bool,
    /// Independent host confirmation for the original attempt, current input
    /// and verified result. No worker event or reviewer can supply this.
    pub verified_completion: Option<&'a Key<'a>>,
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
    RecordCompletion,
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
                // T222 advances generation when reserving, never on requeue.
                let unassigned =
                    self.status == "queued" && matches!(self.work, Work::Pending { .. });
                (!self.available || (self.key.worker.is_none() && !unassigned))
                    .then_some(Block::Unavailable)
            }
            _ => Some(Block::UnsupportedProfile),
        }
    }

    fn missing_next_action(self) -> bool {
        matches!(self.work, Work::Pending { next_action } if next_action != Some(&self.key))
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
        let Some(worker) = self.key.worker else {
            return match signal {
                Signal::Status("queued") => Some(Queued),
                Signal::Reconcile if self.missing_next_action() => Some(MissingFollowUp),
                _ => None,
            };
        };
        match signal {
            Signal::Status("done") | Signal::Reconcile if self.status == "done" => {
                if self.work == Work::Closed {
                    return Some(RecheckDependents);
                }
                match self.latest_review {
                    Some((_, "failed")) => Some(ReviewFailed),
                    Some((_, "stale")) => Some(ReviewStale),
                    None | Some((_, "passed"))
                        if self.key.attempt_generation > 0
                            && self.key.sha.is_some()
                            && self.verified_completion == Some(&self.key) =>
                    {
                        Some(RecordCompletion)
                    }
                    _ => Some(CheckOutput),
                }
            }
            Signal::Status(s) if token(s) && s == self.status => match s {
                "starting" | "working" | "cloud_pending" => self.output(),
                _ => status_change(s),
            },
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
                && token(status)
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
            Signal::Reconcile if matches!(self.latest_review, Some((_, "stale"))) => {
                Some(ReviewStale)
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
    if task.work == Work::Closed
        && !(matches!(signal, Signal::Status("done")) && task.status == "done")
    {
        return None;
    }
    let transition = match task.block() {
        Some(reason) => Transition::Blocked(reason),
        None => task.translate(signal)?,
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
    /// Persist through and wake_through atomically with the scoped proposals.
    pub cursor: Cursor<'a>,
    /// (Event.sequence, proposal). Gaps here can represent superseded events.
    pub proposals: Vec<(u64, Proposal<'a>)>,
    /// A single edge for the whole burst, even across pages. Receiver reads
    /// the latest pending() before consuming. Lost edges leave that debt intact.
    pub notify: bool,
    /// Continue from cursor.through against this high water mark after commit.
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
        if !event.key.valid() {
            return Err(Error::InvalidKey);
        }
        if event.key.scope != cursor.scope {
            return Err(Error::WrongScope);
        }
        if event.sequence <= cursor.through {
            continue;
        }
        if next.through.checked_add(1) != Some(event.sequence) || event.sequence > high_water {
            return Err(Error::Gap);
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

#[cfg(test)]
mod tests {
    use super::*;
    use Transition::*;

    const COUNCIL: Scope = Scope {
        project_id: "council",
        owner_id: "coordinator",
    };
    const HEARTHWOOD: Scope = Scope {
        project_id: "hearthwood",
        ..COUNCIL
    };
    const T208_BASE: &str = "5e27a567649e5e0b0af1f81963b48d8fab366190";
    const T208: &str = "c81fa71ebee4474e4825c4aab193451416acbbfe";
    const MAIN: &str = "c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34";
    const FINISHED: Signal = Signal::TurnDone {
        ok: true,
        interrupting: false,
    };

    fn task<'a>(id: &'a str, status: &'a str) -> Task<'a> {
        Task {
            key: Key {
                scope: COUNCIL,
                task_id: id,
                attempt_generation: 2,
                input_revision: MAIN,
                worker: Some(Worker {
                    thread_id: id,
                    account_id: "account",
                    generation: 7,
                    turn_id: Some("turn-2"),
                    branch: Some("codex/topic"),
                }),
                sha: None,
            },
            version: 11,
            work: Work::Pending { next_action: None },
            status,
            cloud: true,
            profile: "edit_in_worktree",
            available: true,
            verified_completion: None,
            latest_review: None,
        }
    }

    fn cursor(scope: Scope<'_>) -> Cursor<'_> {
        Cursor {
            scope,
            through: 0,
            wake_through: None,
        }
    }

    fn event<'a>(sequence: u64, task: Task<'a>, signal: Signal<'a>) -> Event<'a> {
        Event {
            sequence,
            key: task.key,
            signal,
        }
    }

    fn change(task: Task<'_>, signal: Signal<'_>) -> Option<Transition> {
        inspect(task, task.key, signal).map(|p| p.transition)
    }

    #[test]
    fn t208_completion_while_other_work_continues_and_coordinator_is_busy() {
        // Synthetic run identities with the real T208 ref, merge base and tip.
        let mut completed = task("T208", "idle");
        completed.key.input_revision = T208_BASE;
        completed.key.worker.as_mut().unwrap().branch =
            Some("codex/council-t208-combined-orchestration-and-cloud-recover");
        let mut active = task("T211", "working");
        active.work = Work::Active;
        let rows = [
            event(1, active, Signal::Status("working")),
            event(2, completed, FINISHED),
        ];
        let first = catch_up(cursor(COUNCIL), 2, &rows, |id| {
            Ok(Some(if id == "T208" { completed } else { active }))
        })
        .unwrap();
        assert!(first.notify);
        assert_eq!(
            first.proposals,
            [(
                2,
                Proposal {
                    key: completed.key,
                    expected_version: 11,
                    transition: TurnFinished,
                    missing_next_action: true,
                }
            )]
        );
        let early = first.cursor.pending().unwrap();

        // report_branch follows TurnDone. Drop both in-memory notifications.
        completed.key.sha = Some(T208);
        completed.version += 1;
        let rows = [event(3, completed, Signal::BranchHead)];
        let second = catch_up(first.cursor, 3, &rows, |_| Ok(Some(completed))).unwrap();
        assert!(!second.notify);
        assert_eq!(second.proposals[0].1.transition, CheckOutput);
        assert_eq!(second.proposals[0].1.key.sha, Some(T208));
        assert_eq!(second.proposals[0].1.expected_version, 12);

        // Restart with only the queue's persisted cursor. No new activity.
        let saved = Cursor {
            scope: COUNCIL,
            through: 3,
            wake_through: Some(3),
        };
        assert_eq!(second.cursor, saved);
        let mut resumed = catch_up(saved, 3, &[], |_| panic!()).unwrap().cursor;
        assert!(!resumed.acknowledge(early));
        let debt = resumed.pending().unwrap();
        assert!(!resumed.acknowledge(Wake {
            scope: HEARTHWOOD,
            ..debt
        }));
        assert!(resumed.acknowledge(debt));
        assert!(!resumed.acknowledge(debt));
        let duplicate = catch_up(resumed, 3, &rows, |_| panic!()).unwrap();
        assert!(duplicate.proposals.is_empty() && !duplicate.notify);
        assert_eq!(duplicate.cursor.pending(), None);
        let next = [event(4, completed, Signal::Reconcile)];
        assert!(
            catch_up(resumed, 4, &next, |_| Ok(Some(completed)))
                .unwrap()
                .notify
        );
    }

    #[test]
    fn restart_before_commit_replays_the_current_result_once() {
        // A prior attempt, the original unpinned turn, and finally a confirmed
        // output. Restart before any of these observations were consumed.
        let mut t = task("T208", "done");
        t.key.input_revision = T208_BASE;
        let old = Key {
            attempt_generation: 1,
            ..t.key
        };
        let mut rows = vec![
            Event {
                sequence: 8,
                key: old,
                signal: FINISHED,
            },
            event(9, t, FINISHED),
        ];
        t.key.sha = Some(T208);
        let proof = t.key;
        t.verified_completion = Some(&proof);
        rows.push(event(10, t, Signal::Status("done")));
        let saved = Cursor {
            through: 7,
            ..cursor(COUNCIL)
        };
        let mut reads = 0;
        let failed = catch_up(saved, 10, &rows, |_| {
            reads += 1;
            if reads == 3 {
                Err(Error::Lookup)
            } else {
                Ok(Some(t))
            }
        });
        assert_eq!(failed, Err(Error::Lookup));
        let page = catch_up(saved, 10, &rows, |_| Ok(Some(t))).unwrap();
        assert_eq!(page.proposals.len(), 1);
        assert_eq!(page.proposals[0].0, 10);
        assert_eq!(page.proposals[0].1.transition, RecordCompletion);
        assert_eq!(page.cursor.pending().unwrap().through, 10);
        assert!(page.notify);
        let replay = catch_up(page.cursor, 10, &rows, |_| panic!()).unwrap();
        assert!(replay.proposals.is_empty() && !replay.notify);
        assert_eq!(replay.cursor, page.cursor);
    }

    #[test]
    fn only_explicit_done_rechecks_dependencies_after_a_lost_status_change() {
        let mut parent = task("parent", "done");
        parent.work = Work::Closed;
        let mut child = task("child", "queued");
        child.key.attempt_generation = 0;
        child.key.worker.as_mut().unwrap().generation = 0;
        child.key.worker.as_mut().unwrap().turn_id = None;
        let rows = [
            event(1, child, Signal::Status("queued")),
            event(2, parent, Signal::Status("done")),
        ];
        let page = catch_up(cursor(COUNCIL), 2, &rows, |id| {
            Ok(Some(if id == "child" { child } else { parent }))
        })
        .unwrap();
        assert_eq!(page.proposals[0].1.transition, Queued);
        assert_eq!(page.proposals[1].1.transition, RecheckDependents);
        assert!(!page.proposals[1].1.missing_next_action);
        assert_eq!(change(parent, Signal::Reconcile), None);
        assert_eq!(change(parent, FINISHED), None);
        assert_eq!(change(task("parent", "idle"), Signal::Status("done")), None);
        assert_eq!(
            change(task("parent", "failed"), Signal::Status("failed")),
            Some(Failed)
        );
    }

    #[test]
    fn status_or_interruption_cannot_fabricate_a_success() {
        let mut t = task("T208", "idle");
        assert_eq!(change(t, Signal::Status("idle")), None);
        for ok in [true, false] {
            assert_eq!(
                change(
                    t,
                    Signal::TurnDone {
                        ok,
                        interrupting: true
                    }
                ),
                None
            );
        }
        t.key.worker.as_mut().unwrap().turn_id = None;
        assert_eq!(change(t, FINISHED), None);
        let failed = Signal::TurnDone {
            ok: false,
            interrupting: false,
        };
        assert_eq!(change(task("w", "failed"), failed), Some(Failed));
        assert_eq!(
            change(task("w", "usage_limit"), failed),
            Some(Blocked(Block::UsageLimit))
        );
        for (status, reason) in [
            ("waiting_for_you", Block::NeedsUser),
            ("stopped", Block::Stopped),
        ] {
            assert_eq!(
                change(task("w", status), Signal::Status(status)),
                Some(Blocked(reason))
            );
        }
    }

    #[test]
    fn verified_completion_matches_t222_attempt_and_worker_independently() {
        let mut t = task("T208", "done");
        t.key.sha = Some(T208);
        let done = Signal::Status("done");
        assert_eq!(change(t, done), Some(CheckOutput));
        let proof = t.key;
        assert_eq!(proof.input_revision, MAIN);
        assert_ne!(proof.attempt_generation, proof.worker.unwrap().generation);
        t.verified_completion = Some(&proof);
        assert_eq!(change(t, done), Some(RecordCompletion));
        assert_eq!(change(t, Signal::Reconcile), Some(RecordCompletion));
        // Provider completion, checkpoint and review do not consume a claim.
        assert_eq!(change(t, FINISHED), None);
        assert_eq!(change(t, Signal::BranchHead), Some(CheckOutput));
        for old in [
            Key {
                attempt_generation: 1,
                ..proof
            },
            Key {
                input_revision: T208,
                ..proof
            },
            Key {
                sha: Some(MAIN),
                ..proof
            },
        ] {
            assert_eq!(inspect(t, old, done), None);
            let wrong = Task {
                verified_completion: Some(&old),
                ..t
            };
            assert_eq!(change(wrong, done), Some(CheckOutput));
        }
        t.latest_review = Some(("latest", "failed"));
        assert_eq!(change(t, done), Some(ReviewFailed));
        t.latest_review = Some(("latest", "stale"));
        assert_eq!(change(t, done), Some(ReviewStale));
        t.latest_review = None;
        t.status = "working";
        assert_eq!(change(t, Signal::Reconcile), Some(ReconcileStatus));
        assert_eq!(change(t, done), None);
    }

    #[test]
    fn content_digest_is_valid_only_as_input_and_unsent_work_cannot_complete() {
        let digest = "a".repeat(64);
        let mut t = task("T208", "done");
        t.key.input_revision = &digest;
        t.key.sha = Some(T208);
        let proof = t.key;
        t.verified_completion = Some(&proof);
        assert_eq!(change(t, Signal::Reconcile), Some(RecordCompletion));
        t.key.attempt_generation = 0;
        let unclaimed = t.key;
        t.verified_completion = Some(&unclaimed);
        assert_eq!(change(t, Signal::Reconcile), Some(CheckOutput));
        t.key.sha = Some(&digest);
        assert_eq!(change(t, Signal::Reconcile), None);
        t.key.sha = None;
        t.key.input_revision = &MAIN[..8];
        assert_eq!(change(t, Signal::Reconcile), None);
    }

    #[test]
    fn late_results_cannot_cross_owners_turns_generations_or_revisions() {
        let mut t = task("T208", "idle");
        t.key.sha = Some(T208);
        let k = t.key;
        let w = k.worker.unwrap();
        for stale in [
            Key {
                scope: HEARTHWOOD,
                ..k
            },
            Key {
                scope: Scope {
                    owner_id: "other",
                    ..COUNCIL
                },
                ..k
            },
            Key {
                task_id: "T209",
                ..k
            },
            Key {
                sha: Some(MAIN),
                ..k
            },
            Key { sha: None, ..k },
        ] {
            assert_eq!(inspect(t, stale, FINISHED), None);
        }
        for old in [
            Worker {
                thread_id: "different",
                ..w
            },
            Worker {
                account_id: "switched",
                ..w
            },
            Worker { generation: 6, ..w },
            Worker {
                turn_id: Some("turn-1"),
                ..w
            },
            Worker {
                branch: Some("codex/other"),
                ..w
            },
        ] {
            assert_eq!(
                inspect(
                    t,
                    Key {
                        worker: Some(old),
                        ..k
                    },
                    FINISHED
                ),
                None
            );
        }
        let late = Event {
            sequence: 1,
            key: Key {
                sha: Some(MAIN),
                ..k
            },
            signal: FINISHED,
        };
        let page = catch_up(cursor(COUNCIL), 1, &[late], |_| Ok(Some(t))).unwrap();
        assert!(page.proposals.is_empty() && !page.notify);
        assert_eq!(page.cursor.through, 1);
    }

    #[test]
    fn detect_missing_actions_per_exact_task_even_without_a_status_event() {
        let mut t = task("a", "idle");
        assert_eq!(change(t, Signal::Reconcile), Some(MissingFollowUp));
        for text in ["", "  ", "invalid\naction"] {
            let pending = Task {
                work: Work::pending(&t.key, text),
                ..t
            };
            assert_eq!(change(pending, Signal::Reconcile), Some(MissingFollowUp));
        }
        for other in [
            Key {
                task_id: "b",
                ..t.key
            },
            Key {
                sha: Some(MAIN),
                ..t.key
            },
        ] {
            let pending = Task {
                work: Work::pending(&other, "Review"),
                ..t
            };
            assert_eq!(change(pending, Signal::Reconcile), Some(MissingFollowUp));
        }
        let linked = t.key;
        t.work = Work::pending(&linked, "Review");
        assert_eq!(change(t, Signal::Reconcile), None);
        assert!(!inspect(t, t.key, FINISHED).unwrap().missing_next_action);
        t.work = Work::Active;
        assert_eq!(change(t, Signal::Reconcile), None);
    }

    #[test]
    fn waiting_for_first_assignment_is_distinct_from_losing_a_worker() {
        let mut t = task("unassigned", "queued");
        t.key.attempt_generation = 0;
        t.key.worker = None;
        assert_eq!(change(t, Signal::Status("queued")), Some(Queued));
        assert_eq!(change(t, Signal::Reconcile), Some(MissingFollowUp));
        let key = t.key;
        t.work = Work::pending(&key, "Check the change");
        assert_eq!(change(t, Signal::Reconcile), None);
        t.available = false;
        assert_eq!(
            change(t, Signal::Reconcile),
            Some(Blocked(Block::Unavailable))
        );
        t.available = true;
        t.work = Work::Active;
        assert_eq!(
            change(t, Signal::Reconcile),
            Some(Blocked(Block::Unavailable))
        );
    }

    #[test]
    fn t222_requeue_retains_generation_without_retaining_assignment() {
        let mut t = task("retry", "queued");
        let old = t.key;
        t.key.worker = None;
        // T222 returns to Queued after AbandonedUnsent, NeverLaunched or
        // RetryCleared. The old worker and its action cannot cover this row.
        assert_eq!(t.key.attempt_generation, 2);
        t.work = Work::pending(&old, "Check the previous attempt");
        let queued = inspect(t, t.key, Signal::Status("queued")).unwrap();
        assert_eq!(queued.transition, Queued);
        assert!(queued.missing_next_action);
        assert_eq!(inspect(t, old, FINISHED), None);
        let current = t.key;
        t.work = Work::pending(&current, "Review the change");
        assert_eq!(change(t, Signal::Reconcile), None);
        t.available = false;
        assert_eq!(
            change(t, Signal::Reconcile),
            Some(Blocked(Block::Unavailable))
        );
    }

    #[test]
    fn unsupported_or_unavailable_workers_stay_blocked() {
        let mut t = task("review", "queued");
        t.profile = "read_only";
        t.key.worker = None; // cloud::check_profile rejected before thread creation
        assert_eq!(
            change(t, Signal::Reconcile),
            Some(Blocked(Block::CloudReadOnly))
        );
        t.cloud = false;
        t.available = false;
        assert_eq!(
            change(t, Signal::Reconcile),
            Some(Blocked(Block::Unavailable))
        );
        t.key.worker = task("review", "queued").key.worker;
        assert_eq!(
            change(t, Signal::Status("queued")),
            Some(Blocked(Block::Unavailable))
        );
        t.available = true;
        assert_eq!(change(t, Signal::Status("queued")), Some(Queued));
        t.status = "done";
        t.cloud = true;
        assert_eq!(
            change(t, Signal::Status("done")),
            Some(Blocked(Block::CloudReadOnly))
        );
        t.profile = "other";
        assert_eq!(
            change(t, Signal::Reconcile),
            Some(Blocked(Block::UnsupportedProfile))
        );
    }

    #[test]
    fn verified_checkpoint_and_stale_status_never_imply_finished_work() {
        for status in ["working", "cloud_pending", "failed", "queued", "stopped"] {
            let mut t = task("T208", status);
            assert_eq!(change(t, Signal::BranchHead), None);
            t.key.sha = Some(T208);
            assert_eq!(change(t, Signal::BranchHead), Some(ReconcileStatus));
            if matches!(status, "working" | "cloud_pending") {
                assert_eq!(change(t, Signal::Status(status)), Some(ReconcileStatus));
            }
            assert_eq!(change(t, Signal::Reconcile), Some(ReconcileStatus));
            assert_eq!(change(t, FINISHED), None);
        }
    }

    fn review(
        status: &'static str,
        expected_sha: &'static str,
        by_thread: &'static str,
    ) -> Signal<'static> {
        Signal::Review {
            item_id: "review-item",
            status,
            passed: status != "failed",
            invalidated: status == "stale",
            expected_sha,
            branch: "codex/topic",
            by_thread,
        }
    }

    #[test]
    fn review_must_be_current_for_the_target_and_exact_head_even_after_a_rewind() {
        let mut t = task("author", "idle");
        t.key.sha = Some(T208);
        let pass = review("passed", T208, "reviewer");
        assert_eq!(change(t, pass), None);
        t.latest_review = Some(("review-item", "passed"));
        assert_eq!(change(t, pass), Some(ReviewPassed));
        assert_eq!(change(t, review("passed", T208, "author")), None);
        assert_eq!(change(t, review("passed", MAIN, "reviewer")), None);
        t.latest_review = Some(("review-item", "failed"));
        assert_eq!(
            change(t, review("failed", T208, "reviewer")),
            Some(ReviewFailed)
        );
        t.latest_review = Some(("review-item", "stale"));
        let old = t.key;
        t.key.sha = Some(MAIN);
        let linked = t.key;
        t.work = Work::pending(&linked, "Review");
        assert_eq!(inspect(t, old, pass), None);
        assert_eq!(change(t, Signal::Reconcile), Some(ReviewStale));
        t.key = old;
        assert_eq!(change(t, pass), None);
        assert_eq!(
            change(t, review("stale", T208, "reviewer")),
            Some(ReviewStale)
        );
    }

    #[test]
    fn replay_never_commits_through_gaps_failed_reads_or_the_wrong_scope() {
        let c = cursor(COUNCIL);
        let t = task("a", "idle");
        let first = event(1, t, FINISHED);
        let next = event(2, t, Signal::Reconcile);
        assert_eq!(catch_up(c, 2, &[next], |_| Ok(Some(t))), Err(Error::Gap));
        assert_eq!(
            catch_up(c, 2, &[first, first], |_| Ok(Some(t))),
            Err(Error::Gap)
        );
        assert_eq!(catch_up(c, 2, &[], |_| panic!()), Err(Error::Gap));
        assert_eq!(
            catch_up(c, 1, &[first], |_| Err(Error::Lookup)),
            Err(Error::Lookup)
        );
        assert_eq!(
            catch_up(c, 1, &[first], |_| Ok(Some(task("b", "idle")))),
            Err(Error::WrongScope)
        );
        assert_eq!(
            catch_up(cursor(HEARTHWOOD), 1, &[first], |_| panic!()),
            Err(Error::WrongScope)
        );
        let bad = Cursor {
            wake_through: Some(2),
            ..c
        };
        assert_eq!(
            catch_up(bad, 2, &[], |_| panic!()),
            Err(Error::InvalidCursor)
        );
        let deleted = catch_up(c, 2, &[first], |_| Ok(None)).unwrap();
        assert!(deleted.more && !deleted.notify);
        assert_eq!(deleted.cursor.through, 1);
        assert_eq!(
            catch_up(deleted.cursor, 0, &[], |_| panic!()),
            Err(Error::InvalidCursor)
        );
        let retry = catch_up(deleted.cursor, 2, &[first, next], |_| Ok(Some(t))).unwrap();
        assert_eq!(retry.proposals.len(), 1);
        assert_eq!(retry.cursor.through, 2);
        assert!(!retry.more);
    }

    #[test]
    fn reject_invalid_identity_and_partial_or_noncanonical_heads() {
        let mut t = task("a", "idle");
        let long = "x".repeat(257);
        let zero = "0".repeat(40);
        let upper = T208.to_ascii_uppercase();
        for bad in ["", &T208[..8], &upper, &zero, &long] {
            t.key.sha = Some(bad);
            assert_eq!(change(t, Signal::BranchHead), None);
        }
        t.key.sha = None;
        t.key.worker.as_mut().unwrap().generation = -1;
        assert_eq!(change(t, FINISHED), None);
        t.key.task_id = &long;
        let row = event(1, t, FINISHED);
        assert_eq!(
            catch_up(cursor(COUNCIL), 1, &[row], |_| panic!()),
            Err(Error::InvalidKey)
        );
    }

    #[test]
    fn hearthwood_100_tasks_recover_in_bounded_pages_with_one_wake() {
        use std::collections::BTreeMap;
        let ids: Vec<_> = (0..100).map(|i| format!("worker-{i}")).collect();
        let mut tasks = BTreeMap::new();
        let mut rows = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            let mut t = task(id, "idle");
            t.key.scope = HEARTHWOOD;
            t.cloud = false;
            let signal = match i % 10 {
                0..=2 => {
                    t.work = Work::Active;
                    t.status = "working";
                    Signal::Status("working")
                }
                3 => FINISHED,
                4 | 5 => {
                    t.status = if i % 10 == 4 { "queued" } else { "failed" };
                    Signal::Status(t.status)
                }
                6 => {
                    t.key.sha = Some(T208);
                    Signal::BranchHead
                }
                7 => {
                    t.key.sha = Some(T208);
                    t.latest_review = Some(("review-item", "passed"));
                    review("passed", T208, "reviewer")
                }
                8 => {
                    t.available = false;
                    Signal::Reconcile
                }
                _ => Signal::Reconcile,
            };
            tasks.insert(t.key.task_id, t);
            rows.push(event(i as u64 + 1, t, signal));
        }
        let mut c = cursor(HEARTHWOOD);
        let mut proposals = Vec::new();
        let (mut pages, mut reads, mut wakes) = (0, 0, 0);
        let start = std::time::Instant::now();
        while c.through < 100 {
            let page = catch_up(c, 100, &rows[c.through as usize..], |id| {
                reads += 1;
                Ok(tasks.get(id).copied())
            })
            .unwrap();
            assert!(page.cursor.through > c.through);
            assert!(page.cursor.through - c.through <= PAGE_SIZE as u64);
            assert!(page.proposals.len() <= PAGE_SIZE);
            assert_eq!(page.more, page.cursor.through < 100);
            c = page.cursor;
            pages += 1;
            wakes += usize::from(page.notify);
            proposals.extend(page.proposals);
        }
        let elapsed = start.elapsed();
        assert_eq!((pages, reads, wakes, proposals.len()), (4, 100, 1, 70));
        assert_eq!(c.pending().unwrap().through, 100);
        assert!(proposals.iter().all(|(_, p)| p.missing_next_action));
        let expected = [
            TurnFinished,
            Queued,
            Failed,
            CheckOutput,
            ReviewPassed,
            Blocked(Block::Unavailable),
            MissingFollowUp,
        ];
        for (i, (seq, p)) in proposals.iter().enumerate() {
            assert_eq!(*seq as usize, i / 7 * 10 + i % 7 + 4);
            assert_eq!(p.transition, expected[i % 7]);
            assert_eq!(p.key.task_id, ids[*seq as usize - 1]);
        }
        eprintln!(
            "100 tasks, {pages} pages, {reads} lookups, {} proposals, {wakes} wake, {elapsed:?}",
            proposals.len()
        );
    }
}
