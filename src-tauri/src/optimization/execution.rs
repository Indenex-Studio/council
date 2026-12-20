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
//!
//! Offline harness (Linux, GNU printf). Use this file as src/lib.rs of an
//! isolated edition 2021 scratch crate with Council's serde (derive), serde_json
//! and sha2 0.10 dependencies cached. Run `timeout 30s cargo test --offline --lib`.
//! No app build or registration. Compact T199 fixture sizes measured independently
//! are 1331 bytes (exit 0) and 1246 bytes (exit 1). The clock is synthetic.
//!
//! Pilot limits per session are 4096 attempts without eviction. Limit each
//! document to 1 MiB, captures including input manifests to 8 MiB per run,
//! lists to 4096 entries and identifiers to 256 bytes. Use UTC years 1970–2099.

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
            || self.policy_revision == sha(b"")
            || self.expected.recipe == sha(b"")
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
            || plan.exclusions.iter().any(|x| {
                x.check_id == r.check_id || x.reason.trim().is_empty()
            })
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
            || check.dependencies.len() > ENTRIES
            || check.dependencies.len() != self.dependencies.len()
            || check.dependencies.iter().collect::<BTreeSet<_>>().len() != self.dependencies.len()
            || !check.dependencies.iter().all(|id| {
                token(id)
                    && id != &r.check_id
                    && self.dependencies.get(id).is_some_and(|d| digest(d))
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
        Ok(Self {
            digest: sha(bytes),
            size: bytes.len(),
        })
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
        let manifest: Vec<_> = artifacts
            .iter()
            .map(|(id, blob)| {
                json!({"id": id, "digest": blob.digest, "size_bytes": blob.size})
            })
            .collect();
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
        }))
        .map_err(|_| Error::Limit)?;
        if result.len() > DOCUMENT {
            return Err(Error::Limit);
        }
        let result_binding = binding(&r.project, &r.trust_domain, &result);
        Ok(Self {
            grant,
            completed_ms: completed,
            exit_code,
            log,
            artifacts,
            result,
            result_binding,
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
        if self.challenges.contains(&grant.run.challenge)
            || self.run_ids.contains(&grant.run.run_id)
        {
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::cell::{Cell, RefCell};
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, Stdio};
    use std::rc::Rc;

    const START: u64 = 1_797_674_400_000;
    const PROGRAM: &str = "/usr/bin/printf";
    const GOOD: &str = "artifact";
    // GNU printf writes a pass claim and then exits nonzero on the dangling %.
    const BAD: &str = r#"{"outcome":"passed"}%"#;

    // Independently generated from the controlled process and validated with
    // the pinned T199 reference. Compare as JSON, then bind the actual raw bytes.
    const GOLDEN: &str = r#"{
  "schema_version": 1,
  "repository": "example/project",
  "source_revision": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "base_revision": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "integration_candidate": "cccccccccccccccccccccccccccccccccccccccc",
  "policy_revision": "sha256:df06f75c7042592cf609898972d90100941180834338f4d6a9ad70d1a98faa44",
  "check_id": "core.test",
  "input_fingerprint": "sha256:0a73c785f6f1233ffe56156517eef7eb45855dea2f5d0180e6a21266493973af",
  "recipe_version": "1",
  "platform": "linux",
  "actual_inputs": {
    "source_tree": "sha256:c7c5c1d70c5dec4416ab6158afd0b223ef40c29b1dc1f97ed9428b94d4cadb1c",
    "dependencies": "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    "environment": "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    "toolchain": "sha256:11876b7927efb46ce1638a9a33bb14f95c957c6773e185d419f6083b1000dfd4",
    "flags": "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    "recipe": "sha256:442418201e6e250bbf3fcc1df17dbfdb811966a6d28d80f501057ddce3780159"
  },
  "provenance": {
    "executor": "fixture",
    "run_id": "one"
  },
  "outcome": "passed",
  "artifacts": [
    {
      "id": "out",
      "digest": "sha256:c7c5c1d70c5dec4416ab6158afd0b223ef40c29b1dc1f97ed9428b94d4cadb1c",
      "size_bytes": 8
    }
  ],
  "duration_ms": 12,
  "completed_at": "2026-12-19T10:00:00.012Z",
  "valid_until": "2026-12-19T10:01:00.000Z",
  "failure": null
}"#;

    fn request(plan: &[u8]) -> Request<'_> {
        Request {
            project: "one",
            trust_domain: "fixture",
            head_generation: 7,
            plan,
            check_id: "core.test",
        }
    }

    #[derive(Default)]
    struct Storage {
        log: Vec<u8>,
        out: Vec<u8>,
    }

    // Test transport only. The synthetic clock and minimal input manifests
    // model the two fixed invocations, not a sandbox or a real toolchain pin.
    struct Fixture {
        grant: Grant,
        source: &'static str,
        clock: Rc<Cell<u64>>,
        revoked: Rc<Cell<bool>>,
        store: Rc<RefCell<Storage>>,
        interrupt: bool,
        move_head: bool,
        alter: fn(&mut Completion),
    }

    impl Fixture {
        fn new(source: &'static str) -> (Vec<u8>, Self) {
            assert!(source == GOOD || source == BAD);
            let expected = Inputs {
                source_tree: sha(source.as_bytes()),
                dependencies: sha(b""),
                environment: sha(b""),
                toolchain: sha(PROGRAM.as_bytes()),
                flags: sha(b""),
                recipe: sha(b"print source v1"),
            };
            let policy_revision = sha(b"fixture policy v1");
            let plan = serde_json::to_vec(&json!({
                "schema_version": 1,
                "repository": "example/project",
                "source_revision": (if source == GOOD { "a" } else { "d" }).repeat(40),
                "base_revision": "b".repeat(40),
                "integration_candidate": (if source == GOOD { "c" } else { "e" }).repeat(40),
                "policy_revision": policy_revision,
                "required_checks": [{
                    "check_id": "core.test",
                    "input_fingerprint": sha(&serde_json::to_vec(&expected).unwrap()),
                    "recipe_version": "1",
                    "platform": "linux",
                    "dependencies": [],
                    "required_artifacts": ["out"],
                    "selection_reason": "Source changed"
                }],
                "exclusions": []
            })).unwrap();
            let run = Run {
                project: "one".into(),
                trust_domain: "fixture".into(),
                head_generation: 7,
                plan_binding: binding("one", "fixture", &plan),
                check_id: "core.test".into(),
                executor: "fixture".into(),
                run_id: "one".into(),
                challenge: [17; 32],
                platform: "linux".into(),
                recipe_version: "1".into(),
            };
            let grant = Grant {
                run,
                policy_revision,
                expected,
                dependencies: BTreeMap::new(),
                issued_ms: START,
                expires_ms: START + 60_000,
            };
            let fixture = Self {
                grant,
                source,
                clock: Rc::new(Cell::new(START)),
                revoked: Rc::default(),
                store: Rc::default(),
                interrupt: false,
                move_head: false,
                alter: |_| {},
            };
            (plan, fixture)
        }

        fn pilot(self) -> Pilot {
            Pilot {
                host: Some(Box::new(self)),
                ..Pilot::default()
            }
        }
    }

    impl Host for Fixture {
        fn current(&self) -> Option<(&Grant, u64)> {
            (!self.revoked.get()).then_some((&self.grant, self.clock.get()))
        }

        fn claim_and_run(&mut self, grant: &Grant) -> Option<Completion> {
            if self.interrupt || grant != &self.grant {
                return None;
            }
            let mut cmd = Command::new(PROGRAM);
            cmd.env_clear().stdin(Stdio::null()).arg(self.source);
            let actual = Inputs {
                source_tree: cmd.get_args().next()?.as_encoded_bytes().to_vec(),
                dependencies: Vec::new(),
                environment: Vec::new(),
                toolchain: cmd.get_program().as_encoded_bytes().to_vec(),
                flags: Vec::new(),
                recipe: b"print source v1".to_vec(),
            };
            let out = cmd.output().expect("controlled printf");
            self.clock.set(START + 12);
            if self.move_head {
                self.grant.run.head_generation += 1;
            }
            let log = serde_json::to_vec(&(&out.stdout, &out.stderr)).unwrap();
            let artifacts = if out.status.success() {
                vec![("out".to_string(), out.stdout.clone())]
            } else {
                assert_eq!(out.stdout.as_slice(), br#"{"outcome":"passed"}"#);
                vec![]
            };
            *self.store.borrow_mut() = Storage {
                log: log.clone(),
                out: out.stdout,
            };
            let mut observed = Completion {
                run: grant.run.clone(),
                policy: b"fixture policy v1".to_vec(),
                actual,
                dependencies: BTreeMap::new(),
                status: out.status,
                artifacts,
                log,
            };
            (self.alter)(&mut observed);
            Some(observed)
        }

        fn read(&self, run: &Run, id: Option<&str>, size: usize) -> Option<Vec<u8>> {
            if run != &self.grant.run {
                return None;
            }
            let store = self.store.borrow();
            let bytes = match id {
                Some("out") => &store.out,
                None => &store.log,
                _ => return None,
            };
            (bytes.len() <= size).then(|| bytes.clone())
        }
    }

    #[test]
    fn controlled_exit_produces_v1_and_private_t202_fields() {
        for source in [GOOD, BAD] {
            let (plan, fixture) = Fixture::new(source);
            let store = fixture.store.clone();
            let mut pilot = fixture.pilot();
            let pending = pilot.execute(request(&plan)).unwrap();
            let original = pending.result().to_vec();
            let doc: Value = serde_json::from_slice(&original).unwrap();
            let pass = source == GOOD;
            assert_eq!(original.len(), if pass { 1331 } else { 1246 });
            if pass {
                assert_eq!(doc, serde_json::from_str::<Value>(GOLDEN).unwrap());
            } else {
                assert_eq!(doc["outcome"], "failed");
                assert_eq!(doc["failure"], "Check exited unsuccessfully");
                assert_eq!(doc["artifacts"], json!([]));
                assert!(!String::from_utf8_lossy(&original).contains("printf"));
            }
            pending.handoff(&original, |bytes, evidence| {
                assert_eq!(bytes, original.as_slice());
                assert_eq!(evidence.project, "one");
                assert_eq!(evidence.trust_domain, "fixture");
                assert_eq!(evidence.head_generation, 7);
                assert_eq!(evidence.check_id, "core.test");
                assert_eq!(evidence.executor, "fixture");
                assert_eq!(evidence.run_id, "one");
                assert!(evidence.dependencies.is_empty());
                assert_eq!(evidence.plan_binding, binding("one", "fixture", &plan));
                let scoped = serde_json::to_vec(&("one", "fixture", sha(bytes))).unwrap();
                assert_eq!(evidence.result_binding, sha(&scoped));
                assert_eq!(evidence.log_digest, sha(&store.borrow().log));
                assert_eq!(evidence.log_size, store.borrow().log.len());
                assert_eq!(evidence.exit_code == 0, pass);
                assert_eq!(evidence.completed_ms, START + 12);
                assert_eq!(evidence.checked_ms, START + 12);
            }).unwrap();
            assert_eq!(pilot.execute(request(&plan)).err(), Some(Error::Replay));
        }
    }

    #[test]
    fn no_transport_or_worker_authored_success() {
        let (plan, fixture) = Fixture::new(BAD);
        assert_eq!(Pilot::default().execute(request(&plan)).err(), Some(Error::Unavailable));
        let mut pilot = fixture.pilot();
        let pending = pilot.execute(request(&plan)).unwrap();
        let mut forged: Value = serde_json::from_slice(pending.result()).unwrap();
        forged["outcome"] = json!("passed");
        forged["failure"] = Value::Null;
        let bytes = serde_json::to_vec(&forged).unwrap();
        assert_eq!(pending.handoff(&bytes, |_, _| ()), Err(Error::Mismatch));

        let (plan, fixture) = Fixture::new(GOOD);
        let mut pilot = fixture.pilot();
        let pending = pilot.execute(request(&plan)).unwrap();
        let mut reencoded = pending.result().to_vec();
        reencoded.push(b' ');
        assert_eq!(pending.handoff(&reencoded, |_, _| ()), Err(Error::Mismatch));
    }

    #[test]
    fn exact_scope_generation_plan_and_independent_recipe_required_before_launch() {
        let (plan, fixture) = Fixture::new(GOOD);
        let mut pilot = fixture.pilot();
        let req = request(&plan);
        for wrong in [
            Request { project: "two", ..req },
            Request { trust_domain: "other", ..req },
            Request { head_generation: 8, ..req },
            Request { check_id: "other", ..req },
        ] {
            assert_eq!(pilot.execute(wrong).err(), Some(Error::Mismatch));
        }
        let mut other = plan.clone();
        other.push(b' ');
        assert_eq!(pilot.execute(request(&other)).err(), Some(Error::Mismatch));
        for field in [
            "source_revision",
            "base_revision",
            "integration_candidate",
            "policy_revision",
        ] {
            let mut moved: Value = serde_json::from_slice(&plan).unwrap();
            moved[field] = json!("f".repeat(40));
            let raw = serde_json::to_vec(&moved).unwrap();
            assert_eq!(pilot.execute(request(&raw)).err(), Some(Error::Mismatch));
        }
        assert!(pilot.challenges.is_empty());
        let mut grant = Fixture::new(GOOD).1.grant;
        grant.expected.recipe = "main".into();
        assert_eq!(grant.select(req).err(), Some(Error::Mismatch));
        grant.expected.recipe = sha(b"");
        assert_eq!(grant.select(req).err(), Some(Error::Mismatch));
        grant.expected.recipe = sha(b"print source v1");
        grant.expected.environment.clear();
        assert_eq!(grant.select(req).err(), Some(Error::Mismatch));
        grant.expected.environment = sha(b"");
        grant.policy_revision = "main".into();
        assert_eq!(grant.select(req).err(), Some(Error::Mismatch));
    }

    #[test]
    fn dependency_bytes_and_t202_component_keys_are_separate() {
        for stale_key in [false, true] {
            let (plan, mut fixture) = Fixture::new(GOOD);
            let mut plan: Value = serde_json::from_slice(&plan).unwrap();
            let mut build = plan["required_checks"][0].clone();
            build["check_id"] = json!("build");
            plan["required_checks"].as_array_mut().unwrap().push(build);
            let grant = &mut fixture.grant;
            let component = if stale_key { "stale" } else { "current" };
            grant.dependencies.insert("build".into(), sha(component.as_bytes()));
            grant.expected.dependencies = sha(b"prerequisite bytes");
            let selected = &mut plan["required_checks"][0];
            selected["dependencies"] = json!(["build"]);
            let fingerprint = sha(&serde_json::to_vec(&grant.expected).unwrap());
            selected["input_fingerprint"] = json!(fingerprint);
            let raw = serde_json::to_vec(&plan).unwrap();
            grant.run.plan_binding = binding("one", "fixture", &raw);
            fixture.alter = |c| {
                c.dependencies.insert("build".into(), sha(b"current"));
                c.actual.dependencies = b"prerequisite bytes".to_vec();
            };
            let mut pilot = fixture.pilot();
            let receipt = pilot.execute(request(&raw));
            if stale_key {
                assert_eq!(receipt.err(), Some(Error::Mismatch));
            } else {
                let pending = receipt.unwrap();
                let original = pending.result().to_vec();
                pending.handoff(&original, |bytes, evidence| {
                    let result: Value = serde_json::from_slice(bytes).unwrap();
                    assert_eq!(result["actual_inputs"]["dependencies"], sha(b"prerequisite bytes"));
                    assert_eq!(evidence.dependencies["build"], sha(b"current"));
                }).unwrap();
            }
        }
    }

    #[test]
    fn reject_misattribution_and_each_changed_measurement() {
        let changes: &[fn(&mut Completion)] = &[
            |c| c.run.project.push('x'),
            |c| c.run.trust_domain.push('x'),
            |c| c.run.challenge[0] ^= 1,
            |c| c.run.executor.push('x'),
            |c| c.run.run_id.push('x'),
            |c| c.run.plan_binding.push('x'),
            |c| c.run.platform.push('x'),
            |c| c.run.recipe_version.push('x'),
            |c| c.policy.push(0),
            |c| c.actual.source_tree.push(0),
            |c| c.actual.dependencies.push(0),
            |c| c.actual.environment.push(0),
            |c| c.actual.toolchain.push(0),
            |c| c.actual.flags.push(0),
            |c| c.actual.recipe.push(0),
            |c| {
                c.dependencies.insert("build".into(), sha(b"wrong component"));
            },
        ];
        for &change in changes {
            let (plan, mut fixture) = Fixture::new(GOOD);
            fixture.alter = change;
            let mut pilot = fixture.pilot();
            assert_eq!(pilot.execute(request(&plan)).err(), Some(Error::Mismatch));
            assert_eq!(pilot.execute(request(&plan)).err(), Some(Error::Replay));
        }
    }

    #[test]
    fn interruption_and_changed_grants_burn_the_attempt() {
        for case in 0..3 {
            let (plan, mut fixture) = Fixture::new(GOOD);
            let error = match case {
                0 => {
                    fixture.interrupt = true;
                    Error::Interrupted
                }
                1 => {
                    fixture.alter = |c| c.status = ExitStatus::from_raw(9);
                    Error::Interrupted
                }
                _ => {
                    fixture.move_head = true;
                    Error::Stale
                }
            };
            let mut pilot = fixture.pilot();
            assert_eq!(pilot.execute(request(&plan)).err(), Some(error));
            let (_, mut fresh) = Fixture::new(GOOD);
            fresh.grant.run.run_id = "second".into();
            pilot.host = Some(Box::new(fresh));
            assert_eq!(pilot.execute(request(&plan)).err(), Some(Error::Replay));
            let (_, mut fresh) = Fixture::new(GOOD);
            fresh.grant.run.challenge = [18; 32];
            pilot.host = Some(Box::new(fresh));
            assert_eq!(pilot.execute(request(&plan)).err(), Some(Error::Replay));
        }
    }

    #[test]
    fn stale_before_launch_or_at_delivery_and_revoked() {
        let (plan, fixture) = Fixture::new(GOOD);
        let clock = fixture.clock.clone();
        let mut pilot = fixture.pilot();
        for time in [START - 1, START + 60_000] {
            clock.set(time);
            assert_eq!(pilot.execute(request(&plan)).err(), Some(Error::Stale));
        }
        assert!(pilot.challenges.is_empty());
        for time in [START + 11, START + 60_000] {
            let (plan, fixture) = Fixture::new(GOOD);
            let clock = fixture.clock.clone();
            let mut pilot = fixture.pilot();
            let pending = pilot.execute(request(&plan)).unwrap();
            let original = pending.result().to_vec();
            clock.set(time);
            assert_eq!(pending.handoff(&original, |_, _| ()), Err(Error::Stale));
        }
        let (plan, fixture) = Fixture::new(GOOD);
        let revoked = fixture.revoked.clone();
        let mut pilot = fixture.pilot();
        let pending = pilot.execute(request(&plan)).unwrap();
        let original = pending.result().to_vec();
        revoked.set(true);
        assert_eq!(pending.handoff(&original, |_, _| ()), Err(Error::Unavailable));
    }

    #[test]
    fn reject_wrong_missing_duplicate_or_modified_captures() {
        let changes: &[fn(&mut Completion)] = &[
            |c| c.artifacts.clear(),
            |c| c.artifacts[0].0.push('x'),
            |c| c.artifacts.push(c.artifacts[0].clone()),
            |c| c.artifacts[0].1[0] ^= 1,
            |c| c.log.push(0),
        ];
        for &change in changes {
            let (plan, mut fixture) = Fixture::new(GOOD);
            fixture.alter = change;
            assert_eq!(fixture.pilot().execute(request(&plan)).err(), Some(Error::Corrupt));
        }
        let mutations: &[fn(&mut Storage)] = &[
            |s| s.log[0] ^= 1,
            |s| s.out[0] ^= 1,
            |s| s.out.clear(),
            |s| s.out.push(0),
        ];
        for &mutate in mutations {
            let (plan, fixture) = Fixture::new(GOOD);
            let store = fixture.store.clone();
            let mut pilot = fixture.pilot();
            let pending = pilot.execute(request(&plan)).unwrap();
            let original = pending.result().to_vec();
            mutate(&mut store.borrow_mut());
            assert_eq!(pending.handoff(&original, |_, _| ()), Err(Error::Corrupt));
        }
    }

    #[test]
    fn bounds_and_utc_edges() {
        assert_eq!(utc(0).unwrap(), "1970-01-01T00:00:00.000Z");
        assert_eq!(utc(951_782_400_001).unwrap(), "2000-02-29T00:00:00.001Z");
        assert_eq!(utc(4_102_444_799_999).unwrap(), "2099-12-31T23:59:59.999Z");
        assert_eq!(utc(4_102_444_800_000), Err(Error::Limit));
        let mut budget = 2;
        assert_eq!(Blob::capture(b"abc", &mut budget).err(), Some(Error::Limit));
        let (plan, fixture) = Fixture::new(GOOD);
        let mut pilot = fixture.pilot();
        let oversized = vec![0; DOCUMENT + 1];
        assert_eq!(pilot.execute(request(&oversized)).err(), Some(Error::Limit));
        pilot.challenges = (0..RUNS).map(|i| {
            let mut id = [0; 32];
            id[..8].copy_from_slice(&(i as u64).to_be_bytes());
            id
        }).collect();
        assert_eq!(pilot.execute(request(&plan)).err(), Some(Error::Limit));
    }
}
