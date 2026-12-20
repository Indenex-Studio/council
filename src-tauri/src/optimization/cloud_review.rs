//! Shadow-only coordinator handoff. No registration, transport, grant, approval
//! or publication writes. ReviewHost uses only an isolated host-supplied journal.
//!
//! Adapter seam (Studio 6100034d, T191 a4448d45, Verification v1 8190d326)
//!
//! * Keep one ReviewHost per (project, trust domain, repository, target worker)
//!   under the coordinator's lock. Reopen it with recover after a restart.
//!   Build Assignment from fresh Council state. Check Store::check_worker_target,
//!   branch ownership, require_cloud_session for a cloud target, both accounts,
//!   canonical principals and live runs. Apply T191 dispatch::facts and
//!   review_mode for both parties. Unknown means None.
//! * Resolve both exact refs with T183 github_branch_head. Require complete
//!   github_compare / github_file_at_commit coverage at immutable revisions.
//!   Take the actual candidate, policy and required artifacts from an independent
//!   v1 observation. Defer on missing evidence. This separate challenge neither
//!   changes v1 documents nor decides check reuse.
//! * Reserve both live runs under the registry lock BEFORE asynchronous work.
//!   Use the earliest evidence or assignment deadline. Bound and hash independent
//!   artifact bytes outside the lock. Re-read both refs, runs and evidence after
//!   waits, then recheck the reservation under the lock at issue, receipt and
//!   proposal. Never reserve in response to a provider message.
//! * Call stop at Stop request (even if remote cancellation fails). Revoke on
//!   branch changes, loss of tracking, a newer formal review or a changed
//!   assignment, including during preparation. Observations alone cannot detect
//!   a rewind between reads. Reliable change notifications and authenticated
//!   read-only events are prerequisites for any future integration.
//! * Only a separately eligible local reviewer may use mcp::tools::call's
//!   record_review path after its own review. The coordinator has no such
//!   grant. Preserve verify_review_sha, T191 eligible_reviewer / critical_verdicts
//!   (including outstanding failures), publication::review_gate, visual signoff
//!   and CI. A proposal counts as zero formal reviews.
//!
//! Limits are 256 bytes per identity token, 256 artifact records, 4 KiB per
//! summary and one pending review per slot. Keep the journal on rollback. Disable
//! the shadow adapter and leave the local review and CI paths in force.
//! Offline fixtures use Council's sha2 0.10, uuid 1 (v4) and rusqlite 0.37.
//! They need no Tauri, on-disk database, GitHub or running provider.

use rusqlite::{params, Connection, Transaction, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::time::Instant;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Claude,
    Codex,
}

/// Principal is an independently resolved identity across account aliases.
/// A provider name, account label or session receipt alone cannot establish it.
#[derive(Clone, PartialEq, Eq)]
pub struct Run {
    pub project_id: Uuid,
    pub thread_id: Uuid,
    pub account_id: String,
    pub principal: String,
    pub provider: Provider,
    pub generation: i64,
    pub session_id: String,
}

impl Run {
    fn valid(&self) -> bool {
        !self.project_id.is_nil()
            && !self.thread_id.is_nil()
            && self.generation > 0
            && token(&self.account_id)
            && token(&self.principal)
            && token(&self.session_id)
    }
}

/// Check-scoped v1 artifact. Construct the host's copy from independent bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct Artifact {
    check_id: String,
    id: String,
    digest: String,
    size_bytes: u64,
}

impl Artifact {
    pub fn verify(
        check_id: &str,
        id: &str,
        digest: &str,
        size_bytes: u64,
        bytes: &[u8],
    ) -> Result<Self, Reject> {
        if !token(check_id)
            || !token(id)
            || size_bytes != bytes.len() as u64
            || !valid_digest(digest)
            || digest != format!("sha256:{:x}", Sha256::digest(bytes))
        {
            return Err(Reject::InvalidArtifact);
        }
        Ok(Self {
            check_id: check_id.into(),
            id: id.into(),
            digest: digest.into(),
            size_bytes,
        })
    }

    fn key(&self) -> (&str, &str) {
        (&self.check_id, &self.id)
    }
}

/// Complete host snapshot. An empty manifest is valid only for a plan with
/// no required artifacts. Order artifacts by (check_id, id) at each read.
#[derive(Clone, PartialEq, Eq)]
pub struct Assignment {
    pub worker: Run,
    pub reviewer: Run,
    pub review_of: Uuid,
    pub reviewer_profile: String,
    pub require_cross_provider: bool,
    pub repository: String,
    /// T225 Scope and Target pins. Advance on every change including rewinds.
    pub trust_domain: String,
    pub head_generation: u64,
    /// T202 Scope::binding of the independently selected plan bytes.
    pub plan_binding: String,
    pub branch: String,
    pub base_branch: String,
    pub source_revision: String,
    pub base_revision: String,
    pub integration_candidate: String,
    pub policy_revision: String,
    pub artifacts: Vec<Artifact>,
}

fn token(s: &str) -> bool {
    (1..=256).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic())
}

fn lower_hex(s: &str, size: usize) -> bool {
    s.len() == size
        && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && s.bytes().any(|b| b != b'0')
}

fn valid_digest(s: &str) -> bool {
    s.strip_prefix("sha256:").is_some_and(|hex| lower_hex(hex, 64))
}

fn component(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn repository(s: &str) -> bool {
    s.len() <= 140
        && !s.ends_with(".git")
        && s.split('/').count() == 2
        && s.split('/').all(|part| {
            component(part) && !part.starts_with('-') && !matches!(part, "." | "..")
        })
}

fn branch(s: &str) -> bool {
    s.len() <= 255
        && !s.starts_with('-')
        && !s.contains("..")
        && s.split('/').all(|part| {
            component(part)
                && !part.starts_with('.')
                && !part.ends_with('.')
                && !part.ends_with(".lock")
        })
}

fn independent(worker: &Run, reviewer: &Run) -> bool {
    worker.valid()
        && reviewer.valid()
        && worker.project_id == reviewer.project_id
        && worker.thread_id != reviewer.thread_id
        && worker.account_id != reviewer.account_id
        && worker.principal != reviewer.principal
        && worker.session_id != reviewer.session_id
}

impl Assignment {
    fn validate(&self) -> Result<(), Reject> {
        if !independent(&self.worker, &self.reviewer)
            || self.review_of != self.worker.thread_id
            || self.reviewer_profile != "read_only"
            || (self.require_cross_provider && self.worker.provider == self.reviewer.provider)
        {
            return Err(Reject::Ineligible);
        }
        // T183 branch reads and record_review require SHA-1 even though v1
        // also represents SHA-256 Git IDs. Never truncate a longer head.
        if !repository(&self.repository)
            || !token(&self.trust_domain)
            || !(1..=i64::MAX as u64).contains(&self.head_generation)
            || !valid_digest(&self.plan_binding)
            || !branch(&self.branch)
            || !branch(&self.base_branch)
            || self.branch == self.base_branch
            || !lower_hex(&self.source_revision, 40)
            || !lower_hex(&self.base_revision, 40)
            || !(lower_hex(&self.integration_candidate, 40)
                || lower_hex(&self.integration_candidate, 64))
            || !valid_digest(&self.policy_revision)
        {
            return Err(Reject::InvalidTarget);
        }
        if self.artifacts.len() > 256
            || self.artifacts.windows(2).any(|pair| pair[0].key() >= pair[1].key())
        {
            return Err(Reject::InvalidArtifact);
        }
        Ok(())
    }
}

/// Correlation only. Knowing or echoing the entire challenge proves nothing.
#[derive(Clone, PartialEq, Eq)]
pub struct Handoff {
    pub assignment: Assignment,
    pub nonce: Uuid,
}

/// Intentionally no public constructor, deserializer, trust bit or production
/// issuer. A future provider adapter inside this module must authenticate the
/// complete terminal event (including scope, nonce, decision and summary),
/// independently resolve its sender from the channel and attest read-only
/// execution and complete inspection. Never fill the sender from the echo.
pub struct AuthenticatedReview {
    sender: Run,
    echo: Handoff,
    verdict: Verdict,
}

#[derive(Clone, PartialEq, Eq)]
struct Verdict {
    passed: bool,
    summary: String,
}

/// Codex worker::cloud_turn (including TurnDone and assistant JSON) and
/// claude_cloud receipts / delivery are always Advisory. Neither provider
/// authenticates a review. cloud::check_profile rejects read_only for both.
pub enum Event<'a> {
    Advisory,
    Authenticated(&'a AuthenticatedReview),
}

/// The exact four tool arguments. Summary remains untrusted display text.
pub struct Proposal<'a> {
    pub id: String,
    pub expected_sha: &'a str,
    pub passed: bool,
    pub summary: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reject {
    Storage,
    FormalReviewRequired,
    Ineligible,
    InvalidTarget,
    InvalidArtifact,
    Revoked,
    WrongHandoff,
    InvalidEvent,
    Replay,
    Conflict,
    Pending,
}

struct Preparation {
    request: Uuid,
    worker: Run,
    reviewer: Run,
    expires_at: Instant,
}

struct Active {
    handoff: Handoff,
    expires_at: Instant,
    verdict: Option<Verdict>,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Preparing(Box<Preparation>),
    Active(Box<Active>),
}

/// Serialize all transitions with the host's worker registry.
#[derive(Default)]
struct ReviewSlot {
    state: State,
}

impl ReviewSlot {
    /// Retire any previous result before waiting for fresh evidence, even
    /// when the replacement is invalid or is for the very same commit.
    pub fn reserve(
        &mut self,
        worker: &Run,
        reviewer: &Run,
        expires_at: Instant,
    ) -> Result<Uuid, Reject> {
        self.revoke();
        if !independent(worker, reviewer) {
            return Err(Reject::Ineligible);
        }
        if expires_at <= Instant::now() {
            return Err(Reject::Revoked);
        }
        let request = Uuid::new_v4();
        self.state = State::Preparing(Box::new(Preparation {
            request,
            worker: worker.clone(),
            reviewer: reviewer.clone(),
            expires_at,
        }));
        Ok(request)
    }

    /// Complete only the current reservation. Pass None on a failed lookup.
    /// A delayed callback cannot reopen a stopped run or displace a newer one.
    pub fn issue(
        &mut self,
        request: Uuid,
        live: Option<Assignment>,
    ) -> Result<Handoff, Reject> {
        let State::Preparing(pending) = &self.state else {
            return Err(Reject::Revoked);
        };
        if request != pending.request {
            return Err(Reject::WrongHandoff);
        }
        let expires_at = pending.expires_at;
        let current = live.filter(|a| {
            a.worker == pending.worker
                && a.reviewer == pending.reviewer
                && Instant::now() < expires_at
        });
        self.revoke();
        let assignment = current.ok_or(Reject::Revoked)?;
        assignment.validate()?;
        let handoff = Handoff {
            assignment,
            nonce: Uuid::new_v4(),
        };
        self.state = State::Active(Box::new(Active {
            handoff: handoff.clone(),
            expires_at,
            verdict: None,
        }));
        Ok(handoff)
    }

    pub fn revoke(&mut self) {
        self.state = State::Idle;
    }

    /// Ignore late notifications for a different run of this thread.
    fn stop(&mut self, stopped: &Run) {
        let runs = match &self.state {
            State::Idle => return,
            State::Preparing(p) => [&p.worker, &p.reviewer],
            State::Active(active) => {
                let a = &active.handoff.assignment;
                [&a.worker, &a.reviewer]
            }
        };
        if runs.contains(&stopped) {
            self.revoke();
        }
    }

    /// Host notification independent of event delivery. Supply None if the
    /// observation is incomplete. Changes during preparation also cancel it.
    pub fn observe(&mut self, live: Option<&Assignment>) -> Result<(), Reject> {
        if let State::Active(active) = &self.state {
            if live == Some(&active.handoff.assignment) && Instant::now() < active.expires_at {
                return Ok(());
            }
        }
        self.revoke();
        Err(Reject::Revoked)
    }

    fn current(&mut self, live: Option<&Assignment>, nonce: Uuid) -> Result<&mut Active, Reject> {
        // An old callback may still carry its old snapshot. It cannot cancel
        // a newer reservation or challenge.
        let State::Active(active) = &self.state else {
            return Err(Reject::Revoked);
        };
        if nonce != active.handoff.nonce {
            return Err(Reject::WrongHandoff);
        }
        self.observe(live)?;
        match &mut self.state {
            State::Active(active) => Ok(active.as_mut()),
            _ => Err(Reject::Revoked),
        }
    }

    pub fn receive(&mut self, live: Option<&Assignment>, event: Event<'_>) -> Result<(), Reject> {
        let Event::Authenticated(review) = event else {
            if matches!(&self.state, State::Active(_)) {
                self.observe(live)?;
            }
            return Err(Reject::FormalReviewRequired);
        };
        let active = self.current(live, review.echo.nonce)?;
        let summary = &review.verdict.summary;
        if review.sender != active.handoff.assignment.reviewer
            || review.echo != active.handoff
            || summary.len() > 4096
            || summary.trim().is_empty()
            || summary.chars().any(|c| c.is_control() && c != '\n')
        {
            self.revoke();
            return Err(Reject::InvalidEvent);
        }
        if let Some(first) = &active.verdict {
            if first == &review.verdict {
                return Err(Reject::Replay);
            }
            self.revoke();
            return Err(Reject::Conflict);
        }
        active.verdict = Some(review.verdict.clone());
        Ok(())
    }

    fn take(&mut self, live: Option<&Assignment>, handoff: &Handoff) -> Result<Verdict, Reject> {
        let active = self.current(live, handoff.nonce)?;
        if &active.handoff != handoff {
            return Err(Reject::WrongHandoff);
        }
        let verdict = active.verdict.take().ok_or(Reject::Pending)?;
        self.revoke();
        Ok(verdict)
    }

    #[cfg(test)]
    fn with_proposal(
        &mut self,
        live: Option<&Assignment>,
        handoff: &Handoff,
        inspect: impl FnOnce(Proposal<'_>),
    ) -> Result<(), Reject> {
        let verdict = self.take(live, handoff)?;
        inspect(verdict.proposal(handoff));
        Ok(())
    }
}

impl Verdict {
    fn proposal<'a>(&'a self, handoff: &'a Handoff) -> Proposal<'a> {
        Proposal {
            id: handoff.assignment.worker.thread_id.to_string(),
            expected_sha: &handoff.assignment.source_revision,
            passed: self.passed,
            summary: &self.summary,
        }
    }
}

/// Provision once on a NEW, private shadow database. Never auto-create missing
/// tables at recovery. Keep terminal rows and generation fences across restart,
/// rollback and capacity pressure. No session strings, nonce values, verdicts,
/// summaries, artifacts, credentials or resumable capabilities are stored.
pub const JOURNAL_V1: &str = r#"
CREATE TABLE shadow_review_nonce_v1 (
    nonce TEXT PRIMARY KEY NOT NULL,
    slot TEXT NOT NULL,
    binding TEXT NOT NULL,
    phase TEXT NOT NULL CHECK(phase IN ('preparing','issued','received','consumed','revoked'))
) STRICT;
CREATE UNIQUE INDEX shadow_review_one_open_v1 ON shadow_review_nonce_v1(slot)
    WHERE phase IN ('preparing','issued','received');
CREATE TABLE shadow_review_epoch_v1 (
    slot TEXT NOT NULL,
    subject TEXT NOT NULL,
    generation INTEGER NOT NULL CHECK(generation > 0),
    binding TEXT NOT NULL,
    stopped INTEGER NOT NULL CHECK(stopped IN (0,1)),
    PRIMARY KEY(slot,subject)
) STRICT;
"#;

const RECOVER: &str = r#"
UPDATE shadow_review_nonce_v1 SET phase='revoked'
WHERE slot=?1 AND phase IN ('preparing','issued','received')
"#;

const INSERT_NONCE: &str = r#"
INSERT INTO shadow_review_nonce_v1(slot,nonce,binding,phase) VALUES(?1,?2,?3,?4)
"#;

const TRANSITION: &str = r#"
UPDATE shadow_review_nonce_v1 SET phase=?5
WHERE slot=?1 AND nonce=?2 AND binding=?3 AND phase=?4
"#;

// Same generation requires the exact same identity and session. Only a newer
// generation may replace a stopped run. A late Stop cannot retire a newer one.
const ADVANCE: &str = r#"
INSERT INTO shadow_review_epoch_v1 AS old(slot,subject,generation,binding,stopped)
VALUES(?1,?2,?3,?4,?5)
ON CONFLICT(slot,subject) DO UPDATE SET
    generation=excluded.generation, binding=excluded.binding, stopped=excluded.stopped
WHERE excluded.generation > old.generation OR
    (excluded.generation = old.generation AND excluded.binding = old.binding
     AND (old.stopped=0 OR excluded.stopped=1))
"#;

const RETIRE_HEAD: &str = r#"
INSERT INTO shadow_review_epoch_v1 AS old(slot,subject,generation,binding,stopped)
VALUES(?1,'refs',?2,'',1)
ON CONFLICT(slot,subject) DO UPDATE SET generation=excluded.generation, stopped=1
WHERE excluded.generation > old.generation OR
    (excluded.generation = old.generation AND old.stopped=0)
"#;

const CONFIRM: &str = r#"
SELECT EXISTS(SELECT 1 FROM shadow_review_epoch_v1
WHERE slot=?1 AND subject=?2 AND generation=?3 AND binding=?4 AND stopped=0)
"#;

// Private journal keys, separate from T202 plan bindings. Length framing
// preserves field boundaries even when an identifier contains punctuation.
fn fingerprint(tag: &str, fields: &[&str]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"council/cloud-review/v1");
    for s in std::iter::once(tag).chain(fields.iter().copied()) {
        hash.update((s.len() as u64).to_be_bytes());
        hash.update(s.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

impl Run {
    fn binding(&self) -> String {
        let provider = match self.provider {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
        };
        fingerprint("run", &[
            &self.project_id.to_string(), &self.thread_id.to_string(), &self.account_id,
            &self.principal, provider, &self.generation.to_string(), &self.session_id,
        ])
    }
}

impl Assignment {
    fn refs(&self) -> String {
        fingerprint("refs", &[
            &self.branch, &self.base_branch, &self.source_revision, &self.base_revision,
            &self.integration_candidate,
        ])
    }

    fn binding(&self) -> String {
        let mut hash = Sha256::new();
        for artifact in &self.artifacts {
            hash.update(fingerprint("artifact", &[
                &artifact.check_id, &artifact.id, &artifact.digest, &artifact.size_bytes.to_string(),
            ]).as_bytes());
        }
        fingerprint("assignment", &[
            &self.worker.binding(), &self.reviewer.binding(), &self.review_of.to_string(),
            &self.reviewer_profile, &self.require_cross_provider.to_string(),
            &self.trust_domain, &self.repository, &self.refs(), &self.head_generation.to_string(),
            &self.policy_revision, &self.plan_binding, &format!("{:x}", hash.finalize()),
        ])
    }
}

struct Mark {
    nonce: String,
    binding: String,
    phase: &'static str,
}

impl State {
    fn mark(&self) -> Option<Mark> {
        let (id, binding, phase) = match self {
            State::Idle => return None,
            State::Preparing(p) => (
                p.request,
                fingerprint("pair", &[&p.worker.binding(), &p.reviewer.binding()]),
                "preparing",
            ),
            State::Active(a) => (
                a.handoff.nonce,
                a.handoff.assignment.binding(),
                if a.verdict.is_some() { "received" } else { "issued" },
            ),
        };
        Some(Mark {
            nonce: fingerprint("nonce", &[&id.to_string()]),
            binding,
            phase,
        })
    }
}

impl From<rusqlite::Error> for Reject {
    fn from(_: rusqlite::Error) -> Self {
        Reject::Storage
    }
}

fn run_epoch(tx: &Transaction<'_>, key: &str, run: &Run, stop: bool) -> Result<bool, Reject> {
    Ok(tx.execute(
        ADVANCE,
        params![key, run.thread_id.to_string(), run.generation, run.binding(), stop],
    )? == 1)
}

// Confirm the pre-transition state, including before consumption moves it to
// Idle. Never repair a lost fence from an in-memory copy of an old challenge.
fn confirm(tx: &Transaction<'_>, key: &str, state: &State) -> Result<(), Reject> {
    let check = |subject: &str, generation: i64, binding: &str| -> Result<(), Reject> {
        let matches: bool = tx.query_row(
            CONFIRM,
            params![key, subject, generation, binding],
            |row| row.get(0),
        )?;
        if !matches {
            return Err(Reject::Storage);
        }
        Ok(())
    };
    let runs = match state {
        State::Idle => return Ok(()),
        State::Preparing(p) => [&p.worker, &p.reviewer],
        State::Active(a) => {
            let target = &a.handoff.assignment;
            check("refs", target.head_generation as i64, &target.refs())?;
            [&target.worker, &target.reviewer]
        }
    };
    for run in runs {
        check(&run.thread_id.to_string(), run.generation, &run.binding())?;
    }
    Ok(())
}

fn admit(tx: &Transaction<'_>, key: &str, state: &State) -> Result<bool, Reject> {
    let (worker, reviewer) = match state {
        State::Idle => return Ok(true),
        State::Preparing(p) => (&p.worker, &p.reviewer),
        State::Active(a) => {
            let target = &a.handoff.assignment;
            if tx.execute(
                ADVANCE,
                params![key, "refs", target.head_generation as i64, target.refs(), false],
            )? != 1 {
                return Ok(false);
            }
            (&target.worker, &target.reviewer)
        }
    };
    Ok(run_epoch(tx, key, worker, false)? && run_epoch(tx, key, reviewer, false)?)
}

/// Scope the journal like T225 Target.scope plus the target worker. The host
/// owns durable, monotonically increasing head generations, including rewinds.
/// Fan out Stops and ref changes to all affected slots under the registry lock.
pub struct Scope {
    pub project: Uuid,
    pub trust_domain: String,
    pub repository: String,
    pub worker: Uuid,
}

#[derive(Clone, Copy)]
enum Change<'a> {
    Update,
    Stop(&'a Run),
    RetireHead(i64),
    Consume,
}

/// Synchronous adapter for a trusted, exclusive SQLite writer. Enable durable
/// commits on a host-owned shadow DB. Never use Council's production store.
/// A storage error quarantines this handle. The host must also quarantine the
/// scope across crashes. Independently verify continuity before opening the
/// journal, reconcile uncertain commits and redeliver pending Stops and ref
/// changes before admitting new work. SQLite cannot detect a restored snapshot.
/// Missing storage or unreliable tracking requires the existing formal path.
pub struct ReviewHost<'db> {
    db: &'db mut Connection,
    scope: Scope,
    key: String,
    slot: ReviewSlot,
    quarantined: bool,
}

impl<'db> ReviewHost<'db> {
    /// Never deserialize an authenticated event or resume a pre-crash deadline.
    /// Retire even received but undelivered work. Require a fresh assignment.
    pub fn recover(db: &'db mut Connection, scope: Scope) -> Result<Self, Reject> {
        if scope.project.is_nil() || scope.worker.is_nil()
            || !token(&scope.trust_domain) || !repository(&scope.repository)
        {
            return Err(Reject::InvalidTarget);
        }
        let key = fingerprint("slot", &[
            &scope.project.to_string(), &scope.trust_domain, &scope.repository,
            &scope.worker.to_string(),
        ]);
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.prepare(
            "SELECT slot, subject, generation, binding, stopped FROM shadow_review_epoch_v1",
        )?;
        tx.execute(RECOVER, [&key])?;
        tx.commit()?;
        Ok(Self {
            db,
            scope,
            key,
            slot: ReviewSlot::default(),
            quarantined: false,
        })
    }

    /// All successful transitions and all invalidations commit before returning.
    /// Compare the previous nonce, assignment and phase even on the consume path.
    fn update<T>(
        &mut self,
        change: Change<'_>,
        edit: impl FnOnce(&mut ReviewSlot) -> Result<T, Reject>,
    ) -> Result<T, Reject> {
        if self.quarantined {
            return Err(Reject::Storage);
        }
        self.quarantined = true;
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let before = self.slot.state.mark();
        let key = self.key.as_str();
        confirm(&tx, key, &self.slot.state)?;
        let mut result = match change {
            Change::Stop(run) if !run_epoch(&tx, key, run, true)? => Err(Reject::Revoked),
            Change::RetireHead(n) if tx.execute(RETIRE_HEAD, params![key, n])? == 0 => {
                Err(Reject::Revoked)
            }
            _ => edit(&mut self.slot),
        };
        let mut after = self.slot.state.mark();
        let same = matches!((&before, &after), (Some(b), Some(a)) if b.nonce == a.nonce);
        if (!same || matches!(change, Change::Stop(_))) && !admit(&tx, key, &self.slot.state)? {
            self.slot.revoke();
            result = Err(Reject::Revoked);
            after = None;
        }
        if let Some(old) = before {
            let phase = match &after {
                Some(next) if same && old.binding != next.binding => return Err(Reject::Storage),
                Some(next) if same => next.phase,
                None if matches!(change, Change::Consume) && result.is_ok() => "consumed",
                _ => "revoked",
            };
            let changed = tx.execute(
                TRANSITION,
                params![key, old.nonce, old.binding, old.phase, phase],
            )?;
            if changed != 1 {
                return Err(Reject::Storage);
            }
        }
        if let Some(next) = after.filter(|_| !same) {
            let inserted = tx.execute(
                INSERT_NONCE,
                params![key, next.nonce, next.binding, next.phase],
            )?;
            if inserted != 1 {
                return Err(Reject::Storage);
            }
        }
        tx.commit()?;
        self.quarantined = false;
        result
    }

    pub fn reserve(
        &mut self,
        worker: &Run,
        reviewer: &Run,
        expires_at: Instant,
    ) -> Result<Uuid, Reject> {
        let scoped = worker.project_id == self.scope.project && worker.thread_id == self.scope.worker;
        self.update(Change::Update, |slot| {
            if !scoped {
                slot.revoke();
                return Err(Reject::Ineligible);
            }
            slot.reserve(worker, reviewer, expires_at)
        })
    }

    pub fn issue(&mut self, request: Uuid, live: Option<Assignment>) -> Result<Handoff, Reject> {
        let live = live.filter(|a| {
            a.trust_domain == self.scope.trust_domain && a.repository == self.scope.repository
        });
        self.update(Change::Update, |slot| slot.issue(request, live))
    }

    pub fn stop(&mut self, run: &Run) -> Result<(), Reject> {
        if !run.valid() || run.project_id != self.scope.project {
            return Err(Reject::Ineligible);
        }
        self.update(Change::Stop(run), |slot| {
            slot.stop(run);
            Ok(())
        })
    }

    /// Invalidate through the last superseded generation, even during lookup.
    pub fn retire_head(&mut self, through: u64) -> Result<(), Reject> {
        if !(1..=i64::MAX as u64).contains(&through) {
            return Err(Reject::InvalidTarget);
        }
        self.update(Change::RetireHead(through as i64), |slot| {
            slot.revoke();
            Ok(())
        })
    }

    pub fn revoke(&mut self) -> Result<(), Reject> {
        self.update(Change::Update, |slot| {
            slot.revoke();
            Ok(())
        })
    }

    pub fn observe(&mut self, live: Option<&Assignment>) -> Result<(), Reject> {
        self.update(Change::Update, |slot| slot.observe(live))
    }

    pub fn receive(&mut self, live: Option<&Assignment>, event: Event<'_>) -> Result<(), Reject> {
        self.update(Change::Update, |slot| slot.receive(live, event))
    }

    /// Inspect the four record_review arguments synchronously. No tool call,
    /// grant or vote. Consumption commits even if delivery subsequently fails.
    pub fn with_proposal(
        &mut self,
        live: Option<&Assignment>,
        handoff: &Handoff,
        inspect: impl FnOnce(&Assignment, Proposal<'_>),
    ) -> Result<(), Reject> {
        let (verdict, expires_at) = self.update(Change::Consume, |slot| {
            let State::Active(active) = &slot.state else {
                return Err(Reject::Revoked);
            };
            let expires_at = active.expires_at;
            Ok((slot.take(live, handoff)?, expires_at))
        })?;
        if Instant::now() >= expires_at {
            return Err(Reject::Revoked);
        }
        inspect(&handoff.assignment, verdict.proposal(handoff));
        Ok(())
    }

    /// T225 eligibility.rs 1ef457e5. Project the assignment into Target inside
    /// this callback (use canonical UUID text for project). Recheck Host under
    /// the same lock. T225 owns its own independent checkpoints, reviews and
    /// failure journal. No storage error or advisory is a ConfirmedFailure.
    pub fn with_eligibility(
        &mut self,
        live: Option<&Assignment>,
        handoff: &Handoff,
        inspect: impl FnOnce(Advisory<'_>),
    ) -> Result<(), Reject> {
        self.with_proposal(live, handoff, |target, p| {
            inspect(Advisory {
                target,
                id: &p.id,
                expected_sha: p.expected_sha,
                passed: p.passed,
            });
        })
    }
}

/// Borrowed projection for eligibility::Proposal only. No summary or nonce.
pub struct Advisory<'a> {
    pub target: &'a Assignment,
    pub id: &'a str,
    pub expected_sha: &'a str,
    pub passed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Barrier, Mutex};
    use std::time::Duration;

    // T199 mock/message.txt after message.build, including the final LF.
    const DIGEST: &str = "sha256:3b09aeb6f5f5336beb205d7f720371bc927cd46c21922e334d47ba264acb5ba4";

    fn assignment() -> Assignment {
        let run = |id, provider| Run {
            project_id: Uuid::from_u128(1),
            thread_id: Uuid::from_u128(id),
            account_id: format!("account-{id}"),
            principal: format!("principal-{id}"),
            provider,
            generation: 7,
            session_id: format!("session-{id}"),
        };
        let worker = run(2, Provider::Codex);
        Assignment {
            review_of: worker.thread_id,
            worker,
            reviewer: run(3, Provider::Claude),
            reviewer_profile: "read_only".into(),
            require_cross_provider: true,
            repository: "example/message".into(),
            trust_domain: "fixture".into(),
            head_generation: 4,
            plan_binding: format!("sha256:{}", "2".repeat(64)),
            branch: "codex/topic".into(),
            base_branch: "main".into(),
            source_revision: "a".repeat(40),
            base_revision: "b".repeat(40),
            integration_candidate: "c".repeat(40),
            policy_revision: format!("sha256:{}", "1".repeat(64)),
            artifacts: vec![
                Artifact::verify("message.build", "message.upper", DIGEST, 6, b"HELLO\n").unwrap(),
            ],
        }
    }

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    fn replace(slot: &mut ReviewSlot, live: &Assignment) -> Result<Handoff, Reject> {
        let request = slot.reserve(&live.worker, &live.reviewer, deadline())?;
        slot.issue(request, Some(live.clone()))
    }

    // Only the test fixture can produce a simulated authenticated response.
    fn fixture() -> (ReviewSlot, Assignment, AuthenticatedReview) {
        let mut slot = ReviewSlot::default();
        let live = assignment();
        let echo = replace(&mut slot, &live).unwrap();
        let event = AuthenticatedReview {
            sender: live.reviewer.clone(),
            echo,
            verdict: Verdict {
                passed: true,
                summary: "Checked the generated message".into(),
            },
        };
        (slot, live, event)
    }

    #[test]
    fn rejects_self_review_aliases_and_ineligible_assignments() {
        let changes: &[fn(&mut Assignment)] = &[
            |a| a.reviewer.thread_id = a.worker.thread_id,
            |a| a.reviewer.account_id = a.worker.account_id.clone(),
            |a| a.reviewer.principal = a.worker.principal.clone(),
            |a| a.reviewer.session_id = a.worker.session_id.clone(),
            |a| a.reviewer.project_id = Uuid::from_u128(9),
            |a| a.reviewer.provider = a.worker.provider,
            |a| a.reviewer_profile = "edit_in_worktree".into(),
            |a| a.review_of = a.reviewer.thread_id,
            |a| a.worker.principal.clear(),
            |a| a.reviewer.principal.clear(),
            |a| a.reviewer.generation = 0,
            |a| a.worker.session_id = " ".into(),
        ];
        for change in changes {
            let mut a = assignment();
            change(&mut a);
            assert_eq!(a.validate(), Err(Reject::Ineligible));
        }
        let mut a = assignment();
        a.require_cross_provider = false;
        a.reviewer.provider = a.worker.provider;
        assert_eq!(a.validate(), Ok(()));
    }

    #[test]
    fn rejects_ambiguous_targets_and_unverified_artifacts() {
        let changes: &[fn(&mut Assignment)] = &[
            |a| a.repository = "example/../other".into(),
            |a| a.branch = "topic..main".into(),
            |a| a.base_branch = a.branch.clone(),
            |a| a.source_revision = "A".repeat(40),
            |a| a.source_revision = "a".repeat(64),
            |a| a.base_revision.truncate(7),
            |a| a.integration_candidate = "0".repeat(40),
            |a| a.policy_revision = "1".repeat(64),
        ];
        for change in changes {
            let mut a = assignment();
            change(&mut a);
            assert_eq!(a.validate(), Err(Reject::InvalidTarget));
        }
        for (size, bytes) in [(5, b"HELLO\n"), (6, b"OTHER\n")] {
            let bad = Artifact::verify("message.build", "message.upper", DIGEST, size, bytes);
            assert_eq!(bad.err(), Some(Reject::InvalidArtifact));
        }
        let mut a = assignment();
        a.artifacts.push(a.artifacts[0].clone());
        assert_eq!(a.validate(), Err(Reject::InvalidArtifact));
    }

    #[test]
    fn advisory_cannot_supply_a_verdict_even_with_a_live_handoff() {
        let (mut slot, live, event) = fixture();
        assert_eq!(
            slot.receive(Some(&live), Event::Advisory),
            Err(Reject::FormalReviewRequired)
        );
        assert_eq!(
            slot.with_proposal(Some(&live), &event.echo, |_| panic!()),
            Err(Reject::Pending)
        );
    }

    #[test]
    fn sender_is_independent_of_an_exact_echo() {
        let changes: &[fn(&mut Run)] = &[
            |r| r.project_id = Uuid::from_u128(9),
            |r| r.thread_id = Uuid::from_u128(9),
            |r| r.principal.push('x'),
            |r| r.account_id.push('x'),
            |r| r.provider = Provider::Codex,
            |r| r.generation += 1,
            |r| r.session_id.push('x'),
        ];
        for change in changes {
            let (mut slot, live, mut event) = fixture();
            change(&mut event.sender);
            assert_eq!(
                slot.receive(Some(&live), Event::Authenticated(&event)),
                Err(Reject::InvalidEvent)
            );
        }
    }

    #[test]
    fn exact_evidence_at_receipt_and_again_at_proposal() {
        let changes: &[fn(&mut Assignment)] = &[
            |a| a.worker.project_id = Uuid::from_u128(9),
            |a| a.worker.thread_id = Uuid::from_u128(9),
            |a| a.worker.principal.push('x'),
            |a| a.worker.generation += 1,
            |a| a.worker.session_id.push('x'),
            |a| a.reviewer.account_id.push('x'),
            |a| a.reviewer.generation += 1,
            |a| a.reviewer.session_id.push('x'),
            |a| a.require_cross_provider = false,
            |a| a.repository.push('x'),
            |a| a.trust_domain.push('x'),
            |a| a.head_generation += 1,
            |a| a.plan_binding = format!("sha256:{}", "3".repeat(64)),
            |a| a.branch.push('x'),
            |a| a.base_branch.push('x'),
            |a| a.source_revision = "d".repeat(40),
            |a| a.base_revision = "e".repeat(40),
            |a| a.integration_candidate = "f".repeat(40),
            |a| a.policy_revision = format!("sha256:{}", "2".repeat(64)),
            |a| a.artifacts[0].check_id.push('x'),
            |a| a.artifacts[0].id.push('x'),
            |a| a.artifacts[0].digest = a.policy_revision.clone(),
            |a| a.artifacts[0].size_bytes += 1,
            |a| a.artifacts.clear(),
        ];
        for change in changes {
            let (mut slot, live, mut event) = fixture();
            change(&mut event.echo.assignment);
            assert_eq!(
                slot.receive(Some(&live), Event::Authenticated(&event)),
                Err(Reject::InvalidEvent)
            );

            let (mut slot, live, event) = fixture();
            slot.receive(Some(&live), Event::Authenticated(&event)).unwrap();
            let mut moved = live.clone();
            change(&mut moved);
            assert_eq!(
                slot.with_proposal(Some(&moved), &event.echo, |_| panic!()),
                Err(Reject::Revoked)
            );
            assert_eq!(slot.observe(Some(&live)), Err(Reject::Revoked));
        }
    }

    #[test]
    fn pass_and_failure_map_once_to_the_target_worker_and_inspected_head() {
        for passed in [false, true] {
            let (mut slot, live, mut event) = fixture();
            event.verdict.passed = passed;
            let receive = |s: &mut ReviewSlot| s.receive(Some(&live), Event::Authenticated(&event));
            receive(&mut slot).unwrap();
            assert_eq!(receive(&mut slot), Err(Reject::Replay));
            let mut calls = 0;
            slot.with_proposal(Some(&live), &event.echo, |args| {
                calls += 1;
                assert_eq!(args.id, live.worker.thread_id.to_string());
                assert_eq!(args.expected_sha, live.source_revision.as_str());
                assert_eq!(args.passed, passed);
                assert_eq!(args.summary, event.verdict.summary.as_str());
            })
            .unwrap();
            assert_eq!(calls, 1);
            assert_eq!(receive(&mut slot), Err(Reject::Revoked));
            assert_eq!(
                slot.with_proposal(Some(&live), &event.echo, |_| panic!()),
                Err(Reject::Revoked)
            );
        }
    }

    #[test]
    fn conflicting_or_malformed_replacement_never_exposes_an_older_pass() {
        for summary in ["Different verdict".into(), " ".into(), "x\0".into(), "x".repeat(4097)] {
            let (mut slot, live, mut event) = fixture();
            slot.receive(Some(&live), Event::Authenticated(&event)).unwrap();
            event.verdict.passed = false;
            event.verdict.summary = summary;
            assert!(matches!(
                slot.receive(Some(&live), Event::Authenticated(&event)),
                Err(Reject::Conflict | Reject::InvalidEvent)
            ));
            assert_eq!(slot.observe(Some(&live)), Err(Reject::Revoked));
        }
    }

    #[test]
    fn superseded_nonce_cannot_deliver_or_consume_the_next_result() {
        let (mut slot, live, mut event) = fixture();
        slot.receive(Some(&live), Event::Authenticated(&event)).unwrap();
        let old = event.echo.clone();
        let next = replace(&mut slot, &live).unwrap();
        assert_ne!(old.nonce, next.nonce);
        assert_eq!(
            slot.receive(Some(&live), Event::Authenticated(&event)),
            Err(Reject::WrongHandoff)
        );
        event.echo = next;
        event.verdict.passed = false;
        slot.receive(Some(&live), Event::Authenticated(&event)).unwrap();
        assert_eq!(
            slot.with_proposal(Some(&live), &old, |_| panic!()),
            Err(Reject::WrongHandoff)
        );
        slot.with_proposal(Some(&live), &event.echo, |p| assert!(!p.passed)).unwrap();
    }

    #[test]
    fn lost_observation_expiry_or_invalid_reassignment_retires_results() {
        for case in 0..3 {
            let (mut slot, live, event) = fixture();
            slot.receive(Some(&live), Event::Authenticated(&event)).unwrap();
            match case {
                0 => assert_eq!(slot.observe(None), Err(Reject::Revoked)),
                1 => {
                    let State::Active(active) = &mut slot.state else { panic!() };
                    active.expires_at = Instant::now();
                }
                _ => {
                    let mut bad = live.clone();
                    bad.reviewer_profile.clear();
                    assert_eq!(replace(&mut slot, &bad).err(), Some(Reject::Ineligible));
                }
            }
            assert_eq!(
                slot.with_proposal(Some(&live), &event.echo, |_| panic!()),
                Err(Reject::Revoked)
            );
        }
    }

    #[test]
    fn delayed_evidence_cannot_restart_or_replace_a_run() {
        let mut slot = ReviewSlot::default();
        let live = assignment();
        let reserve = |s: &mut ReviewSlot| {
            s.reserve(&live.worker, &live.reviewer, deadline()).unwrap()
        };
        let stopped = reserve(&mut slot);
        slot.stop(&live.reviewer);
        assert_eq!(slot.issue(stopped, Some(live.clone())).err(), Some(Reject::Revoked));

        let moved = reserve(&mut slot);
        slot.observe(None).unwrap_err();
        assert_eq!(slot.issue(moved, Some(live.clone())).err(), Some(Reject::Revoked));

        let changed = reserve(&mut slot);
        let mut resumed = live.clone();
        resumed.worker.generation += 1;
        assert_eq!(slot.issue(changed, Some(resumed)).err(), Some(Reject::Revoked));

        let old = reserve(&mut slot);
        let latest = reserve(&mut slot);
        assert_eq!(slot.issue(old, None).err(), Some(Reject::WrongHandoff));
        slot.issue(latest, Some(live.clone())).unwrap();
        assert_eq!(slot.issue(latest, None).err(), Some(Reject::Revoked));
        slot.observe(Some(&live)).unwrap();
    }

    #[test]
    fn stop_before_or_after_receipt_fences_both_runs_but_ignores_old_stop() {
        for received in [false, true] {
            let (mut slot, live, event) = fixture();
            let run = if received { &live.reviewer } else { &live.worker };
            let mut old = run.clone();
            old.generation -= 1;
            slot.stop(&old);
            slot.observe(Some(&live)).unwrap();
            if received {
                slot.receive(Some(&live), Event::Authenticated(&event)).unwrap();
            }
            slot.stop(run);
            assert_eq!(
                slot.receive(Some(&live), Event::Authenticated(&event)),
                Err(Reject::Revoked)
            );
            assert_eq!(
                slot.with_proposal(Some(&live), &event.echo, |_| panic!()),
                Err(Reject::Revoked)
            );
        }
    }

    #[test]
    fn concurrent_replay_has_only_one_winner() {
        let (slot, live, event) = fixture();
        let slot = Mutex::new(slot);
        let barrier = Barrier::new(2);
        let deliver = || {
            barrier.wait();
            slot.lock().unwrap().receive(Some(&live), Event::Authenticated(&event))
        };
        std::thread::scope(|scope| {
            let other = scope.spawn(&deliver);
            let first = deliver();
            let second = other.join().unwrap();
            assert!(matches!(
                (first, second),
                (Ok(()), Err(Reject::Replay)) | (Err(Reject::Replay), Ok(()))
            ));
        });
    }

    #[test]
    fn head_change_racing_delivery_cannot_survive_a_rewind() {
        let (slot, live, event) = fixture();
        let slot = Mutex::new(slot);
        let barrier = Barrier::new(2);
        let mut moved = live.clone();
        moved.source_revision = "d".repeat(40);
        std::thread::scope(|scope| {
            let delivery = scope.spawn(|| {
                barrier.wait();
                slot.lock().unwrap().receive(Some(&live), Event::Authenticated(&event))
            });
            barrier.wait();
            assert_eq!(slot.lock().unwrap().observe(Some(&moved)), Err(Reject::Revoked));
            assert!(matches!(delivery.join().unwrap(), Ok(()) | Err(Reject::Revoked)));
        });
        assert_eq!(
            slot.into_inner().unwrap().with_proposal(Some(&live), &event.echo, |_| panic!()),
            Err(Reject::Revoked)
        );
    }

    fn journal() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(JOURNAL_V1).unwrap();
        db
    }

    fn scope(a: &Assignment) -> Scope {
        Scope {
            project: a.worker.project_id,
            trust_domain: a.trust_domain.clone(),
            repository: a.repository.clone(),
            worker: a.worker.thread_id,
        }
    }

    fn offer(host: &mut ReviewHost<'_>, live: &Assignment) -> Result<AuthenticatedReview, Reject> {
        let request = host.reserve(&live.worker, &live.reviewer, deadline())?;
        Ok(AuthenticatedReview {
            sender: live.reviewer.clone(),
            echo: host.issue(request, Some(live.clone()))?,
            verdict: Verdict {
                passed: true,
                summary: "Synthetic advisory review".into(),
            },
        })
    }

    fn phase(db: &Connection, echo: &Handoff) -> String {
        let key = fingerprint("nonce", &[&echo.nonce.to_string()]);
        db.query_row(
            "SELECT phase FROM shadow_review_nonce_v1 WHERE nonce=?1",
            [key],
            |row| row.get(0),
        )
        .unwrap()
    }

    #[test]
    fn journal_restart_retires_preparation_issued_and_received() {
        let a = assignment();
        let mut db = journal();
        let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
        let request = host.reserve(&a.worker, &a.reviewer, deadline()).unwrap();
        drop(host);
        let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
        assert_eq!(host.issue(request, Some(a.clone())).err(), Some(Reject::Revoked));
        drop(host);

        for received in [false, true] {
            let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
            let event = offer(&mut host, &a).unwrap();
            if received {
                host.receive(Some(&a), Event::Authenticated(&event)).unwrap();
            }
            drop(host);
            let mut restarted = ReviewHost::recover(&mut db, scope(&a)).unwrap();
            assert_eq!(phase(restarted.db, &event.echo), "revoked");
            assert_eq!(
                restarted.receive(Some(&a), Event::Authenticated(&event)),
                Err(Reject::Revoked)
            );
            assert_eq!(
                restarted.with_proposal(Some(&a), &event.echo, |_, _| panic!()),
                Err(Reject::Revoked)
            );
            let fresh = offer(&mut restarted, &a).unwrap();
            assert_ne!(event.echo.nonce, fresh.echo.nonce);
            assert_eq!(
                restarted.receive(Some(&a), Event::Authenticated(&event)),
                Err(Reject::WrongHandoff)
            );
            restarted.observe(Some(&a)).unwrap();
        }
    }

    #[test]
    fn journal_duplicate_and_failed_delivery_consume_only_once() {
        let mut db = journal();
        let live = assignment();
        let mut host = ReviewHost::recover(&mut db, scope(&live)).unwrap();
        let mut event = offer(&mut host, &live).unwrap();
        event.verdict.passed = false;
        let receive = |h: &mut ReviewHost<'_>| h.receive(Some(&live), Event::Authenticated(&event));
        receive(&mut host).unwrap();
        assert_eq!(receive(&mut host), Err(Reject::Replay));
        let mut calls = 0;
        host.with_eligibility(Some(&live), &event.echo, |p| {
            calls += 1;
            assert!(p.target == &live);
            assert_eq!(p.id, live.worker.thread_id.to_string().as_str());
            assert_eq!(p.expected_sha, live.source_revision.as_str());
            assert!(!p.passed);
            // Simulate a downstream observer that did not save its prediction.
        })
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(phase(host.db, &event.echo), "consumed");
        drop(host);
        let mut restarted = ReviewHost::recover(&mut db, scope(&live)).unwrap();
        assert_eq!(receive(&mut restarted), Err(Reject::Revoked));
        assert_eq!(
            restarted.with_proposal(Some(&live), &event.echo, |_, _| panic!()),
            Err(Reject::Revoked)
        );
        assert_eq!(phase(restarted.db, &event.echo), "consumed");
    }

    #[test]
    fn journal_stop_is_scoped_to_run_session_and_generation_after_restart() {
        for worker in [false, true] {
            let mut db = journal();
            let mut a = assignment();
            let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
            let event = offer(&mut host, &a).unwrap();
            host.receive(Some(&a), Event::Authenticated(&event)).unwrap();
            let stopped = if worker { a.worker.clone() } else { a.reviewer.clone() };
            let mut stale = stopped.clone();
            stale.session_id.push('x');
            assert_eq!(host.stop(&stale), Err(Reject::Revoked));
            host.observe(Some(&a)).unwrap();
            host.stop(&stopped).unwrap();
            host.stop(&stopped).unwrap();
            drop(host);

            let mut other = a.clone();
            other.trust_domain.push('x');
            let mut separate = ReviewHost::recover(&mut db, scope(&other)).unwrap();
            offer(&mut separate, &other).unwrap();
            drop(separate);

            let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
            assert_eq!(phase(host.db, &event.echo), "revoked");
            assert_eq!(offer(&mut host, &a).err(), Some(Reject::Revoked));
            let run = if worker { &mut a.worker } else { &mut a.reviewer };
            run.session_id.push('x');
            assert_eq!(offer(&mut host, &a).err(), Some(Reject::Revoked));
            let run = if worker { &mut a.worker } else { &mut a.reviewer };
            run.generation += 1;
            offer(&mut host, &a).unwrap();
            assert_eq!(host.stop(&stopped), Err(Reject::Revoked));
            host.observe(Some(&a)).unwrap();
        }
    }

    #[test]
    fn journal_rewind_needs_a_new_head_generation_and_the_exact_plan() {
        let mut db = journal();
        let mut a = assignment();
        let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
        let event = offer(&mut host, &a).unwrap();
        host.retire_head(a.head_generation).unwrap();
        drop(host);

        let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
        assert_eq!(offer(&mut host, &a).err(), Some(Reject::Revoked));
        let request = host.reserve(&a.worker, &a.reviewer, deadline()).unwrap();
        assert_eq!(host.retire_head(a.head_generation), Err(Reject::Revoked));
        a.head_generation += 1;
        let new = host.issue(request, Some(a.clone())).unwrap();
        assert_ne!(new.nonce, event.echo.nonce);
        let mut changed = a.clone();
        changed.plan_binding = format!("sha256:{}", "3".repeat(64));
        assert_eq!(host.observe(Some(&changed)), Err(Reject::Revoked));
        assert_eq!(phase(host.db, &new), "revoked");
        a.source_revision = "d".repeat(40);
        assert_eq!(offer(&mut host, &a).err(), Some(Reject::Revoked));
    }

    #[test]
    fn journal_commit_failure_quarantines_and_never_calls_the_observer() {
        for failing_phase in ["received", "consumed"] {
            let mut db = journal();
            // A deferred foreign-key violation fails COMMIT, after successful UPDATE.
            db.execute_batch(&format!(
                "PRAGMA foreign_keys=ON;
                 CREATE TABLE parent(id INTEGER PRIMARY KEY);
                 CREATE TABLE fault(id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);
                 CREATE TRIGGER fail_commit AFTER UPDATE ON shadow_review_nonce_v1
                 WHEN NEW.phase='{failing_phase}' BEGIN INSERT INTO fault VALUES(1); END;"
            ))
            .unwrap();
            let a = assignment();
            let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
            let event = offer(&mut host, &a).unwrap();
            let result = host.receive(Some(&a), Event::Authenticated(&event));
            if failing_phase == "received" {
                assert_eq!(result, Err(Reject::Storage));
            } else {
                result.unwrap();
            }
            assert_eq!(
                host.with_proposal(Some(&a), &event.echo, |_, _| panic!()),
                Err(Reject::Storage)
            );
            assert_eq!(host.observe(Some(&a)), Err(Reject::Storage));
            drop(host);
            let mut restarted = ReviewHost::recover(&mut db, scope(&a)).unwrap();
            assert_eq!(phase(restarted.db, &event.echo), "revoked");
            assert_eq!(
                restarted.receive(Some(&a), Event::Authenticated(&event)),
                Err(Reject::Revoked)
            );
        }
    }

    #[test]
    fn journal_failed_stop_requires_redelivery_before_new_work() {
        let mut db = journal();
        let a = assignment();
        let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
        let event = offer(&mut host, &a).unwrap();
        host.receive(Some(&a), Event::Authenticated(&event)).unwrap();
        host.db.execute_batch(
            "CREATE TEMP TRIGGER reject_stop BEFORE UPDATE ON shadow_review_epoch_v1
             WHEN NEW.stopped=1 BEGIN SELECT RAISE(ABORT, 'fixture'); END;"
        ).unwrap();
        assert_eq!(host.stop(&a.reviewer), Err(Reject::Storage));
        assert_eq!(
            host.with_eligibility(Some(&a), &event.echo, |_| panic!()),
            Err(Reject::Storage)
        );
        drop(host);
        db.execute_batch("DROP TRIGGER reject_stop").unwrap();
        let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
        host.stop(&a.reviewer).unwrap();
        assert_eq!(phase(host.db, &event.echo), "revoked");
        assert_eq!(offer(&mut host, &a).err(), Some(Reject::Revoked));
    }

    #[test]
    fn journal_missing_storage_or_changed_fence_never_yields_a_proposal() {
        let mut db = Connection::open_in_memory().unwrap();
        let a = assignment();
        assert_eq!(ReviewHost::recover(&mut db, scope(&a)).err(), Some(Reject::Storage));
        db.execute_batch(JOURNAL_V1).unwrap();
        let mut host = ReviewHost::recover(&mut db, scope(&a)).unwrap();
        let event = offer(&mut host, &a).unwrap();
        host.receive(Some(&a), Event::Authenticated(&event)).unwrap();
        host.db.execute("UPDATE shadow_review_epoch_v1 SET stopped=1", []).unwrap();
        assert_eq!(
            host.with_proposal(Some(&a), &event.echo, |_, _| panic!()),
            Err(Reject::Storage)
        );
    }
}
