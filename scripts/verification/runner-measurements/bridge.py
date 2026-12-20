"""Immediate, host-only T223 measurements to T217 receipt handoff. No transport or CLI."""

from dataclasses import asdict, dataclass, replace
from datetime import datetime, timedelta, timezone
from threading import Lock, get_ident
from typing import Callable, Protocol

from exporter import (Export, Profile, Snapshot, GROUPS, TOOLS, MIB, scopes,
                      _digest, _encode, _facts, _manifests, _measure, _profile, _sha, _time, _tools)


@dataclass(frozen=True, repr=False)
class Grant:
    """Current host enrollment and prevalidated T217 run. Never deserialize a worker grant."""
    enrollment: str
    profile: Profile
    request_id: str
    rust_requirements: bytes
    npm_requirements: bytes
    plan_binding: str
    check_id: str
    executor: str
    run_id: str
    challenge: bytes
    platform: str
    recipe_version: str
    components: tuple[tuple[str, str], ...]
    issued_ms: int
    expires_ms: int


@dataclass(frozen=True, repr=False)
class Capture:
    """Immutable inputs to the private transport. Expected hashes are not proof of execution."""
    grant: Grant
    plan: bytes
    records: tuple
    observations: tuple[tuple[str, bytes], ...]
    inventories: tuple[tuple[str, bytes], ...]
    expected: tuple[tuple[str, str], ...]


@dataclass(frozen=True, repr=False)
class Evidence:
    """Projection of the private T217 Evidence borrowed during Pending::handoff."""
    executor: str
    run_id: str
    result_binding: str
    dependencies: tuple[tuple[str, str], ...]
    project: str
    trust_domain: str
    head_generation: int
    plan_binding: str
    check_id: str
    log_digest: str
    log_size: int
    exit_code: int
    completed_ms: int
    checked_ms: int


class Host(Protocol):
    """Injected by the protected host only. Every error or unavailable method closes the bridge."""

    def current(self) -> tuple[Grant, int] | None:
        """Recheck enrollment, grant, snapshot, plan and revocation. Return trusted Unix ms."""
        ...

    def authenticate(self, grant: Grant, purpose: str, raw: bytes) -> bool:
        """Verify independent provenance for the exact bytes, purpose, enrollment and run."""
        ...

    def claim_and_handoff(self, capture: Capture,
                          receive: Callable[[Capture, bytes, Evidence], bool]) -> None:
        """Atomically spend request, run ID and challenge durably, including on interruption.

        Call receive inline only inside this authenticated run's T217 Pending::handoff.
        Supply the original capture, exact result bytes and borrowed private evidence.
        """
        ...


class _Reject(Exception):
    pass


def _require(ok):
    if not ok:
        raise _Reject


def _bounded(raw):
    return type(raw) is bytes and 0 < len(raw) <= MIB


def _token(s):
    return type(s) is str and 0 < len(s) <= 256 and s.isascii() and s.isprintable() and " " not in s


def _binding(ctx, raw):
    # T217 and T202 bind the exact document, including whitespace.
    return _sha(_encode([ctx.project, ctx.trust_domain, _sha(raw)]))


def _utc(ms):
    instant = datetime(1970, 1, 1, tzinfo=timezone.utc) + timedelta(milliseconds=ms)
    return instant.isoformat(timespec="milliseconds").replace("+00:00", "Z")


def _inventory(suitability, authority, grant, kind, raw, measured, now, max_age):
    requirements = grant.rust_requirements if kind == "rust" else grant.npm_requirements
    _require(_bounded(requirements) and _bounded(raw))
    expected = suitability.parse_json(requirements)
    advice = suitability.assess(
        expected, raw, now=now, max_age=max_age,
        authenticate=lambda data: authority.authenticate(grant, "inventory." + kind, data),
    )
    _require(advice == {"status": "suitable", "reason": "matched"})
    # Suitability compares against the host requirements. Also join the actual
    # authenticated inventory to this particular exporter snapshot.
    doc = suitability.parse_json(raw)
    ctx = grant.profile.context
    _require(doc["kind"] == kind and doc["project"] == ctx.project
             and doc["runner"] == ctx.runner and doc["trust_domain"] == ctx.trust_domain
             and doc["target"] == ctx.target and "sha256:" + doc["policy_sha256"] == ctx.policy_revision
             and _sha(doc["runner_image_sha256"].encode()) == measured["image"]
             and int(doc["runner_image_sha256"], 16) != 0)
    for name in TOOLS[kind]:
        tool = doc["tools"][name]
        _require("sha256:" + tool["sha256"] == measured[name]
                 and _sha(tool["version"].encode()) == measured[name + ".version"])
    manifest, lock = (("package.json", "package-lock.json") if kind == "npm"
                      else ("src-tauri/Cargo.toml", "src-tauri/Cargo.lock"))
    inputs = doc["inputs"]
    _require("sha256:" + inputs["manifest"] == measured[manifest]
             and "sha256:" + inputs["lock"] == measured[lock]
             and all(int(value, 16) != 0 for value in inputs.values()))
    return doc


def _expected(p, parser, grant, facts, plan, controls):
    ctx = grant.profile.context
    _require(_bounded(plan) and _binding(ctx, plan) == grant.plan_binding)
    doc = parser(plan)
    target = p.TARGET
    source = {"base": target["base_revision"], "head": target["source_revision"],
              "candidate": target["integration_candidate"], "git_tree": target["git_tree"]}
    recipes = p.adapter.RECIPES
    # T214 pins T229, a structural change. Reuse its full selection, including
    # reasons, order and external gates. Never derive scope from submitted JSON.
    reasons = p.adapter.select_checks([], structural=True)
    planned = p.adapter._plan(source["base"], source["head"], source["candidate"],
                              source["git_tree"], ctx.policy_revision, controls, reasons)
    _require(type(doc["schema_version"]) is int and doc == planned
             and ctx.policy_revision == controls["policy_revision"]
             and p.adapter.digest(source) == facts["source_tree"]
             and p.adapter.digest({k: asdict(v) for k, v in recipes.items()}) == facts["recipe_definitions"])
    fingerprints = {c["check_id"]: c["input_fingerprint"] for c in planned["required_checks"]}
    recipe = recipes[grant.check_id]
    _require(recipe.argv is not None and grant.platform == recipe.platform
             and grant.recipe_version == recipe.recipe_version)
    # T214 recipe gates use plan fingerprints. T217 carries separate direct
    # component keys from T202, even when there are no prerequisite artifacts.
    _require(type(grant.components) is tuple and len(grant.components) == len(recipe.dependencies)
             and all(type(pair) is tuple and len(pair) == 2 and _token(pair[0])
                     and _digest(pair[1]) for pair in grant.components)
             and grant.components == tuple(sorted(grant.components))
             and dict(grant.components).keys() == set(recipe.dependencies))
    expected = p.adapter.inputs_for(grant.check_id, source, ctx.policy_revision, controls, fingerprints)
    return tuple(sorted(expected.items()))


def _capture(p, collector, suitability, authority, grant, now_ms, host, facts, snapshot,
             exported, inventories, plan):
    profile = grant.profile
    _require(type(host) is p.Host and type(profile) is Profile and type(snapshot) is Snapshot
             and type(exported) is Export and type(host.records) is dict
             and host.records.keys() == {"policy_revision"}
             and type(exported.records) is dict and exported.records.keys() == GROUPS.keys()
             and type(exported.observations) is dict and exported.observations.keys() == TOOLS.keys()
             and type(inventories) is dict and inventories.keys() == TOOLS.keys()
             and snapshot.request_id == grant.request_id
             and _time(host.now) and 0 < host.now <= now_ms // 1000)
    facts = _facts(p, facts)
    pins = _profile(profile, snapshot, host)
    records = host.records | exported.records
    observations = exported.observations.copy()
    inventories = inventories.copy()
    now = now_ms // 1000
    controls, _ = p.control_inputs(replace(host, now=now, records=records.copy()), facts)
    _require(controls.keys() == records.keys())
    measured = _measure(snapshot, facts, pins)
    ctx = profile.context
    requested = scopes(p, collector, host, facts, profile, grant.request_id)
    _require(_time(profile.valid_from) and _time(profile.expires_at)
             and _time(snapshot.observed_at) and _time(snapshot.expires_at)
             and profile.valid_from <= snapshot.observed_at <= now)
    times = [(r.observed_at, r.expires_at) for r in records.values()]
    times.append((snapshot.observed_at, min(snapshot.expires_at, profile.expires_at)))
    inputs = {}
    for kind, scope in requested.items():
        raw = observations[kind]
        _require(_bounded(raw) and authority.authenticate(grant, "collector." + kind, raw) is True)
        started = _tools(collector, scope, raw, pins, measured)
        _require(snapshot.observed_at <= started <= now)
        doc = _inventory(suitability, authority, grant, kind, inventories[kind],
                         measured, now, host.max_age)
        _require(profile.valid_from <= doc["observed_at"])
        times.append((doc["observed_at"], doc["expires_at"]))
        inputs[kind] = doc["inputs"]
    _require(_sha(_encode(inputs)) == measured["offline_inputs"])
    manifests = _manifests(ctx, pins, measured)
    for key, raw in manifests.items():
        record = records[key]
        _require(record.manifest == raw and record.observed_at == snapshot.observed_at
                 and record.expires_at == records["environment"].expires_at)
    # Never extend a lease by converting whole seconds to milliseconds. At
    # age == max_age T214/T223 still allow the current second.
    for observed, expires in times:
        _require(_time(observed) and _time(expires) and observed <= now
                 and grant.expires_ms <= 1000 * min(expires, observed + host.max_age + 1))
    expected = _expected(p, suitability.parse_json, grant, facts, plan, controls)
    return Capture(grant, plan, tuple(sorted(records.items())), tuple(sorted(observations.items())),
                   tuple(sorted(inventories.items())), expected)


def _receipt(parser, capture, raw, evidence, start_ms, now_ms):
    grant = capture.grant
    ctx = grant.profile.context
    _require(_bounded(raw) and type(evidence) is Evidence
             and evidence.executor == grant.executor and evidence.run_id == grant.run_id
             and evidence.check_id == grant.check_id and evidence.dependencies == grant.components
             and evidence.project == ctx.project and evidence.trust_domain == ctx.trust_domain
             and type(evidence.head_generation) is int and evidence.head_generation == ctx.head_generation
             and evidence.plan_binding == grant.plan_binding
             and evidence.result_binding == _binding(ctx, raw)
             and _digest(evidence.log_digest) and _time(evidence.log_size) and evidence.log_size <= 8 * MIB
             and _time(evidence.completed_ms) and _time(evidence.checked_ms)
             and start_ms <= evidence.completed_ms <= evidence.checked_ms <= now_ms
             and type(evidence.exit_code) is int and 0 <= evidence.exit_code <= 255)
    result = parser(raw)
    plan = parser(capture.plan)
    check = next(c for c in plan["required_checks"] if c["check_id"] == grant.check_id)
    success = evidence.exit_code == 0
    fields = {"schema_version", "repository", "source_revision", "base_revision",
              "integration_candidate", "policy_revision", "check_id", "input_fingerprint",
              "recipe_version", "platform", "actual_inputs", "provenance", "outcome",
              "artifacts", "duration_ms", "completed_at", "valid_until", "failure"}
    _require(type(result) is dict and result.keys() == fields)
    # Only T217 can re-read the immutable bytes. Reject impossible projections
    # even if the transport supplied a binding to the malformed result.
    required = set(check["required_artifacts"])
    artifacts = result["artifacts"]
    _require(type(artifacts) is list and len(artifacts) <= len(required))
    total = evidence.log_size
    for item in artifacts:
        _require(type(item) is dict and item.keys() == {"id", "digest", "size_bytes"}
                 and _digest(item["digest"]) and _time(item["size_bytes"])
                 and item["id"] in required)
        required.remove(item["id"])
        total += item["size_bytes"]
    _require(total <= 8 * MIB and (not success or not required))
    _require(type(result["schema_version"]) is int and result["schema_version"] == 1
             and all(result[k] == plan[k] for k in ("repository", "base_revision", "source_revision",
                                                     "integration_candidate", "policy_revision"))
             and all(result[k] == check[k] for k in ("check_id", "platform", "recipe_version",
                                                      "input_fingerprint"))
             and result["provenance"] == {"executor": grant.executor, "run_id": grant.run_id}
             and result["actual_inputs"] == dict(capture.expected)
             and result["outcome"] == ("passed" if success else "failed")
             and result["failure"] == (None if success else "Check exited unsuccessfully")
             and result["completed_at"] == _utc(evidence.completed_ms)
             and result["valid_until"] == _utc(grant.expires_ms)
             and _time(result["duration_ms"])
             and result["duration_ms"] <= evidence.completed_ms - start_ms)


class Bridge:
    """One host session. Never accept a grant, verifier or receipt from the request."""

    def __init__(self, preflight, collector, suitability, host, authority: Host | None = None):
        self.p = preflight
        self.collector = collector
        self.suitability = suitability
        self.host = host
        self.authority = authority
        self._lock = Lock()
        self._spent = set()
        self._last = 0

    def _current(self, expected=None):
        grant, now = self.authority.current()
        _require(type(grant) is Grant and (expected is None or grant == expected)
                 and _time(now) and self._last <= now
                 and _time(grant.issued_ms) and _time(grant.expires_ms)
                 and grant.issued_ms <= now < grant.expires_ms < 4_102_444_800_000
                 and all(_token(v) for v in (grant.enrollment, grant.request_id, grant.executor,
                                             grant.run_id, grant.check_id))
                 and type(grant.challenge) is bytes and len(grant.challenge) == 32
                 and any(grant.challenge))
        self._last = now
        return grant, now

    def handoff(self, *, enrollment, check_id, plan, facts, snapshot, exported, inventories, consume):
        """Deliver the original T217 bytes/evidence synchronously once, or return False.

        True means delivery, including delivery of an authenticated failure.
        Concurrent/reentrant calls fail closed. Never expose transport error text.
        """
        if self.authority is None or not self._lock.acquire(blocking=False):
            return False
        try:
            grant, now = self._current()
            _require(enrollment == grant.enrollment and check_id == grant.check_id and callable(consume))
            keys = {("challenge", grant.challenge), ("run", grant.run_id),
                    ("request", grant.request_id)}
            _require(len(self._spent) < 3 * 4096 and self._spent.isdisjoint(keys))

            def inspect(at):
                return _capture(self.p, self.collector, self.suitability, self.authority, grant, at,
                                self.host, facts, snapshot, exported, inventories, plan)

            capture = inspect(now)
            _, start = self._current(grant)
            # Spend before crossing the boundary. Lost replies and interruptions
            # cannot be retried. The host must also enforce this across sessions.
            self._spent.update(keys)
            owner = get_ident()
            active, delivered = True, False

            def receive(original, raw, evidence):
                nonlocal active, delivered
                if not active or get_ident() != owner:
                    return False
                active = False
                _, finished = self._current(grant)
                _require(type(original) is Capture and original == capture)
                _receipt(self.suitability.parse_json, capture, raw, evidence, start, finished)
                _require(inspect(finished) == capture)
                self._current(grant)
                consume(raw, evidence)
                delivered = True
                return True

            try:
                self.authority.claim_and_handoff(capture, receive)
            finally:
                active = False
            return delivered
        except Exception:
            return False
        finally:
            self._lock.release()
