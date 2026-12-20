//! Observation-only verification v1. No repository operations, execution or persistent storage.
//! Wire reference T199 at 8190d326fa1348724210f754a79a8094839ee63b.
//! The caller binds one current run per check and supplies separate aggregate approval.
//! Equivalent older components stay local. Cost gates artifact reuse, never proof of failure.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn sha256(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn hex(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn digest(s: &str) -> bool {
    s.strip_prefix("sha256:")
        .is_some_and(|s| s.len() == 64 && hex(s))
}

fn nonempty(s: &str) -> bool {
    !s.is_empty() && s.trim() == s && !s.chars().any(char::is_control)
}

/// Both identifiers come from the caller's local security context.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Scope<'a> {
    pub project: &'a str,
    pub trust_domain: &'a str,
}

impl Scope<'_> {
    fn valid(self) -> bool {
        nonempty(self.project) && nonempty(self.trust_domain)
    }

    /// Bind independently authenticated document bytes to this namespace.
    pub fn binding(self, document: &[u8]) -> String {
        sha256(
            json!([self.project, self.trust_domain, sha256(document)])
                .to_string()
                .as_bytes(),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobError {
    Invalid,
    Limit,
    Unavailable,
}

/// T19 adapter. Keys are opaque, scoped cache references. Serialize inventory through
/// replacement per scope. Eviction drops only cache references, never user artifacts.
pub trait BlobStore {
    /// Complete least-recently-used first inventory. Return Limit instead of truncating.
    fn inventory(
        &mut self,
        scope: Scope<'_>,
        limit: usize,
    ) -> Result<Vec<(String, u64)>, BlobError>;

    /// Read at most size bytes, reject longer values and refresh recency on success.
    fn read(
        &mut self,
        scope: Scope<'_>,
        digest: &str,
        size: u64,
    ) -> Result<Option<Vec<u8>>, BlobError>;

    /// Atomically install as most recent and evict. On interruption preserve the old state.
    fn replace(
        &mut self,
        scope: Scope<'_>,
        digest: &str,
        bytes: &[u8],
        evict: &[&str],
    ) -> Result<(), BlobError>;
}

/// Trusted estimates for retrieving and checking all required outputs of one check.
#[derive(Clone, Copy)]
pub struct Cost {
    pub read_ms: u64,
    pub verify_ms: u64,
    pub recompute_ms: u64,
}

impl Cost {
    pub fn worth_reusing(self) -> bool {
        self.read_ms
            .checked_add(self.verify_ms)
            .is_some_and(|ms| ms < self.recompute_ms)
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Stats {
    pub hits: u64,
    pub misses: u64,
    pub corrupt: u64,
    pub evicted: u64,
    pub skipped: u64,
}

/// Per-scope limits. Hits and misses count verified reads and failed reads respectively.
pub struct BlobCache<S> {
    store: S,
    max_entries: usize,
    max_bytes: u64,
    stats: Stats,
}

impl<S: BlobStore> BlobCache<S> {
    pub fn new(store: S, max_entries: usize, max_bytes: u64) -> Self {
        Self {
            store,
            max_entries,
            max_bytes,
            stats: Stats::default(),
        }
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    pub fn put(&mut self, scope: Scope<'_>, key: &str, bytes: &[u8]) -> Result<(), BlobError> {
        if !scope.valid() || !digest(key) {
            return Err(BlobError::Invalid);
        }
        let size = bytes.len() as u64;
        if self.max_entries == 0 || size > self.max_bytes {
            return Err(BlobError::Limit);
        }
        if sha256(bytes) != key {
            return Err(BlobError::Invalid);
        }
        let mut entries = self.store.inventory(scope, self.max_entries)?;
        if entries.len() > self.max_entries {
            return Err(BlobError::Limit);
        }
        let mut seen = BTreeSet::new();
        for (id, _) in &entries {
            if !digest(id) || !seen.insert(id) {
                return Err(BlobError::Invalid);
            }
        }
        entries.retain(|(id, _)| id != key);
        let mut used: u128 = entries.iter().map(|(_, n)| u128::from(*n)).sum();
        let mut evict = Vec::new();
        for (id, n) in &entries {
            if entries.len() - evict.len() < self.max_entries
                && used <= u128::from(self.max_bytes - size)
            {
                break;
            }
            used -= u128::from(*n);
            evict.push(id.as_str());
        }
        self.store.replace(scope, key, bytes, &evict)?;
        self.stats.evicted += evict.len() as u64;
        Ok(())
    }

    /// Always rehash returned bytes. A cache hit conveys no authority.
    pub fn get(&mut self, scope: Scope<'_>, key: &str, size: u64) -> Option<Vec<u8>> {
        if scope.valid() && digest(key) && size <= self.max_bytes && self.max_entries != 0 {
            if let Ok(Some(bytes)) = self.store.read(scope, key, size) {
                if bytes.len() as u64 == size && sha256(&bytes) == key {
                    self.stats.hits += 1;
                    return Some(bytes);
                }
                self.stats.corrupt += 1;
            }
        }
        self.stats.misses += 1;
        None
    }
}

/// Expected current inputs, measured independently of the result. The dependencies
/// digest includes external dependencies (e.g. lockfiles) in addition to graph edges.
#[derive(Clone, Copy)]
pub struct Inputs<'a> {
    pub source_tree: &'a str,
    pub dependencies: &'a str,
    pub environment: &'a str,
    pub toolchain: &'a str,
    pub flags: &'a str,
    pub recipe: &'a str,
}

impl<'a> Inputs<'a> {
    fn fields(self) -> [(&'static str, &'a str); 6] {
        [
            ("source_tree", self.source_tree),
            ("dependencies", self.dependencies),
            ("environment", self.environment),
            ("toolchain", self.toolchain),
            ("flags", self.flags),
            ("recipe", self.recipe),
        ]
    }

    fn matches(self, actual: &Value) -> bool {
        let expected = self.fields();
        actual
            .as_object()
            .is_some_and(|obj| obj.len() == expected.len())
            && expected
                .iter()
                .all(|&(name, value)| digest(value) && actual[name] == value)
    }
}

/// Latest authenticated execution for a check. The verifier must authenticate the
/// whole result and the direct dependency component keys observed at execution time.
pub struct Attestation<'a> {
    pub executor: &'a str,
    pub run_id: &'a str,
    pub result_binding: String,
    pub dependencies: BTreeMap<String, String>,
}

/// Only the external authority can supply an approval. Never infer it from passes.
pub struct Approval {
    pub aggregate: String,
    pub valid_until: SystemTime,
}

const REVISIONS: [&str; 3] = ["source_revision", "base_revision", "integration_candidate"];

/// Independent commitments distinguish a moved head from a policy conflict.
pub struct PlanBinding {
    policy: String,
    expected: Value,
}

impl Scope<'_> {
    /// Bind only the independently derived current plan, including order and reasons.
    pub fn plan_binding(self, expected: &[u8]) -> Result<PlanBinding, &'static str> {
        let plan = document(expected)
            .filter(identity)
            .ok_or("Invalid current plan identity")?;
        Ok(PlanBinding {
            policy: self.policy(&plan),
            expected: plan,
        })
    }

    fn policy(self, plan: &Value) -> String {
        self.binding(
            json!([plan["repository"], plan["policy_revision"]])
                .to_string()
                .as_bytes(),
        )
    }
}

/// Caller-only trust boundary. Never populate these fields from submitted JSON.
/// Supply Scope::plan_binding of the independent plan. Maps use check IDs.
pub struct Trust<'a> {
    pub scope: Scope<'a>,
    pub now: SystemTime,
    pub current_plan: Option<PlanBinding>,
    /// Advance on every head movement, including a rollback to a previously seen ID.
    pub head_generation: u64,
    pub inputs: BTreeMap<&'a str, Inputs<'a>>,
    pub runs: BTreeMap<&'a str, Attestation<'a>>,
    pub costs: BTreeMap<&'a str, Cost>,
    pub approval: Option<Approval>,
}

/// Emit only decision on the wire. Component keys may include equivalent older runs.
/// aggregate identifies a complete exact plan and run set for independent review.
#[derive(Debug)]
pub struct Evaluation {
    pub decision: Value,
    pub components: BTreeMap<String, String>,
    pub aggregate: Option<String>,
}

const MAX_DOCUMENT: usize = 1024 * 1024;
const MAX_CHECKS: usize = 4096;

fn document(raw: &[u8]) -> Option<Value> {
    if raw.len() > MAX_DOCUMENT {
        return None;
    }
    let value: Value = serde_json::from_slice(raw).ok()?;
    // Value silently folds duplicate members. In valid JSON each unquoted colon
    // corresponds to exactly one member, including those in nested objects.
    fn members(v: &Value) -> usize {
        match v {
            Value::Object(o) => o.len() + o.values().map(members).sum::<usize>(),
            Value::Array(a) => a.iter().map(members).sum(),
            _ => 0,
        }
    }
    let mut quoted = false;
    let mut bytes = raw.iter();
    let mut count = 0;
    while let Some(b) = bytes.next() {
        match b {
            b'\\' if quoted => {
                bytes.next();
            }
            b'"' => quoted = !quoted,
            b':' if !quoted => count += 1,
            _ => {}
        }
    }
    (value.is_object() && count == members(&value)).then_some(value)
}

fn shape(v: &Value, keys: &str) -> bool {
    v.as_object().is_some_and(|obj| {
        obj.len() == keys.split_ascii_whitespace().count()
            && keys
                .split_ascii_whitespace()
                .all(|key| obj.contains_key(key))
    })
}

fn text(v: &Value) -> Option<&str> {
    v.as_str()
        .filter(|s| nonempty(s) && !s.contains(char::is_whitespace))
}

fn nonblank(v: &Value) -> bool {
    v.as_str().is_some_and(|s| !s.trim().is_empty())
}

fn identity(v: &Value) -> bool {
    v["schema_version"].as_u64() == Some(1)
        && text(&v["repository"]).is_some()
        && v["policy_revision"].as_str().is_some_and(digest)
        && REVISIONS.iter().all(|key| {
            v[key].as_str().is_some_and(|id| {
                matches!(id.len(), 40 | 64) && hex(id) && !id.bytes().all(|b| b == b'0')
            })
        })
}

// UTC RFC 3339, at most microseconds. Reject impossible dates instead of normalizing them.
fn utc(v: &Value) -> Option<SystemTime> {
    let s = v.as_str()?;
    let s = s.strip_suffix('Z').or_else(|| s.strip_suffix("+00:00"))?;
    let (s, fraction) = match s.split_once('.') {
        Some((s, f)) if (1..=6).contains(&f.len()) && f.bytes().all(|b| b.is_ascii_digit()) => {
            (s, f.parse::<u32>().ok()? * 10u32.pow(9 - f.len() as u32))
        }
        Some(_) => return None,
        None => (s, 0),
    };
    if s.len() != 19
        || !s.bytes().zip(b"0000-00-00T00:00:00").all(|(b, &mask)| {
            if mask == b'0' {
                b.is_ascii_digit()
            } else {
                b == mask
            }
        })
    {
        return None;
    }
    let year = s[..4].parse::<u64>().ok()?;
    let month = s[5..7].parse::<usize>().ok()?;
    let day = s[8..10].parse::<u64>().ok()?;
    let hour = s[11..13].parse::<u64>().ok()?;
    let minute = s[14..16].parse::<u64>().ok()?;
    let second = s[17..].parse::<u64>().ok()?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let lengths = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if year < 1970
        || !(1..=12).contains(&month)
        || day == 0
        || day > lengths[month - 1]
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let leaps = |y: u64| y / 4 - y / 100 + y / 400;
    let days = 365 * (year - 1970) + leaps(year - 1) - leaps(1969)
        + lengths[..month - 1].iter().sum::<u64>()
        + day
        - 1;
    UNIX_EPOCH.checked_add(Duration::new(
        days * 86400 + hour * 3600 + minute * 60 + second,
        fraction,
    ))
}

fn ids(v: &Value) -> Option<BTreeSet<&str>> {
    let array = v.as_array()?;
    let ids: BTreeSet<_> = array.iter().map(text).collect::<Option<_>>()?;
    (ids.len() == array.len()).then_some(ids)
}

struct Check<'a> {
    spec: &'a Value,
    dependencies: BTreeSet<&'a str>,
    artifacts: BTreeSet<&'a str>,
}

fn plan_checks(plan: &Value) -> Option<BTreeMap<&str, Check<'_>>> {
    if !shape(
        plan,
        "schema_version repository source_revision base_revision
        integration_candidate policy_revision required_checks exclusions",
    ) {
        return None;
    }
    let required = plan["required_checks"].as_array()?;
    if required.len() > MAX_CHECKS {
        return None;
    }
    for exclusion in plan["exclusions"].as_array()? {
        if !shape(exclusion, "check_id reason") || !nonblank(&exclusion["reason"]) {
            return None;
        }
        text(&exclusion["check_id"])?;
    }
    let mut checks = BTreeMap::new();
    for spec in required {
        let id = text(&spec["check_id"])?;
        if !shape(
            spec,
            "check_id input_fingerprint recipe_version platform
            dependencies required_artifacts selection_reason",
        ) || !nonblank(&spec["selection_reason"])
            || !digest(text(&spec["input_fingerprint"])?)
        {
            return None;
        }
        for field in ["recipe_version", "platform"] {
            text(&spec[field])?;
        }
        checks.insert(
            id,
            Check {
                spec,
                dependencies: ids(&spec["dependencies"])?,
                artifacts: ids(&spec["required_artifacts"])?,
            },
        );
    }
    Some(checks)
}

/// Iterative topological order. A missing or excluded prerequisite is never a leaf.
fn order<'a>(plan: &Value, checks: &BTreeMap<&'a str, Check<'a>>) -> Option<Vec<&'a str>> {
    if plan["required_checks"].as_array()?.len() != checks.len() {
        return None;
    }
    let mut excluded = BTreeSet::new();
    for exclusion in plan["exclusions"].as_array()? {
        let id = text(&exclusion["check_id"])?;
        if checks.contains_key(id) || !excluded.insert(id) {
            return None;
        }
    }
    let mut remaining = BTreeMap::new();
    let mut children = BTreeMap::<_, Vec<_>>::new();
    let mut sorted = Vec::new();
    for (&id, check) in checks {
        remaining.insert(id, check.dependencies.len());
        if check.dependencies.is_empty() {
            sorted.push(id);
        }
        for &dep in &check.dependencies {
            if !checks.contains_key(dep) {
                return None;
            }
            children.entry(dep).or_default().push(id);
        }
    }
    let mut i = 0;
    while i < sorted.len() {
        if let Some(next) = children.get(sorted[i]) {
            for &child in next {
                let n = remaining.get_mut(child)?;
                *n -= 1;
                if *n == 0 {
                    sorted.push(child);
                }
            }
        }
        i += 1;
    }
    (sorted.len() == checks.len()).then_some(sorted)
}

enum Rejection {
    Missing(&'static str),
    Invalid(&'static str),
    Blocked(&'static str),
}

struct ResultDoc {
    value: Value,
    binding: String,
    start: SystemTime,
    end: SystemTime,
    outputs: BTreeMap<String, (String, u64)>,
}

// Validate each record before assessing its applicability. Batch validity also
// gates every form of reuse, including local component hints.
fn result_doc(raw: &[u8], scope: Scope<'_>) -> Option<ResultDoc> {
    let r = document(raw)?;
    let start = utc(&r["completed_at"])?;
    let end = utc(&r["valid_until"])?;
    let provenance = &r["provenance"];
    let actual = &r["actual_inputs"];
    if !identity(&r)
        || !shape(
            &r,
            "schema_version repository source_revision base_revision integration_candidate
            policy_revision check_id input_fingerprint recipe_version platform actual_inputs
            provenance outcome artifacts duration_ms completed_at valid_until failure",
        )
        || !["check_id", "recipe_version", "platform"]
            .iter()
            .all(|k| text(&r[k]).is_some())
        || !digest(text(&r["input_fingerprint"])?)
        || !shape(provenance, "executor run_id")
        || text(&provenance["executor"]).is_none()
        || text(&provenance["run_id"]).is_none()
        || !shape(
            actual,
            "source_tree dependencies environment toolchain flags recipe",
        )
        || !actual
            .as_object()?
            .values()
            .all(|v| v.as_str().is_some_and(digest))
        || !matches!(
            r["outcome"].as_str(),
            Some("passed" | "failed" | "interrupted" | "unknown")
        )
        || r["duration_ms"].as_u64().is_none()
        || !(r["failure"].is_null() || (r["outcome"] != "passed" && nonblank(&r["failure"])))
        || start >= end
    {
        return None;
    }
    let mut outputs = BTreeMap::new();
    let mut sizes = BTreeMap::new();
    for artifact in r["artifacts"].as_array()? {
        let key = text(&artifact["digest"])?;
        let id = text(&artifact["id"])?;
        let size = artifact["size_bytes"].as_u64()?;
        if !shape(artifact, "id digest size_bytes")
            || !digest(key)
            || sizes.insert(key, size).is_some_and(|prior| size != prior)
            || outputs
                .insert(id.to_owned(), (key.to_owned(), size))
                .is_some()
        {
            return None;
        }
    }
    Some(ResultDoc {
        value: r,
        binding: scope.binding(raw),
        start,
        end,
        outputs,
    })
}

impl Check<'_> {
    fn component(
        &self,
        plan: &Value,
        result: &ResultDoc,
        trust: &Trust<'_>,
        components: &BTreeMap<String, String>,
        read_artifacts: bool,
        cache: &mut BlobCache<impl BlobStore>,
    ) -> Result<String, Rejection> {
        use Rejection::*;
        let r = &result.value;
        let id = self.spec["check_id"]
            .as_str()
            .ok_or(Invalid("Invalid check"))?;
        if r["repository"] != plan["repository"] || r["policy_revision"] != plan["policy_revision"]
        {
            return Err(Invalid("Result belongs to a different plan revision"));
        }
        if ["input_fingerprint", "recipe_version", "platform"]
            .iter()
            .any(|key| self.spec[key] != r[key])
        {
            return Err(Invalid("Check inputs or recipe changed"));
        }
        let run = trust
            .runs
            .get(id)
            .ok_or(Missing("No independent executor attestation"))?;
        if !trust.scope.valid() || trust.current_plan.is_none() {
            return Err(Missing("No independent current plan or scope"));
        }
        if run.result_binding != result.binding
            || text(&r["provenance"]["executor"]) != Some(run.executor)
            || text(&r["provenance"]["run_id"]) != Some(run.run_id)
        {
            return Err(Missing("No independent executor attestation"));
        }
        if run.dependencies.len() != self.dependencies.len()
            || self.dependencies.iter().any(|&dep| {
                !components.contains_key(dep) || run.dependencies.get(dep) != components.get(dep)
            })
        {
            return Err(Invalid("Prerequisite requires verification"));
        }
        let inputs = trust
            .inputs
            .get(id)
            .ok_or(Invalid("No complete matching input measurements"))?;
        if !inputs.matches(&r["actual_inputs"]) {
            return Err(Invalid("No complete matching input measurements"));
        }
        if !(result.start <= trust.now && trust.now < result.end) {
            return Err(Invalid("Result outside validity interval"));
        }
        match r["outcome"].as_str() {
            Some("passed") if r["failure"].is_null() => {}
            Some("failed") => return Err(Blocked("Authenticated required check failed")),
            _ => return Err(Invalid("No conclusive pass")),
        }
        let outputs = &result.outputs;
        if !self.artifacts.is_empty() {
            if !read_artifacts {
                cache.stats.skipped += 1;
                return Err(Invalid("Artifact reuse cost unknown or excessive"));
            }
            let mut verified = BTreeSet::new();
            for &name in &self.artifacts {
                let (key, size) = outputs
                    .get(name)
                    .ok_or(Invalid("Required artifact missing or corrupt"))?;
                if verified.insert(key) && cache.get(trust.scope, key, *size).is_none() {
                    return Err(Invalid("Required artifact missing or corrupt"));
                }
            }
        }
        // Heads and run identity belong to the aggregate. The reusable key includes
        // the entire input closure and output manifest, even for unchanged wire fingerprints.
        Ok(trust.scope.binding(
            json!([
                "component-v1",
                plan["repository"],
                plan["policy_revision"],
                id,
                r["input_fingerprint"],
                r["recipe_version"],
                r["platform"],
                inputs.fields(),
                run.dependencies,
                self.artifacts,
                outputs
            ])
            .to_string()
            .as_bytes(),
        ))
    }
}

#[derive(Default)]
struct Report {
    blocked: bool,
    reasons: BTreeSet<&'static str>,
    missing: BTreeSet<String>,
    invalidated: BTreeSet<String>,
    components: BTreeMap<String, String>,
    aggregate: Option<String>,
}

impl Report {
    fn reject(&mut self, id: Option<&str>, problem: Rejection) {
        use Rejection::*;
        let (dest, reason) = match problem {
            Missing(s) => (&mut self.missing, s),
            Invalid(s) => (&mut self.invalidated, s),
            Blocked(s) => {
                self.blocked = true;
                (&mut self.invalidated, s)
            }
        };
        if let Some(id) = id {
            dest.insert(id.into());
        }
        self.reasons.insert(reason);
    }

    fn finish(self, plan: &Value) -> Evaluation {
        let status = if self.blocked {
            "blocked"
        } else if self.reasons.is_empty() && self.aggregate.is_some() {
            "ready"
        } else {
            "requires_verification"
        };
        let mut seen = BTreeSet::new();
        let mut reused = Vec::new();
        let mut invalidated = Vec::new();
        let mut missing = Vec::new();
        for check in plan["required_checks"].as_array().into_iter().flatten() {
            if let Some(id) = text(&check["check_id"]).filter(|id| seen.insert(*id)) {
                if self.invalidated.contains(id) {
                    invalidated.push(id);
                } else if self.missing.contains(id) {
                    missing.push(id);
                } else if self.components.contains_key(id) {
                    reused.push(id);
                }
            }
        }
        Evaluation {
            decision: json!({
                "schema_version": 1,
                "repository": plan["repository"],
                "source_revision": plan["source_revision"],
                "base_revision": plan["base_revision"],
                "integration_candidate": plan["integration_candidate"],
                "policy_revision": plan["policy_revision"],
                "status": status,
                "reasons": self.reasons,
                "reused": reused,
                "invalidated": invalidated,
                "missing": missing,
            }),
            components: self.components,
            aggregate: self.aggregate,
        }
    }
}

struct Batch {
    docs: BTreeMap<String, ResultDoc>,
    invalid: bool,
}

fn index_results(
    results: &[&[u8]],
    checks: &BTreeMap<&str, Check<'_>>,
    trust: &Trust<'_>,
) -> Result<Batch, &'static str> {
    // Allow extra records through the scan, but bound even a flood of empty records.
    if results.len() > 2 * MAX_CHECKS {
        return Err("Result batch too large");
    }
    let mut docs = BTreeMap::new();
    let mut invalid = false;
    let mut remaining = 8 * MAX_DOCUMENT;
    for raw in results {
        if raw.len() > MAX_DOCUMENT {
            invalid = true;
            continue;
        }
        remaining = remaining
            .checked_sub(raw.len())
            .ok_or("Result batch too large")?;
        let Some(doc) = result_doc(raw, trust.scope) else {
            invalid = true;
            continue;
        };
        let id = text(&doc.value["check_id"]).ok_or("Invalid result document")?;
        if !checks.contains_key(id) {
            invalid = true;
            continue;
        }
        if docs.contains_key(id) {
            // Even identical duplicates forbid reuse. Retain the independently
            // bound record for failure assessment regardless of arrival order.
            invalid = true;
            if !trust
                .runs
                .get(id)
                .is_some_and(|run| run.result_binding == doc.binding)
            {
                continue;
            }
        }
        docs.insert(id.to_owned(), doc);
    }
    Ok(Batch { docs, invalid })
}

/// One raw JSON plan and at most one raw result per required check. A malformed
/// plan cannot yield a v1 decision. Other failures yield non-ready decisions.
/// At most 4096 checks, 8192 records, 1 MiB/document and 8 MiB parsed results.
/// Invalid batches can establish applicable failures but cannot authorize reuse.
pub fn evaluate(
    plan: &[u8],
    results: &[&[u8]],
    trust: &Trust<'_>,
    cache: &mut BlobCache<impl BlobStore>,
) -> Result<Evaluation, &'static str> {
    use Rejection::*;
    let plan_value = document(plan)
        .filter(identity)
        .ok_or("Invalid v1 plan identity")?;
    let checks = plan_checks(&plan_value).ok_or("Invalid v1 plan document")?;
    let reject = |problem: Rejection| {
        let mut report = Report::default();
        report
            .invalidated
            .extend(checks.keys().map(|s| s.to_string()));
        report.reject(None, problem);
        Ok(report.finish(&plan_value))
    };
    let Some(mut sorted) = order(&plan_value, &checks) else {
        return reject(Blocked(
            "Contradictory selection or invalid dependency graph",
        ));
    };
    let binding = trust.scope.binding(plan);
    if let Some(current) = &trust.current_plan {
        if current.expected != plan_value
            && plan_checks(&current.expected)
                .and_then(|selected| order(&current.expected, &selected))
                .is_none()
        {
            return reject(Blocked(
                "Invalid trusted check selection or dependency graph",
            ));
        }
        if current.policy != trust.scope.policy(&plan_value) {
            return reject(Blocked("Repository, policy or scope conflict"));
        }
        if REVISIONS
            .iter()
            .any(|key| plan_value[key] != current.expected[key])
        {
            return reject(Invalid("Revision moved, recompute the plan"));
        }
        if current.expected != plan_value {
            return reject(Blocked("Plan differs from trusted check selection"));
        }
    }
    if checks.is_empty() {
        return reject(Invalid("No checks or no reliable time"));
    }
    let Batch { docs, invalid } = match index_results(results, &checks, trust) {
        Ok(batch) => batch,
        Err(reason) => return reject(Invalid(reason)),
    };
    // Verifying prerequisite bytes may be necessary to establish a failure even
    // when reusing those bytes would cost more than recomputing the check.
    let mut needed = BTreeSet::new();
    for &id in sorted.iter().rev() {
        if docs.get(id).is_some_and(|doc| {
            doc.value["outcome"] == "failed"
                && trust
                    .runs
                    .get(id)
                    .is_some_and(|run| run.result_binding == doc.binding)
        }) {
            needed.insert(id);
        }
        if needed.contains(id) {
            needed.extend(checks[id].dependencies.iter().copied());
        }
    }
    if invalid {
        sorted.retain(|id| needed.contains(id));
    }
    let mut verification_only = BTreeSet::new();
    let mut report = Report::default();
    for id in sorted {
        let Some(doc) = docs.get(id) else {
            report.reject(Some(id), Missing("No result"));
            continue;
        };
        let check = &checks[id];
        // Preserve equivalent component keys as local hints only. Neither a stale
        // pass nor a stale failure speaks for this candidate or its dependents.
        let economical = (check.artifacts.is_empty()
            || trust.costs.get(id).is_some_and(|cost| cost.worth_reusing()))
            && check.dependencies.is_disjoint(&verification_only);
        let result = check.component(
            &plan_value,
            doc,
            trust,
            &report.components,
            economical || needed.contains(id),
            cache,
        );
        let stale = if REVISIONS
            .iter()
            .any(|key| doc.value[key] != plan_value[key])
        {
            Some(Invalid("Result belongs to a different plan revision"))
        } else if !matches!(result, Err(Missing(_)))
            && check
                .dependencies
                .iter()
                .any(|&dep| report.invalidated.contains(dep))
        {
            Some(Invalid("Prerequisite requires verification"))
        } else {
            None
        };
        if let Some(reason) = stale {
            report.reject(Some(id), reason);
        } else if let Err(problem) = result {
            report.reject(Some(id), problem);
            continue;
        }
        if let Ok(key) = result {
            if !economical {
                verification_only.insert(id);
            }
            report.components.insert(id.into(), key);
        }
    }
    if invalid {
        // Discard all intermediate evidence and produce one order-independent reason.
        return reject(if report.blocked {
            Blocked("Authenticated required check failed in invalid batch")
        } else {
            Invalid("Malformed, unexpected or duplicate result")
        });
    }
    for id in verification_only {
        report.components.remove(id);
        report.reject(
            Some(id),
            Invalid("Artifact reuse cost unknown or excessive"),
        );
    }
    if report.components.len() == checks.len() && report.invalidated.is_empty() {
        let runs: BTreeMap<_, _> = docs.iter().map(|(id, doc)| (id, &doc.binding)).collect();
        let aggregate = sha256(
            json!([
                "aggregate-v1",
                binding,
                trust.head_generation,
                runs,
                report.components
            ])
            .to_string()
            .as_bytes(),
        );
        if !trust
            .approval
            .as_ref()
            .is_some_and(|a| a.aggregate == aggregate && trust.now < a.valid_until)
        {
            report.reject(None, Missing("No current independent aggregate approval"));
        }
        report.aggregate = Some(aggregate);
    }
    Ok(report.finish(&plan_value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const SCOPE: Scope<'static> = Scope {
        project: "one",
        trust_domain: "trusted",
    };
    const OTHER: Scope<'static> = Scope {
        project: "two",
        ..SCOPE
    };
    const UNTRUSTED: Scope<'static> = Scope {
        trust_domain: "untrusted",
        ..SCOPE
    };

    type Entries = Vec<(String, Vec<u8>)>;
    #[derive(Default)]
    struct Memory {
        data: BTreeMap<(String, String), Entries>,
        interrupt: bool,
    }

    impl Memory {
        fn entries(&mut self, scope: Scope<'_>) -> &mut Entries {
            self.data
                .entry((scope.project.into(), scope.trust_domain.into()))
                .or_default()
        }
    }

    impl BlobStore for Memory {
        fn inventory(
            &mut self,
            scope: Scope<'_>,
            limit: usize,
        ) -> Result<Vec<(String, u64)>, BlobError> {
            let entries = self.entries(scope);
            if entries.len() > limit {
                return Err(BlobError::Limit);
            }
            Ok(entries
                .iter()
                .map(|(k, v)| (k.clone(), v.len() as u64))
                .collect())
        }

        fn read(
            &mut self,
            scope: Scope<'_>,
            key: &str,
            size: u64,
        ) -> Result<Option<Vec<u8>>, BlobError> {
            if self.interrupt {
                return Err(BlobError::Unavailable);
            }
            let entries = self.entries(scope);
            let Some(i) = entries.iter().position(|(k, _)| k == key) else {
                return Ok(None);
            };
            if entries[i].1.len() as u64 > size {
                return Err(BlobError::Invalid);
            }
            let entry = entries.remove(i);
            let bytes = entry.1.clone();
            entries.push(entry);
            Ok(Some(bytes))
        }

        fn replace(
            &mut self,
            scope: Scope<'_>,
            key: &str,
            bytes: &[u8],
            evict: &[&str],
        ) -> Result<(), BlobError> {
            let mut next = self.entries(scope).clone();
            next.retain(|(k, _)| k != key && !evict.contains(&k.as_str()));
            next.push((key.into(), bytes.to_vec()));
            if self.interrupt {
                return Err(BlobError::Unavailable);
            }
            *self.entries(scope) = next;
            Ok(())
        }
    }

    fn cache() -> BlobCache<Memory> {
        BlobCache::new(Memory::default(), 2, 5)
    }

    const D: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
    const E: &str = "sha256:2222222222222222222222222222222222222222222222222222222222222222";
    const INPUTS: Inputs<'static> = Inputs {
        source_tree: D,
        dependencies: D,
        environment: D,
        toolchain: D,
        flags: D,
        recipe: D,
    };

    // Simulated independent authority. Mutations do not update its snapshot by default.
    struct Fixture {
        plan: Value,
        results: Vec<Value>,
        trust: Trust<'static>,
        cache: BlobCache<Memory>,
    }

    fn plan_binding(doc: &Value) -> PlanBinding {
        SCOPE.plan_binding(doc.to_string().as_bytes()).unwrap()
    }

    fn binding(doc: &Value) -> String {
        SCOPE.binding(doc.to_string().as_bytes())
    }

    impl Fixture {
        fn new() -> Self {
            let plan = json!({
                "schema_version":1,"repository":"example/project",
                "source_revision":"a".repeat(40),"base_revision":"b".repeat(40),
                "integration_candidate":"c".repeat(40),"policy_revision":D,
                "required_checks":[], "exclusions":[]
            });
            let mut fixture = Self {
                plan,
                results: vec![],
                trust: Trust {
                    scope: SCOPE,
                    now: utc(&json!("2026-12-19T10:30:00Z")).unwrap(),
                    current_plan: None,
                    head_generation: 1,
                    inputs: BTreeMap::new(),
                    runs: BTreeMap::new(),
                    approval: None,
                    costs: BTreeMap::new(),
                },
                cache: cache(),
            };
            fixture.add("core.test", BTreeMap::new());
            fixture
        }

        fn add(&mut self, id: &'static str, deps: BTreeMap<String, String>) {
            let mut result = self.plan.clone();
            let obj = result.as_object_mut().unwrap();
            obj.remove("required_checks");
            obj.remove("exclusions");
            let mut check = json!({
                "check_id":id, "input_fingerprint":D, "recipe_version":"1", "platform":"linux-x86_64"
            });
            obj.extend(check.as_object().unwrap().clone());
            check["dependencies"] = json!(deps.keys().collect::<Vec<_>>());
            check["selection_reason"] = json!("Core source changed");
            check["required_artifacts"] = json!([]);
            self.plan["required_checks"]
                .as_array_mut()
                .unwrap()
                .push(check);
            self.trust.current_plan = Some(plan_binding(&self.plan));
            obj.extend(json!({
                "actual_inputs":{"source_tree":D,"dependencies":D,"environment":D,"toolchain":D,"flags":D,"recipe":D},
                "provenance":{"executor":"fixture","run_id":"run-1"},
                "outcome":"passed","artifacts":[],"duration_ms":120,
                "completed_at":"2026-12-19T10:00:00Z","valid_until":"2026-12-19T11:00:00Z","failure":null
            }).as_object().unwrap().clone());
            self.trust.inputs.insert(id, INPUTS);
            self.trust.runs.insert(
                id,
                Attestation {
                    executor: "fixture",
                    run_id: "run-1",
                    result_binding: binding(&result),
                    dependencies: deps,
                },
            );
            self.results.push(result);
        }

        fn eval(&mut self) -> Evaluation {
            let results: Vec<_> = self.results.iter().map(Value::to_string).collect();
            let refs: Vec<_> = results.iter().map(|s| s.as_bytes()).collect();
            evaluate(
                self.plan.to_string().as_bytes(),
                &refs,
                &self.trust,
                &mut self.cache,
            )
            .unwrap()
        }

        fn attest_core(&mut self) {
            self.trust.runs.get_mut("core.test").unwrap().result_binding =
                binding(&self.results[0]);
        }

        fn approve(&mut self) {
            let prior = self.eval();
            assert_eq!(prior.decision["status"], "requires_verification");
            self.trust.approval = Some(Approval {
                aggregate: prior.aggregate.unwrap(),
                valid_until: self.trust.now + Duration::from_secs(60),
            });
            assert_eq!(self.eval().decision["status"], "ready");
        }

        fn rejected(&mut self, status: &str) {
            let ev = self.eval();
            assert_eq!(ev.decision["status"], status, "{:?}", ev.decision);
            assert!(ev.aggregate.is_none() && ev.components.is_empty());
        }
    }

    #[test]
    fn no_wire_document_can_supply_trust() {
        let mut f = Fixture::new();
        f.trust.current_plan = None;
        f.rejected("requires_verification");
        f.trust.current_plan = Some(plan_binding(&f.plan));
        let inputs = f.trust.inputs.remove("core.test").unwrap();
        f.rejected("requires_verification");
        f.trust.inputs.insert("core.test", inputs);
        f.trust.runs.clear();
        // Published T199 examples/decision.json.
        f.trust.current_plan = None;
        f.trust.inputs.clear();
        let expected = serde_json::from_str::<Value>(
            r#"{
  "schema_version": 1,
  "repository": "example/project",
  "source_revision": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "base_revision": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "integration_candidate": "cccccccccccccccccccccccccccccccccccccccc",
  "policy_revision": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
  "status": "requires_verification",
  "reasons": [
    "No independent executor attestation"
  ],
  "reused": [],
  "invalidated": [],
  "missing": [
    "core.test"
  ]
}
"#,
        )
        .unwrap();
        assert_eq!(f.eval().decision, expected);
        f.results[0]["trusted"] = json!(true);
        f.results[0]["approval"] = json!(D);
        f.rejected("requires_verification");
    }

    #[test]
    fn moved_heads_keep_only_local_equivalence_and_reset_approval() {
        for field in ["source_revision", "base_revision", "integration_candidate"] {
            let mut f = Fixture::new();
            f.approve();
            let original = f.eval();
            f.plan[field] = json!("d".repeat(40));
            f.rejected("requires_verification"); // submitted revisions are stale
            f.trust.current_plan = Some(plan_binding(&f.plan));
            let next = f.eval();
            assert_eq!(next.components, original.components);
            assert_eq!(next.decision["reused"], json!([]));
            assert_eq!(next.decision["invalidated"], json!(["core.test"]));
            assert!(next.aggregate.is_none());
            assert_eq!(next.decision["status"], "requires_verification");

            // Old wire data alone cannot establish even internal equivalence.
            let run = f.trust.runs.remove("core.test").unwrap();
            f.rejected("requires_verification");
            f.trust.runs.insert("core.test", run);
            f.trust.inputs.get_mut("core.test").unwrap().recipe = E;
            f.rejected("requires_verification");
            f.trust.inputs.insert("core.test", INPUTS);

            // Copying the new revision into an old run breaks authentication.
            f.results[0][field] = f.plan[field].clone();
            f.rejected("requires_verification");
            f.attest_core();
            let fresh = f.eval();
            assert_eq!(fresh.components, original.components);
            assert_eq!(fresh.decision["reused"], json!(["core.test"]));
            assert!(fresh.aggregate.is_some());
            assert_ne!(fresh.aggregate, original.aggregate);
            assert_eq!(fresh.decision["status"], "requires_verification");
            f.approve();
        }
    }

    #[test]
    fn approval_expires_and_is_bound_to_the_exact_run() {
        let mut f = Fixture::new();
        f.approve();
        let original = f.eval();
        f.trust.now += Duration::from_secs(60);
        assert_eq!(f.eval().decision["status"], "requires_verification");
        f.trust.now -= Duration::from_secs(60);
        f.results[0]["provenance"]["run_id"] = json!("run-2");
        f.trust.runs.get_mut("core.test").unwrap().run_id = "run-2";
        f.attest_core();
        let second = f.eval();
        assert_eq!(second.components, original.components);
        assert_ne!(second.aggregate, original.aggregate);
        assert_eq!(second.decision["status"], "requires_verification");
    }

    #[test]
    fn forged_pass_and_superseded_pass_are_rejected() {
        let mut f = Fixture::new();
        let pass = f.results[0].clone();
        f.results[0]["outcome"] = json!("interrupted");
        f.attest_core();
        f.rejected("requires_verification");
        f.results[0] = pass.clone();
        f.rejected("requires_verification"); // same executor and run ID
        f.results.push(pass);
        f.rejected("requires_verification");
        for provenance in [
            Value::Null,
            json!({}),
            json!({"executor":"fixture"}),
            json!({"run_id":"run-1","executor":"another"}),
        ] {
            let mut f = Fixture::new();
            f.results[0]["provenance"] = provenance;
            f.attest_core();
            f.rejected("requires_verification");
        }
        let mut f = Fixture::new();
        f.results[0].as_object_mut().unwrap().remove("provenance");
        f.attest_core();
        f.rejected("requires_verification");
    }

    #[test]
    fn failed_unknown_interrupted_and_policy_conflicts_never_reuse_or_leak() {
        for (outcome, status) in [
            ("failed", "blocked"),
            ("interrupted", "requires_verification"),
            ("unknown", "requires_verification"),
            ("passed", "requires_verification"),
        ] {
            let mut f = Fixture::new();
            f.results[0]["outcome"] = json!(outcome);
            f.results[0]["failure"] = json!("sensitive detail");
            f.attest_core();
            f.rejected(status);
            assert!(!f.eval().decision.to_string().contains("sensitive detail"));
        }
        for field in ["repository", "policy_revision"] {
            let mut f = Fixture::new();
            f.results[0][field] = json!(E);
            f.attest_core();
            f.rejected("requires_verification");
            f.plan[field] = json!(E);
            f.rejected("blocked");
        }
    }

    #[test]
    fn expiry_is_exclusive_and_calendar_validation_is_strict() {
        assert_eq!(
            utc(&json!("1970-01-01T00:00:00.1+00:00")),
            Some(UNIX_EPOCH + Duration::from_millis(100))
        );
        assert_eq!(
            utc(&json!("2000-02-29T00:00:00Z")),
            Some(UNIX_EPOCH + Duration::from_secs(951782400))
        );
        for (field, time) in [
            ("completed_at", "2026-12-19T10:30:00.000000001Z"),
            ("completed_at", "2026-02-29T10:00:00Z"),
            ("valid_until", "2026-12-19T10:30:00Z"),
            ("valid_until", "2026-12-19T09:00:00Z"),
            ("valid_until", "2026-12-19T23:00:00-03:00"),
            ("valid_until", "2026-12-19T24:00:00Z"),
            ("valid_until", "2026-12-19T11:00:00.Z"),
        ] {
            let mut f = Fixture::new();
            f.results[0][field] = json!(time);
            f.attest_core();
            f.rejected("requires_verification");
        }
    }

    #[test]
    fn head_rollback_does_not_restore_an_old_approval() {
        let mut f = Fixture::new();
        f.approve();
        let original = f.plan.clone();
        for source in [json!("e".repeat(40)), original["source_revision"].clone()] {
            f.plan["source_revision"] = source;
            f.trust.head_generation += 1;
            f.trust.current_plan = Some(plan_binding(&f.plan));
            let ev = f.eval();
            assert_eq!(ev.decision["status"], "requires_verification");
            if f.plan == original {
                assert_eq!(ev.decision["reused"], json!(["core.test"]));
                assert!(ev.aggregate.is_some());
            } else {
                assert_eq!(ev.decision["reused"], json!([]));
                assert!(ev.aggregate.is_none());
            }
        }
        assert_eq!(f.plan, original);
    }

    #[test]
    fn authenticated_results_still_need_all_independent_recipe_inputs() {
        for (name, _) in INPUTS.fields() {
            let mut f = Fixture::new();
            f.results[0]["actual_inputs"][name] = json!(E);
            f.attest_core();
            f.rejected("requires_verification");
            f.results[0]["actual_inputs"]
                .as_object_mut()
                .unwrap()
                .remove(name);
            f.attest_core();
            f.rejected("requires_verification");
        }
        for field in ["input_fingerprint", "platform", "recipe_version"] {
            let mut f = Fixture::new();
            f.results[0][field] = json!(E);
            f.attest_core();
            f.rejected("requires_verification");
        }
    }

    #[test]
    fn graph_must_be_closed_acyclic_and_unambiguous() {
        for deps in [
            json!(["absent"]),
            json!(["docs"]),
            json!(["core.test"]),
            json!(["pack"]),
        ] {
            let mut f = Fixture::new();
            let deps_of_pack = f.eval().components;
            f.add("pack", deps_of_pack);
            f.plan["required_checks"][0]["dependencies"] = deps;
            f.plan["exclusions"] = json!([{"check_id":"docs","reason":"no changes"}]);
            f.trust.current_plan = Some(plan_binding(&f.plan));
            f.rejected("blocked");
        }
        let mut f = Fixture::new();
        let mut contradictory = f.plan.clone();
        contradictory["source_revision"] = json!("e".repeat(40));
        contradictory["required_checks"][0]["dependencies"] = json!(["core.test"]);
        f.trust.current_plan = Some(plan_binding(&contradictory));
        f.rejected("blocked");
        f.plan["exclusions"] = json!([{"check_id":"core.test","reason":"conflict"}]);
        f.trust.current_plan = Some(plan_binding(&f.plan));
        f.rejected("blocked");
        f.plan["exclusions"] = json!([]);
        f.add("core.test", BTreeMap::new());
        f.rejected("blocked");
        f.plan["required_checks"] = json!([]);
        f.trust.current_plan = Some(plan_binding(&f.plan));
        f.rejected("requires_verification");
    }

    #[test]
    fn changed_prerequisites_invalidate_the_transitive_closure() {
        let mut f = Fixture::new();
        let deps = f.eval().components;
        f.add("pack", deps);
        let pack = f.eval().components["pack"].clone();
        f.add("deploy", BTreeMap::from([("pack".into(), pack)]));
        f.plan["required_checks"].as_array_mut().unwrap().reverse();
        f.trust.current_plan = Some(plan_binding(&f.plan));
        f.approve();
        // Even if the wire fingerprint is stale, the new dependency inputs have to
        // match the closure actually observed by pack and deploy.
        f.results[0]["actual_inputs"]["dependencies"] = json!(E);
        f.trust.inputs.get_mut("core.test").unwrap().dependencies = E;
        f.attest_core();
        let ev = f.eval();
        assert_eq!(ev.decision["reused"], json!(["core.test"]));
        assert_eq!(ev.decision["invalidated"], json!(["deploy", "pack"]));
        assert!(ev.aggregate.is_none());
        f.trust.runs.get_mut("pack").unwrap().dependencies = ev.components;
        let ev = f.eval();
        assert_eq!(ev.decision["invalidated"], json!(["deploy"]));
        f.results.remove(0);
        let ev = f.eval();
        assert_eq!(ev.decision["missing"], json!(["core.test"]));
        assert_eq!(ev.decision["invalidated"], json!(["deploy", "pack"]));
        assert!(ev.components.is_empty());
    }

    #[test]
    fn no_replay_into_another_project_or_trust_domain() {
        for scope in [OTHER, UNTRUSTED] {
            let mut f = Fixture::new();
            f.approve();
            f.trust.scope = scope;
            f.rejected("blocked");
            f.trust.current_plan = Some(scope.plan_binding(f.plan.to_string().as_bytes()).unwrap());
            f.rejected("requires_verification");
            f.trust.runs.get_mut("core.test").unwrap().result_binding =
                scope.binding(f.results[0].to_string().as_bytes());
            assert_eq!(f.eval().decision["status"], "requires_verification");
        }
    }

    #[test]
    fn required_outputs_must_be_available_intact_and_worth_reusing() {
        let mut f = Fixture::new();
        let key = sha256(b"abc");
        f.plan["required_checks"][0]["required_artifacts"] = json!(["one", "two"]);
        f.trust.current_plan = Some(plan_binding(&f.plan));
        f.results[0]["artifacts"] = json!([
            {"id":"one","digest":key,"size_bytes":3},
            {"id":"two","digest":key,"size_bytes":3}
        ]);
        f.attest_core();
        f.rejected("requires_verification"); // unknown costs
        f.trust.costs.insert(
            "core.test",
            Cost {
                read_ms: 1,
                verify_ms: 1,
                recompute_ms: 2,
            },
        );
        f.rejected("requires_verification");
        assert_eq!(f.cache.stats().skipped, 2);
        assert_eq!(f.cache.stats().misses, 0);
        f.trust.costs.get_mut("core.test").unwrap().recompute_ms = 3;
        f.cache.put(OTHER, &key, b"abc").unwrap();
        f.rejected("requires_verification");
        assert_eq!(f.cache.stats().misses, 1);
        f.cache.put(SCOPE, &key, b"abc").unwrap();
        f.approve();
        assert_eq!(f.cache.stats().hits, 2); // one read per evaluation for the shared digest
        f.cache.store.interrupt = true;
        f.rejected("requires_verification");
        f.cache.store.interrupt = false;
        f.cache.store.entries(SCOPE)[0].1[0] ^= 1;
        f.rejected("requires_verification");
        assert_eq!(f.cache.stats().corrupt, 1);
        f.cache.put(SCOPE, &key, b"abc").unwrap();
        f.results[0]["artifacts"][1]["size_bytes"] = json!(2);
        f.attest_core();
        f.rejected("requires_verification");
        f.results[0]["artifacts"].as_array_mut().unwrap().pop();
        f.attest_core();
        f.rejected("requires_verification");
    }

    #[test]
    fn malformed_or_ambiguous_wire_is_rejected() {
        assert!(document(br#"{"a":"a:\"b","b":{"x":1,"\u0078":2}}"#).is_none());
        assert!(document(br#"{"a":"a:\"b","b":{"x":1}}"#).is_some());
        assert!(document(br#"{} {}"#).is_none());
        assert!(document(&vec![b' '; MAX_DOCUMENT + 1]).is_none());
        for (key, value) in [
            ("source_revision", json!("deadbee")),
            ("base_revision", json!("0".repeat(40))),
            ("integration_candidate", json!("z".repeat(40))),
            ("policy_revision", json!("sha256:deadbeef")),
            ("schema_version", json!(2)),
        ] {
            let mut f = Fixture::new();
            f.plan[key] = value;
            assert!(evaluate(f.plan.to_string().as_bytes(), &[], &f.trust, &mut f.cache).is_err());
        }
        let mut f = Fixture::new();
        f.results[0]["schema_version"] = json!(2);
        f.attest_core();
        f.rejected("requires_verification");
    }

    #[test]
    fn stale_prerequisite_disqualifies_current_consumer_and_cannot_block() {
        let mut f = Fixture::new();
        let deps = f.eval().components;
        f.add("consumer", deps);
        f.approve();
        let original = f.eval();
        f.results[0]["integration_candidate"] = json!("d".repeat(40));
        f.attest_core();
        let moved = f.eval();
        assert_eq!(original.components, moved.components);
        assert!(moved.aggregate.is_none());
        assert_eq!(
            moved.decision["invalidated"],
            json!(["core.test", "consumer"])
        );
        assert_eq!(moved.decision["reused"], json!([]));
        f.results[0]["outcome"] = json!("failed");
        f.attest_core();
        f.rejected("requires_verification");
    }

    #[test]
    fn mixed_batch_preserves_only_applicable_failure_in_either_order() {
        let mut f = Fixture::new();
        f.add("another", BTreeMap::new());
        let pass = f.results[0].clone();
        let mut failure = pass.clone();
        failure["outcome"] = json!("failed");
        failure["failure"] = json!("private detail");
        let mut malformed = f.results[1].clone();
        malformed["duration_ms"] = json!(false);
        f.results = vec![failure.clone(), malformed.clone()];
        f.rejected("requires_verification"); // original pass is still attested
        f.attest_core();
        for sibling in [
            malformed.clone(),
            json!(null),
            failure.clone(),
            pass,
            json!({"private":true}),
        ] {
            f.results = vec![failure.clone(), sibling];
            for _ in 0..2 {
                let ev = f.eval();
                assert_eq!(ev.decision["status"], "blocked");
                assert_eq!(
                    ev.decision["reasons"],
                    json!(["Authenticated required check failed in invalid batch"])
                );
                assert_eq!(ev.decision["invalidated"], json!(["core.test", "another"]));
                assert_eq!(ev.decision["reused"], json!([]));
                assert!(ev.aggregate.is_none() && ev.components.is_empty());
                assert!(!ev.decision.to_string().contains("private"));
                f.results.reverse();
            }
        }
        for (field, value) in [
            ("integration_candidate", json!("d".repeat(40))),
            ("valid_until", json!("2026-12-19T10:30:00Z")),
            ("input_fingerprint", json!(E)),
        ] {
            f.results = vec![failure.clone(), malformed.clone()];
            f.results[0][field] = value;
            f.attest_core();
            f.rejected("requires_verification");
        }
    }

    #[test]
    fn duplicate_pass_never_authorizes_reuse_or_hides_a_dependent_failure() {
        let mut f = Fixture::new();
        let deps = f.eval().components;
        f.add("consumer", deps);
        f.approve();
        f.results.push(f.results[0].clone());
        f.rejected("requires_verification");
        f.results[1]["outcome"] = json!("failed");
        f.trust.runs.get_mut("consumer").unwrap().result_binding = binding(&f.results[1]);
        f.rejected("blocked");

        // The current duplicate lacks an attestation. An authenticated, equivalent
        // old prerequisite cannot make this consumer's failure applicable.
        f.results[0]["integration_candidate"] = json!("d".repeat(40));
        f.attest_core();
        f.rejected("requires_verification");
        f.results[0] = f.results[2].clone();
        f.attest_core();
        f.rejected("blocked");
        f.trust
            .runs
            .get_mut("consumer")
            .unwrap()
            .dependencies
            .clear();
        f.rejected("requires_verification");
    }

    #[test]
    fn utc_fraction_is_optional_and_exact_to_six_digits() {
        for suffix in ["Z", "+00:00"] {
            for (fraction, micros) in [
                ("", 0),
                (".1", 100000),
                (".12", 120000),
                (".123", 123000),
                (".1234", 123400),
                (".12345", 123450),
                (".123456", 123456),
                (".000001", 1),
            ] {
                let stamp = format!("1970-01-01T00:00:00{fraction}{suffix}");
                assert_eq!(
                    utc(&json!(stamp)),
                    Some(UNIX_EPOCH + Duration::from_micros(micros))
                );
            }
            for invalid in [".", ".1234567", ".1x"] {
                assert!(utc(&json!(format!("1970-01-01T00:00:00{invalid}{suffix}"))).is_none());
            }
        }
    }

    #[test]
    fn incomplete_plan_or_unmeasured_result_cannot_retain_approval() {
        let mut f = Fixture::new();
        f.approve();
        for missing in [Value::Null, json!(""), json!("sha256:abc")] {
            let mut plan = f.plan.clone();
            plan["required_checks"][0]["input_fingerprint"] = missing;
            assert!(evaluate(plan.to_string().as_bytes(), &[], &f.trust, &mut f.cache).is_err());
        }
        f.results.clear();
        let ev = f.eval();
        assert_eq!(ev.decision["status"], "requires_verification");
        assert_eq!(ev.decision["missing"], json!(["core.test"]));
        assert!(ev.aggregate.is_none());
    }

    #[test]
    fn artifact_cost_cannot_mask_an_applicable_failure() {
        let mut f = Fixture::new();
        let key = sha256(b"abc");
        f.plan["required_checks"][0]["required_artifacts"] = json!(["output"]);
        f.trust.current_plan = Some(plan_binding(&f.plan));
        f.results[0]["artifacts"] = json!([{"id":"output","digest":key,"size_bytes":3}]);
        f.attest_core();
        f.cache.put(SCOPE, &key, b"abc").unwrap();
        f.trust.costs.insert(
            "core.test",
            Cost {
                read_ms: 1,
                verify_ms: 1,
                recompute_ms: 3,
            },
        );
        let deps = f.eval().components;
        f.add("consumer", deps);
        f.results[1]["outcome"] = json!("failed");
        f.trust.runs.get_mut("consumer").unwrap().result_binding = binding(&f.results[1]);
        f.trust.costs.clear();
        f.rejected("blocked");
        f.trust.costs.insert(
            "core.test",
            Cost {
                read_ms: 2,
                verify_ms: 1,
                recompute_ms: 3,
            },
        );
        f.rejected("blocked");
        f.results.push(Value::Null);
        f.rejected("blocked");
        f.cache.store.entries(SCOPE)[0].1[0] ^= 1;
        f.rejected("requires_verification");
    }

    #[test]
    fn omitted_results_and_unmatched_measurements_have_distinct_buckets() {
        let mut f = Fixture::new();
        let deps = f.eval().components;
        f.add("consumer", deps);
        let consumer = f.results.pop().unwrap();
        let d = f.eval().decision;
        assert_eq!(d["reused"], json!(["core.test"]));
        assert_eq!(d["missing"], json!(["consumer"]));
        f.results.push(consumer);
        f.trust.inputs.remove("consumer");
        let d = f.eval().decision;
        assert_eq!(d["invalidated"], json!(["consumer"]));
        assert_eq!(d["missing"], json!([]));
        assert_eq!(d["status"], "requires_verification");
        f.trust.runs.remove("consumer");
        f.trust.inputs.remove("core.test");
        let d = f.eval().decision;
        assert_eq!(d["invalidated"], json!(["core.test"]));
        assert_eq!(d["missing"], json!(["consumer"]));
    }

    #[test]
    fn malformed_sibling_invalidates_the_whole_batch_before_reuse() {
        let mut f = Fixture::new();
        f.add("another", BTreeMap::new());
        f.approve();
        let valid = f.results[1].clone();
        for (key, bad) in [
            ("duration_ms", json!(1.5)),
            ("actual_inputs", json!({"recipe":D})),
            (
                "provenance",
                json!({"executor":"fixture","run_id":"run-1","trusted":true}),
            ),
            ("outcome", json!("success")),
            ("failure", json!("contradictory pass")),
            ("input_fingerprint", Value::Null),
            ("completed_at", json!("2026-12-19T10:00:00.0000001Z")),
            ("valid_until", valid["completed_at"].clone()),
        ] {
            f.results[1] = valid.clone();
            f.results[1][key] = bad;
            let ev = f.eval();
            assert_eq!(ev.decision["status"], "requires_verification");
            assert_eq!(ev.decision["invalidated"], json!(["core.test", "another"]));
            assert_eq!(
                ev.decision["reasons"],
                json!(["Malformed, unexpected or duplicate result"])
            );
            assert!(ev.aggregate.is_none() && ev.components.is_empty());
        }
    }

    #[test]
    fn v1_independent_git_widths_and_token_and_list_constraints() {
        let mut f = Fixture::new();
        f.plan["source_revision"] = json!("f".repeat(64));
        f.results[0]["source_revision"] = f.plan["source_revision"].clone();
        f.attest_core();
        f.trust.current_plan = Some(
            SCOPE
                .plan_binding(&serde_json::to_vec_pretty(&f.plan).unwrap())
                .unwrap(),
        );
        f.approve();
        for (key, bad) in [
            ("check_id", json!("core test")),
            ("dependencies", json!(["a", "a"])),
            ("required_artifacts", json!(["bad name"])),
            ("selection_reason", json!(" ")),
        ] {
            let mut plan = f.plan.clone();
            plan["required_checks"][0][key] = bad;
            assert!(evaluate(plan.to_string().as_bytes(), &[], &f.trust, &mut f.cache).is_err());
        }
    }

    #[test]
    fn measure_exact_decisions() {
        let mut f = Fixture::new();
        let deps = f.eval().components;
        f.add("pack", deps);
        f.approve();
        let plan = f.plan.to_string();
        let docs: Vec<_> = f.results.iter().map(Value::to_string).collect();
        let results: Vec<_> = docs.iter().rev().map(|s| s.as_bytes()).collect();
        let start = Instant::now();
        for _ in 0..256 {
            let ev = evaluate(plan.as_bytes(), &results, &f.trust, &mut f.cache).unwrap();
            assert_eq!(ev.decision["status"], "ready");
        }
        eprintln!(
            "256 decisions with two dependent checks in {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn scope_size_and_digest_are_all_required() {
        let mut c = cache();
        let key = sha256(b"abc");
        assert_eq!(
            key,
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(c.put(SCOPE, &key, b"bad"), Err(BlobError::Invalid));
        c.put(SCOPE, &key, b"abc").unwrap();
        assert_eq!(c.get(OTHER, &key, 3), None);
        assert_eq!(c.get(UNTRUSTED, &key, 3), None);
        assert_eq!(c.get(SCOPE, &key, 4), None);
        c.store.entries(SCOPE)[0].1[0] ^= 1;
        assert_eq!(c.get(SCOPE, &key, 3), None);
        assert_eq!(c.stats().corrupt, 2);
        assert_eq!(c.stats().misses, 4);
        assert_eq!(c.stats().hits, 0);
    }

    #[test]
    fn eviction_is_bounded_scoped_and_atomic() {
        let mut c = cache();
        let (a, b, d) = (sha256(b"aa"), sha256(b"b"), sha256(b"dd"));
        c.put(OTHER, &a, b"aa").unwrap();
        c.put(SCOPE, &a, b"aa").unwrap();
        c.put(SCOPE, &a, b"aa").unwrap();
        c.put(SCOPE, &b, b"b").unwrap();
        assert!(c.get(SCOPE, &a, 2).is_some());
        let before = c.store.data.clone();
        c.store.interrupt = true;
        assert_eq!(c.put(SCOPE, &d, b"dd"), Err(BlobError::Unavailable));
        assert!(c.get(SCOPE, &a, 2).is_none());
        assert_eq!(c.store.data, before);
        assert_eq!(c.stats().evicted, 0);
        c.store.interrupt = false;
        c.put(SCOPE, &d, b"dd").unwrap();
        assert_eq!(c.stats().evicted, 1);
        assert!(c.get(SCOPE, &b, 1).is_none());
        assert!(c.get(SCOPE, &a, 2).is_some());
        assert_eq!(
            c.put(SCOPE, &sha256(b"123456"), b"123456"),
            Err(BlobError::Limit)
        );
        c.put(SCOPE, &sha256(b"12345"), b"12345").unwrap();
        assert_eq!(c.stats().evicted, 3);
        assert!(c.get(OTHER, &a, 2).is_some());
    }

    #[test]
    fn reuse_must_be_strictly_cheaper() {
        let cost = Cost {
            read_ms: 2,
            verify_ms: 3,
            recompute_ms: 6,
        };
        assert!(cost.worth_reusing());
        for read_ms in [3, 4, u64::MAX] {
            assert!(!Cost { read_ms, ..cost }.worth_reusing());
        }
    }

    #[test]
    fn measure_blob_reads() {
        let bytes = vec![42; 16 * 1024];
        let key = sha256(&bytes);
        let mut c = BlobCache::new(Memory::default(), 1, bytes.len() as u64);
        c.put(SCOPE, &key, &bytes).unwrap();
        for scope in [SCOPE, OTHER] {
            let start = Instant::now();
            for _ in 0..256 {
                std::hint::black_box(c.get(scope, &key, bytes.len() as u64));
            }
            eprintln!(
                "256 reads of 16 KiB in {:?}, cumulative {:?}",
                start.elapsed(),
                c.stats()
            );
        }
        assert_eq!((c.stats().hits, c.stats().misses), (256, 256));
    }
}
