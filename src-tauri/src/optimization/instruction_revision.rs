//! Opt-in ordering for delayed worker directions. This is a side table for
//! immutable host messages. It never sends, retries, edits a thread or approves
//! a result. Call [init] only when enabled. All writes take the host's SQLite
//! IMMEDIATE transaction. Roll back the whole transaction on error.
//!
//! # Host hooks
//!
//! * At `mcp::tools::call("message_worker")` bind the worker's stable ID,
//!   assignment (original dispatch attempt and input), explicit key and revision
//!   at **issue time**, before asynchronous delivery. Persist the same identity
//!   across retries. Never infer ordering from text, arrival time, a commit
//!   hash or the worker's display number. Bind the exact payload and pins using
//!   the existing send binding. Propagate through `projects::send` (T226)
//!   or `projects::send_with` and `outgoing::Attempt::bind` (T229). Do not
//!   put prompts or credentials here.
//! * Call [publish_in] with the source receipt insert. On T226 this is
//!   `Store::enqueue_codex_followup`, on T229 `Store::enqueue_codex_receipt`.
//!   Mark only the returned unsent receipt IDs superseded in that transaction,
//!   excluding them from the host FIFO without deleting timeline rows. Abort
//!   on any host state mismatch. Use transaction-aware Store helpers instead
//!   of reacquiring its connection. Signal the worker only after commit.
//! * At `projects::worker::cloud_turn` pair [begin_send_in] with the guarded
//!   `Store::cloud_transition` to cloud_sending, after all ordinary checks.
//!   For local or Claude web work consume the right before the first handoff
//!   that might enqueue or send (T226 `Registration::send_for_generation`,
//!   T229 `coordinator::enqueue`, or `claude_cloud::send`).
//!   Only a committed true permits one handoff. Keep the original identity
//!   through any reconnect. Do not substitute the new monitor generation.
//! * Pair [observe_in] with the exact delivery receipt. On interruption use
//!   `pause_cloud_rows` / recovery to record uncertainty. A busy rejection
//!   needs proof of non-delivery. For enrolled messages, cloud_retry and
//!   `projects::recover_cloud` must not reuse an old send right. Keep the
//!   original history. Only an explicitly authorized new item may retry.
//! * In T226 `optimization::completion::verify` capture [requirements] before
//!   checking the actual output against every current direction. Carry those
//!   exact records with the evidence. In `Store::finish_worker`, before
//!   `completion::apply` / `record_completion_in`, call [revalidate_in] in
//!   the result transaction. Persist the checked records with the result and
//!   recheck them on reuse in `completion::satisfied`. For ordinary messages
//!   keep the legacy path only if [enrolled] is still false in the transaction.
//!   Reverify any new revision even if it restores the same pins. Keep
//!   destination, generation, review, approval and publication guards intact.

use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};

/// A stable worker ID and the generation at assignment, including zero when
/// explicitly registered. Assignment identifies the authorized unit of work,
/// independent of the pins that subsequent directions may change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub project: String,
    pub worker: String,
    pub generation: i64,
    pub assignment: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instruction {
    pub target: Target,
    /// Globally unique host receipt ID. Replays must match every field.
    pub item: String,
    /// None and revision zero for ordinary FIFO messages. These never replace
    /// another message and cannot be replaced by a keyed direction.
    pub supersession_key: Option<String>,
    /// Monotone per target and key. Gaps and reordered arrivals are allowed.
    pub revision: i64,
    /// Immutable host binding for the complete direction, including exact pins.
    pub binding: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Unsent,
    InFlight,
    Uncertain,
    Delivered,
    NotDelivered,
    Retired,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub instruction: Instruction,
    pub phase: Phase,
    pub retired_by: Option<String>,
}

/// `retired` may name the incoming item itself on delayed arrival.
#[derive(Debug, PartialEq, Eq)]
pub enum Publication {
    Replay,
    Inserted { retired: Vec<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observation {
    /// The host explicitly withdrew the exact unsent item (for example, an
    /// old assignment's stranded head). Never overrides a send that won.
    AbandonedUnsent,
    Uncertain,
    ConfirmedDelivery,
    ConfirmedNonDelivery,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS optimization_instructions (
    seq INTEGER PRIMARY KEY,
    item TEXT NOT NULL UNIQUE,
    project TEXT NOT NULL,
    worker TEXT NOT NULL,
    generation INTEGER NOT NULL CHECK(generation >= 0),
    assignment TEXT NOT NULL,
    supersession_key TEXT,
    revision INTEGER NOT NULL,
    binding TEXT NOT NULL,
    phase TEXT NOT NULL CHECK(phase IN
        ('unsent','in_flight','uncertain','delivered','not_delivered','retired')),
    retired_by TEXT,
    CHECK ((supersession_key IS NULL AND revision=0) OR
           (supersession_key IS NOT NULL AND length(trim(supersession_key))>0 AND revision>0)),
    CHECK ((phase='retired') = (retired_by IS NOT NULL)),
    UNIQUE(project,worker,generation,assignment,supersession_key,revision)
) STRICT;
CREATE INDEX IF NOT EXISTS optimization_instruction_fifo
    ON optimization_instructions(project,worker,seq)
    WHERE phase IN ('unsent','in_flight','uncertain');
CREATE INDEX IF NOT EXISTS optimization_instruction_unsent
    ON optimization_instructions(project,worker,generation,assignment,supersession_key,revision)
    WHERE phase='unsent';
CREATE INDEX IF NOT EXISTS optimization_instruction_retired
    ON optimization_instructions(retired_by) WHERE retired_by IS NOT NULL;

-- No gap between publishing a replacement and excluding obsolete unsent
-- items. The same statement also retires a late arrival below the high water.
CREATE TRIGGER IF NOT EXISTS optimization_instruction_publish
AFTER INSERT ON optimization_instructions WHEN NEW.supersession_key IS NOT NULL
BEGIN
    UPDATE optimization_instructions
    SET phase='retired', retired_by=(
        SELECT item FROM optimization_instructions
        WHERE project=NEW.project AND worker=NEW.worker AND generation=NEW.generation
          AND assignment=NEW.assignment AND supersession_key=NEW.supersession_key
        ORDER BY revision DESC LIMIT 1
    )
    WHERE project=NEW.project AND worker=NEW.worker AND generation=NEW.generation
      AND assignment=NEW.assignment AND supersession_key=NEW.supersession_key
      AND phase='unsent' AND revision < (
        SELECT max(revision) FROM optimization_instructions
        WHERE project=NEW.project AND worker=NEW.worker AND generation=NEW.generation
          AND assignment=NEW.assignment AND supersession_key=NEW.supersession_key
      );
END;
"#;

const INSERT: &str = r#"
INSERT INTO optimization_instructions
    (item,project,worker,generation,assignment,supersession_key,revision,binding,phase)
VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'unsent')
ON CONFLICT(item) DO NOTHING
"#;

const RETIRED: &str = r#"
SELECT item FROM optimization_instructions
WHERE retired_by=?1 OR (item=?1 AND phase='retired') ORDER BY seq
"#;

const HEAD: &str = r#"
SELECT * FROM optimization_instructions
WHERE project=?1 AND worker=?2 AND phase IN ('unsent','in_flight','uncertain')
ORDER BY seq LIMIT 1
"#;

const BEGIN_SEND: &str = r#"
UPDATE optimization_instructions
SET phase='in_flight'
WHERE item=?1 AND project=?2 AND worker=?3 AND generation=?4 AND assignment=?5
  AND supersession_key IS ?6 AND revision=?7 AND binding=?8 AND phase='unsent'
  AND seq=(SELECT seq FROM optimization_instructions
           WHERE project=?2 AND worker=?3 AND phase IN ('unsent','in_flight','uncertain')
           ORDER BY seq LIMIT 1)
  AND NOT EXISTS (SELECT 1 FROM optimization_instructions
                  WHERE project=?2 AND worker=?3 AND generation=?4 AND assignment=?5
                    AND supersession_key=?6 AND revision>?7)
"#;

const OBSERVE: &str = r#"
UPDATE optimization_instructions
SET phase=CASE WHEN ?9='abandoned_unsent' THEN 'not_delivered' ELSE ?9 END
WHERE item=?1 AND project=?2 AND worker=?3 AND generation=?4 AND assignment=?5
  AND supersession_key IS ?6 AND revision=?7 AND binding=?8
  AND ((phase='unsent' AND ?9='abandoned_unsent')
       OR (phase='in_flight' AND ?9 IN ('uncertain','delivered','not_delivered'))
       OR (phase='uncertain' AND ?9 IN ('delivered','not_delivered')))
"#;

const LATEST: &str = r#"
SELECT i.* FROM optimization_instructions i
WHERE project=?1 AND worker=?2 AND generation=?3 AND assignment=?4
  AND supersession_key IS NOT NULL
  AND NOT EXISTS (SELECT 1 FROM optimization_instructions n
                  WHERE n.project=i.project AND n.worker=i.worker AND n.generation=i.generation
                    AND n.assignment=i.assignment AND n.supersession_key=i.supersession_key
                    AND n.revision>i.revision)
ORDER BY supersession_key
"#;

fn canonical(s: &str) -> bool {
    !s.is_empty() && s.trim() == s && !s.chars().any(char::is_control)
}

fn read(row: &Row<'_>) -> rusqlite::Result<Record> {
    let phase = match row.get::<_, String>("phase")?.as_str() {
        "unsent" => Phase::Unsent,
        "in_flight" => Phase::InFlight,
        "uncertain" => Phase::Uncertain,
        "delivered" => Phase::Delivered,
        "not_delivered" => Phase::NotDelivered,
        "retired" => Phase::Retired,
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    Ok(Record {
        instruction: Instruction {
            target: Target {
                project: row.get("project")?,
                worker: row.get("worker")?,
                generation: row.get("generation")?,
                assignment: row.get("assignment")?,
            },
            item: row.get("item")?,
            supersession_key: row.get("supersession_key")?,
            revision: row.get("revision")?,
            binding: row.get("binding")?,
        },
        phase,
        retired_by: row.get("retired_by")?,
    })
}

/// Idempotent opt-in initializer. No numbered migration or thread mutation.
pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch(SCHEMA)?;
    Ok(())
}

/// Inspect one retained receipt, including the ID that retired it.
pub fn lookup(db: &Connection, item: &str) -> Result<Option<Record>> {
    Ok(db
        .query_row(
            "SELECT * FROM optimization_instructions WHERE item=?",
            [item],
            read,
        )
        .optional()?)
}

/// Add a direction in the same transaction as the durable message. Exact
/// replays have no effects. Item reuse or conflicting revision identities fail.
pub fn publish_in(tx: &Transaction<'_>, i: &Instruction) -> Result<Publication> {
    let t = &i.target;
    ensure!(
        canonical(&t.project)
            && canonical(&t.worker)
            && t.generation >= 0
            && canonical(&t.assignment)
            && canonical(&i.item)
            && canonical(&i.binding),
        "incomplete instruction identity"
    );
    ensure!(
        match &i.supersession_key {
            Some(key) => canonical(key) && i.revision > 0,
            None => i.revision == 0,
        },
        "expected an explicit key and positive revision, or neither"
    );
    let inserted = tx.execute(
        INSERT,
        params![
            i.item, t.project, t.worker, t.generation, t.assignment,
            i.supersession_key, i.revision, i.binding
        ],
    )?;
    if inserted == 0 {
        ensure!(
            lookup(tx, &i.item)?.is_some_and(|row| row.instruction == *i),
            "receipt reused for a different instruction"
        );
        return Ok(Publication::Replay);
    }
    let mut stmt = tx.prepare(RETIRED)?;
    let retired = stmt
        .query_map([&i.item], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Publication::Inserted { retired })
}

/// FIFO spans keys and assignments for this project and worker. Never skip
/// an old generation or ambiguous head on restart. Inspect it with its
/// original binding. Only Unsent is a candidate for [begin_send_in].
pub fn head(db: &Connection, project: &str, worker: &str) -> Result<Option<Record>> {
    Ok(db.query_row(HEAD, params![project, worker], read).optional()?)
}

/// Compare the originally selected instruction to the live host assignment
/// and the durable FIFO head. A losing sender must discard its selection.
/// A crash after commit leaves InFlight, which holds exactly like Uncertain.
pub fn begin_send_in(tx: &Transaction<'_>, live: &Target, i: &Instruction) -> Result<bool> {
    if live != &i.target {
        return Ok(false);
    }
    Ok(tx.execute(
        BEGIN_SEND,
        params![
            i.item, live.project, live.worker, live.generation, live.assignment,
            i.supersession_key, i.revision, i.binding
        ],
    )? == 1)
}

/// Correlate evidence with the original receipt, even if a newer revision
/// exists. Never release a hold on timeout, idle, or a new monitor alone.
/// Confirmed non-delivery is terminal for this ID. Any authorized replacement
/// needs a fresh ID and, for a keyed direction, a higher revision.
pub fn observe_in(
    tx: &Transaction<'_>,
    i: &Instruction,
    observation: Observation,
) -> Result<bool> {
    let phase = match observation {
        Observation::AbandonedUnsent => "abandoned_unsent",
        Observation::Uncertain => "uncertain",
        Observation::ConfirmedDelivery => "delivered",
        Observation::ConfirmedNonDelivery => "not_delivered",
    };
    let t = &i.target;
    Ok(tx.execute(
        OBSERVE,
        params![
            i.item, t.project, t.worker, t.generation, t.assignment,
            i.supersession_key, i.revision, i.binding, phase
        ],
    )? == 1)
}

/// Check this in the host's final transaction, including on the legacy path.
/// A first keyed direction may have arrived while verification was running.
pub fn enrolled(db: &Connection, t: &Target) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM optimization_instructions
         WHERE project=? AND worker=? AND generation=? AND assignment=?
           AND supersession_key IS NOT NULL)",
        params![t.project, t.worker, t.generation, t.assignment],
        |r| r.get(0),
    )?)
}

/// Capture the complete, sorted set of latest keyed directions for a host
/// verification. No fallback to a previous revision while its replacement
/// is outstanding. An unenrolled assignment supplies no proof.
pub fn requirements(db: &Connection, target: &Target) -> Result<Vec<Instruction>> {
    let mut stmt = db.prepare(LATEST)?;
    let mut rows = stmt.query(params![
        target.project, target.worker, target.generation, target.assignment
    ])?;
    let mut required = Vec::new();
    while let Some(row) = rows.next()? {
        let record = read(row)?;
        ensure!(
            record.phase == Phase::Delivered,
            "latest direction requires delivery or reconciliation"
        );
        required.push(record.instruction);
    }
    ensure!(!required.is_empty(), "no keyed direction for this assignment");
    Ok(required)
}

/// Call inside the acceptance transaction with the live assignment and the
/// exact set captured *before* independent verification of the output. Never
/// regenerate the checked set from a late worker result. Roll back acceptance
/// on error. Delivery by itself provides no verification or approval.
pub fn revalidate_in(
    tx: &Transaction<'_>,
    live: &Target,
    checked: &[Instruction],
) -> Result<()> {
    ensure!(
        requirements(tx, live)?.as_slice() == checked,
        "worker directions changed during verification"
    );
    Ok(())
}
