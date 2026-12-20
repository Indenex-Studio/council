//! Shadow-only execution receipts. T199 8190d326, T202 9860ec13.
//!
//! No live transport, registration, worker trust, signing, approval or CI changes.
//! Only the test harness supplies a Host. Keep it private until an independent
//! executor can enforce the contract below, including durable challenge consumption.
//! Rollback is to discard this session and its observations. Never cache its authority.
//!
//! T202 takes the original result bytes and, only inside handoff, the four
//! Attestation fields keyed by check_id. Supply current plan, Inputs, scope,
//! generation, time and scoped artifact bytes independently. Leave approval absent.
//! T202 owns graph validation, evaluation, cache costs and decisions.

use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::process::ExitStatus;

const DOCUMENT: usize = 1 << 20;
const CAPTURE: usize = 8 << 20;
const RUNS: usize = 4096;
const ENTRIES: usize = 4096;

type Components = BTreeMap<String, String>;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Unavailable,
    Mismatch,
    Stale,
    Replay,
    Interrupted,
    Corrupt,
    Limit,
}

/// Untrusted selectors. No result, executable, policy, timestamps or trust flags.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub project: &'a str,
    pub trust_domain: &'a str,
    pub head_generation: u64,
    pub plan: &'a [u8],
    pub check_id: &'a str,
}

// This is the host's identification of the execution, also observed at completion.
// The challenge is independent of the public run ID. Neither authenticates anyone.
#[derive(Clone, PartialEq, Eq)]
struct Run {
    project: String,
    trust_domain: String,
    head_generation: u64,
    plan_binding: String,
    check_id: String,
    executor: String,
    run_id: String,
    challenge: [u8; 32],
    platform: String,
    recipe_version: String,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
struct Inputs<T> {
    source_tree: T,
    dependencies: T,
    environment: T,
    toolchain: T,
    flags: T,
    recipe: T,
}

impl<T> Inputs<T> {
    fn fields(&self) -> [&T; 6] {
        [
            &self.source_tree,
            &self.dependencies,
            &self.environment,
            &self.toolchain,
            &self.flags,
            &self.recipe,
        ]
    }
}

impl Inputs<Vec<u8>> {
    fn measure(&self) -> Inputs<String> {
        Inputs {
            source_tree: sha(&self.source_tree),
            dependencies: sha(&self.dependencies),
            environment: sha(&self.environment),
            toolchain: sha(&self.toolchain),
            flags: sha(&self.flags),
            recipe: sha(&self.recipe),
        }
    }
}

/// Independent immutable snapshot. The host pins a reviewed recipe by content
/// (expected.recipe) and policy by content, never by a mutable ref or worker path.
#[derive(Clone, PartialEq, Eq)]
struct Grant {
    run: Run,
    policy_revision: String,
    expected: Inputs<String>,
    dependencies: Components,
    issued_ms: u64,
    expires_ms: u64,
}

struct Completion {
    run: Run,
    policy: Vec<u8>,
    // Complete measured manifests for the actual invocation, including external
    // dependencies, direct prerequisite bytes, environment and executed recipe.
    actual: Inputs<Vec<u8>>,
    dependencies: Components,
    status: ExitStatus,
    artifacts: Vec<(String, Vec<u8>)>,
    log: Vec<u8>,
}

/// Private capability, never implement using worker reports or repository files.
/// Enforce limits before allocation. Missing measurements, loss of isolation,
/// cancellation, timeout, incomplete capture or unreliable time must return None.
trait Host {
    /// Latest independently authorized run and trusted Unix milliseconds. Check
    /// revocation, immutable pins and current validated plan on EVERY read.
    /// Advance head_generation on every move, even if a previous head returns.
    fn current(&self) -> Option<(&Grant, u64)>;

    /// Atomically revalidate and permanently spend the challenge and run ID
    /// before launch, including across host restarts. Execute the pinned recipe
    /// in isolation. Bind the actual runner and measurements to this same run.
    fn claim_and_run(&mut self, grant: &Grant) -> Option<Completion>;

    /// Independent immutable read by run and artifact ID (None for the log).
    /// Reject data longer than size. Never resolve a path supplied by a worker.
    fn read(&self, run: &Run, id: Option<&str>, size: usize) -> Option<Vec<u8>>;
}

fn sha(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

// Exactly T202 Scope::binding, including the original document's whitespace.
fn binding(project: &str, domain: &str, bytes: &[u8]) -> String {
    sha(json!([project, domain, sha(bytes)]).to_string().as_bytes())
}

fn token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 256 && !s.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn hex(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) && s.bytes().any(|b| b != b'0')
}

fn digest(s: &str) -> bool {
    s.strip_prefix("sha256:").is_some_and(|s| s.len() == 64 && hex(s))
}

// Only decode an exact match to the host's prevalidated v1 plan.
// Derived structs reject duplicate members.
// Selection and dependency graph validity belong to the independent planner.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    schema_version: u64,
    repository: String,
    source_revision: String,
    base_revision: String,
    integration_candidate: String,
    policy_revision: String,
    required_checks: Vec<Check>,
    exclusions: Vec<Exclusion>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    check_id: String,
    input_fingerprint: String,
    recipe_version: String,
    platform: String,
    dependencies: Vec<String>,
    required_artifacts: Vec<String>,
    selection_reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exclusion {
    check_id: String,
    reason: String,
}

impl Grant {
    fn select(&self, request: Request<'_>) -> Result<(Plan, Check), Error> {
        let r = &self.run;
        if request.plan.len() > DOCUMENT {
            return Err(Error::Limit);
        }
        if request.project != r.project
            || request.trust_domain != r.trust_domain
            || request.head_generation != r.head_generation
            || request.check_id != r.check_id
            || r.plan_binding != binding(&r.project, &r.trust_domain, request.plan)
            || r.challenge == [0; 32]
            || ![
                &r.project,
                &r.trust_domain,
                &r.check_id,
                &r.executor,
                &r.run_id,
                &r.platform,
                &r.recipe_version,
            ]
            .iter()
            .all(|s| token(s))
            || !self.expected.fields().into_iter().all(|d| digest(d))
            || !digest(&self.policy_revision)
        {
            return Err(Error::Mismatch);
        }
        // serde also accepts structs as positional arrays. Require JSON objects.
        let shape: serde_json::Value =
            serde_json::from_slice(request.plan).map_err(|_| Error::Mismatch)?;
        if !["required_checks", "exclusions"].iter().all(|&key| {
            shape[key].as_array().is_some_and(|a| {
                a.len() <= ENTRIES && a.iter().all(serde_json::Value::is_object)
            })
        }) {
            return Err(Error::Mismatch);
        }
        drop(shape);
        let mut plan: Plan = serde_json::from_slice(request.plan).map_err(|_| Error::Mismatch)?;
        let revisions = [&plan.source_revision, &plan.base_revision, &plan.integration_candidate];
        if plan.schema_version != 1
            || !token(&plan.repository)
            || plan.policy_revision != self.policy_revision
            || !revisions.iter().all(|s| matches!(s.len(), 40 | 64) && hex(s))
            || plan.exclusions.iter().any(|x| x.check_id == r.check_id || x.reason.trim().is_empty())
        {
            return Err(Error::Mismatch);
        }
        let mut selected = std::mem::take(&mut plan.required_checks)
            .into_iter()
            .filter(|c| c.check_id == r.check_id);
        let check = selected.next().ok_or(Error::Mismatch)?;
        if selected.next().is_some()
            || check.platform != r.platform
            || check.recipe_version != r.recipe_version
            || !digest(&check.input_fingerprint)
            || check.selection_reason.trim().is_empty()
            || check.dependencies.len() != self.dependencies.len()
            || check.dependencies.iter().collect::<BTreeSet<_>>().len() != self.dependencies.len()
            || !check.dependencies.iter().all(|id| {
                token(id) && id != &r.check_id && self.dependencies.get(id).is_some_and(|d| digest(d))
            })
            || check.required_artifacts.len() > ENTRIES
            || !check.required_artifacts.iter().all(|id| token(id))
            || check.required_artifacts.iter().collect::<BTreeSet<_>>().len()
                != check.required_artifacts.len()
        {
            return Err(Error::Mismatch);
        }
        Ok((plan, check))
    }

    fn recheck(&self, host: &dyn Host, since: u64) -> Result<u64, Error> {
        let (latest, now) = host.current().ok_or(Error::Unavailable)?;
        if self != latest || now < since || now < self.issued_ms || now >= self.expires_ms {
            return Err(Error::Stale);
        }
        Ok(now)
    }
}

// Emit UTC milliseconds only. This pilot bounds the calendar to 1970..=2099
// (2000 is a leap year). The same integer clock controls the half-open lease.
fn utc(ms: u64) -> Result<String, Error> {
    let mut days = ms / 86_400_000;
    let mut year = 1970;
    let leap = |y: u64| u64::from(y % 4 == 0);
    while days >= 365 + leap(year) {
        days -= 365 + leap(year);
        year += 1;
        if year > 2099 {
            return Err(Error::Limit);
        }
    }
    let months = [31, 28 + leap(year), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut month = 1;
    for length in months {
        if days < length {
            break;
        }
        days -= length;
        month += 1;
    }
    Ok(format!(
        "{year:04}-{month:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        days + 1, ms / 3_600_000 % 24, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000
    ))
}

#[derive(PartialEq, Eq)]
struct Blob {
    digest: String,
    size: usize,
}

impl Blob {
    fn capture(bytes: &[u8], remaining: &mut usize) -> Result<Self, Error> {
        *remaining = remaining.checked_sub(bytes.len()).ok_or(Error::Limit)?;
        Ok(Self { digest: sha(bytes), size: bytes.len() })
    }

    fn verify(&self, host: &dyn Host, run: &Run, id: Option<&str>) -> Result<(), Error> {
        let bytes = host.read(run, id, self.size).ok_or(Error::Corrupt)?;
        if bytes.len() != self.size || sha(&bytes) != self.digest {
            return Err(Error::Corrupt);
        }
        Ok(())
    }
}

/// Private execution record. The result binds the timestamps, measured inputs,
/// outcome and artifact manifest. Keep the challenge, log and exit code off wire.
struct Record {
    grant: Grant,
    completed_ms: u64,
    exit_code: i32,
    log: Blob,
    artifacts: BTreeMap<String, Blob>,
    result: Vec<u8>,
    result_binding: String,
}

impl Record {
    fn capture(
        grant: Grant,
        plan: Plan,
        check: Check,
        started: u64,
        completed: u64,
        observed: Completion,
    ) -> Result<Self, Error> {
        let r = &grant.run;
        let exit_code = observed.status.code().ok_or(Error::Interrupted)?;
        let passed = observed.status.success();
        let mut remaining = CAPTURE;
        for bytes in observed.actual.fields().into_iter().chain([&observed.policy]) {
            remaining = remaining.checked_sub(bytes.len()).ok_or(Error::Limit)?;
        }
        if observed.artifacts.len() > ENTRIES {
            return Err(Error::Limit);
        }
        let actual = observed.actual.measure();
        if observed.run != *r
            || sha(&observed.policy) != grant.policy_revision
            || actual != grant.expected
            || observed.dependencies != grant.dependencies
        {
            return Err(Error::Mismatch);
        }

        let log = Blob::capture(&observed.log, &mut remaining)?;
        let mut artifacts = BTreeMap::new();
        let required: BTreeSet<_> = check.required_artifacts.iter().collect();
        for (id, bytes) in observed.artifacts {
            if !required.contains(&id) || artifacts.contains_key(&id) {
                return Err(Error::Corrupt);
            }
            artifacts.insert(id, Blob::capture(&bytes, &mut remaining)?);
        }
        // An ordinary nonzero exit can establish failure without pass outputs.
        if passed && artifacts.len() != required.len() {
            return Err(Error::Corrupt);
        }
        let manifest: Vec<_> = artifacts.iter().map(|(id, blob)| {
            json!({"id": id, "digest": blob.digest, "size_bytes": blob.size})
        }).collect();
        let result = serde_json::to_vec(&json!({
            "schema_version": 1,
            "repository": plan.repository,
            "source_revision": plan.source_revision,
            "base_revision": plan.base_revision,
            "integration_candidate": plan.integration_candidate,
            "policy_revision": plan.policy_revision,
            "check_id": r.check_id,
            "input_fingerprint": check.input_fingerprint,
            "recipe_version": r.recipe_version,
            "platform": r.platform,
            "actual_inputs": actual,
            "provenance": { "executor": r.executor, "run_id": r.run_id },
            "outcome": if passed { "passed" } else { "failed" },
            "artifacts": manifest,
            "duration_ms": completed - started,
            "completed_at": utc(completed)?,
            "valid_until": utc(grant.expires_ms)?,
            "failure": (!passed).then_some("Check exited unsuccessfully")
        })).map_err(|_| Error::Limit)?;
        if result.len() > DOCUMENT {
            return Err(Error::Limit);
        }
        let result_binding = binding(&r.project, &r.trust_domain, &result);
        Ok(Self {
            grant, completed_ms: completed, exit_code, log, artifacts, result, result_binding,
        })
    }

    fn verify(&self, host: &dyn Host, since: u64) -> Result<u64, Error> {
        let now = self.grant.recheck(host, since)?;
        let run = &self.grant.run;
        self.log.verify(host, run, None)?;
        for (id, blob) in &self.artifacts {
            blob.verify(host, run, Some(id))?;
        }
        self.grant.recheck(host, now)
    }
}

/// No constructor from worker data. Default is disconnected. Keep one session
/// per host. Local spend sets never evict and are additional to the host ledger.
#[derive(Default)]
pub struct Pilot {
    host: Option<Box<dyn Host>>,
    challenges: BTreeSet<[u8; 32]>,
    run_ids: BTreeSet<String>,
}

impl Pilot {
    /// Reserve before execution. Every subsequent error, including interruption
    /// and loss of the response, consumes the attempt. No resume or retry.
    pub fn execute(&mut self, request: Request<'_>) -> Result<Pending<'_>, Error> {
        let host = self.host.as_deref_mut().ok_or(Error::Unavailable)?;
        let (grant, now) = host.current().ok_or(Error::Unavailable)?;
        let (plan, check) = grant.select(request)?;
        let grant = grant.clone();
        utc(grant.expires_ms)?;
        let started = grant.recheck(host, now)?;
        if self.challenges.len() >= RUNS {
            return Err(Error::Limit);
        }
        if self.challenges.contains(&grant.run.challenge) || self.run_ids.contains(&grant.run.run_id) {
            return Err(Error::Replay);
        }
        self.challenges.insert(grant.run.challenge);
        self.run_ids.insert(grant.run.run_id.clone());
        let observed = host.claim_and_run(&grant).ok_or(Error::Interrupted)?;
        let completed = grant.recheck(host, started)?;
        let record = Record::capture(grant, plan, check, started, completed, observed)?;
        let checked = record.verify(host, completed)?;
        Ok(Pending { host, record, checked })
    }
}

/// A wire result carries no authority. This single-use capability borrows the
/// same host until handoff or drop. It cannot be reconstructed from JSON.
pub struct Pending<'a> {
    host: &'a dyn Host,
    record: Record,
    checked: u64,
}

/// Borrow this private projection only during the immediate T202 evaluation.
/// The first four fields map to Attestation. No raw log or worker error text.
pub struct Evidence<'a> {
    pub executor: &'a str,
    pub run_id: &'a str,
    pub result_binding: &'a str,
    pub dependencies: &'a BTreeMap<String, String>,
    pub project: &'a str,
    pub trust_domain: &'a str,
    pub head_generation: u64,
    pub plan_binding: &'a str,
    pub check_id: &'a str,
    pub log_digest: &'a str,
    pub log_size: usize,
    pub exit_code: i32,
    pub completed_ms: u64,
    pub checked_ms: u64,
    _private: (),
}

impl Pending<'_> {
    pub fn result(&self) -> &[u8] {
        &self.record.result
    }

    /// Never parse a submission to infer success. Require the host's complete
    /// original bytes and recheck freshness and storage even after a delay.
    pub fn handoff<T>(
        self,
        submitted: &[u8],
        consume: impl FnOnce(&[u8], &Evidence<'_>) -> T,
    ) -> Result<T, Error> {
        let record = self.record;
        let r = &record.grant.run;
        if submitted != record.result.as_slice()
            || binding(&r.project, &r.trust_domain, submitted) != record.result_binding
        {
            return Err(Error::Mismatch);
        }
        let checked_ms = record.verify(self.host, self.checked)?;
        let evidence = Evidence {
            executor: &r.executor,
            run_id: &r.run_id,
            result_binding: &record.result_binding,
            dependencies: &record.grant.dependencies,
            project: &r.project,
            trust_domain: &r.trust_domain,
            head_generation: r.head_generation,
            plan_binding: &r.plan_binding,
            check_id: &r.check_id,
            log_digest: &record.log.digest,
            log_size: record.log.size,
            exit_code: record.exit_code,
            completed_ms: record.completed_ms,
            checked_ms,
            _private: (),
        };
        Ok(consume(&record.result, &evidence))
    }
}
