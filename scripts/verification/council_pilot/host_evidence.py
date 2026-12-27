"""Pilot adapter: project trusted Council host facts onto ``evidence.reusable``.

Opt-in and observation-only. Nothing in Council calls this module. It grants no
approval, skips no check, changes no CI and no production trust. It has no
command line and reads no environment variable, clock, network or repository
file. The only file it loads is the sibling ``evidence.py`` from its own folder.

What it consumes
----------------
Typed, in-memory mirrors of contracts that already exist in Council's host:

* ``src-tauri/src/optimization/eligibility.rs``: ``Host`` (``current``,
  ``policy``, ``receipts``, ``evidence``, ``reviews``, ``approval``) with its
  ``Target``, ``Actor``, ``Policy``, ``Attestation``, ``Receipt``, ``Binding``,
  ``Record``, ``FormalReview`` and ``Approval``, and the ``Decision`` of its
  ``evaluate``. The field names here are the Rust field names.
* ``src-tauri/src/verify/mod.rs``: one ``Record`` row of ``runs.sqlite``
  (``VerifyRun``, same columns in the same order) and the run key
  (``verify_key`` repeats ``key`` byte for byte).

``assess(authority, request)`` never raises. It accepts only when all hold:

1. ``authority`` is a live handle this module issued (see below);
2. the host's own ``eligibility::evaluate`` said ``shadow_ready`` for the
   snapshot, and the same rules, repeated here, agree: existing CI, shadow
   evaluation enabled, protected policy, one receipt per required check for the
   current project, trust domain, head generation and plan, exit code 0, not
   expired, an executor that is not the worker, enough formal reviews by actors
   independent of the worker, the executors and each other, and a separate
   approval by a principal that is none of them;
3. the receipt of the requested recipe names a run the host's verify service
   recorded as ``passed`` and reusable, for a pinned commit, whose key equals
   the key recomputed from what the caller measured itself (project, tree,
   folder, argument list, toolchain output, platform);
4. the snapshot is fresh against the caller's clock and is not a replay;
5. the sibling ``evidence.reusable`` returns exactly ``True`` for the
   projection.

Anything else is refused with a reason code: a missing, revoked, copied or
home-made authority, a dict, JSON text or any other payload in place of a typed
fact, a subclass, a missing or extra request field, the same principal in two
roles, stale or replayed facts, and any mismatch of recipe, artifact (tree,
result binding, aggregate), revision, policy or run.

Where the trust is, and what this module cannot do
--------------------------------------------------
Facts enter only through a call on an ``Authority`` handle, never as data.
The only handles that work today come from ``bind_synthetic`` (test doubles),
and their outcomes say ``synthetic: True`` with ``reusable`` false.

``bind_host`` always returns ``None``. A callback proves nothing about who
supplies it, and Council has no authenticated channel from its host to this
module: ``eligibility.rs`` has no wire format, Council has no production
implementation of its ``Host`` trait, and nothing signs or seals a snapshot. So
host authority is unavailable, every non-synthetic path fails closed, and
``Outcome.reusable`` is false for every outcome this module can produce. No
live reuse has been observed or is claimed. Making ``bind_host`` work needs a
host-side authentication contract first; that is a production trust change and
outside this pilot.

Each snapshot is used once: an authority refuses a snapshot whose host clock is
not later than the last one it read, so a stored or repeated snapshot is a
replay even while its facts are still fresh.

That a receipt's ``run.run_id`` is the id of a verify run is this pilot's
requirement on the host, not something Council does today. Producer and
reviewer are both host facts: the receipt's ``executor_principal`` and the
``principal`` of the independent approval.

Projection onto ``evidence``'s fields
-------------------------------------
============  ==================================  ===================================
field         ``expected`` (caller + live view)   ``record`` (stored host facts)
============  ==================================  ===================================
recipe        request                             receipt ``run.check_id``
revision      request                             verify run ``source`` (``commit …``)
tree          request                             verify run ``tree``
toolchain     recomputed verify key               verify run ``key``
command       request argument list               the same list, once the key and the
                                                  joined text both match the run
environment   digest of platform, live scope,     digest of platform, receipt scope,
              request folder, generation, plan,   run folder, receipt generation and
              aggregate and attested result       plan, approved aggregate and result
policy        live ``target.policy_revision``     protected ``Policy.revision``
run_id        attested ``run_id``                 verify run ``id``
producer      receipt ``executor_principal``      the same
reviewer      approval ``principal``              the same
============  ==================================  ===================================

``completed_ms`` is the receipt's; ``expires_ms`` is the earliest
``valid_until_ms`` of every required receipt, the reviews and the approval,
never extended.
"""

import hashlib
import os
import threading
from typing import NamedTuple

KEY_VERSION = "council-verify-v1"
VERIFY_COLUMNS = ("id", "key", "project_id", "thread_id", "command", "dir", "tree", "source", "lane", "state",
                  "exit_code", "queued_ms", "started_ms", "finished_ms", "log_path", "reusable", "note")
SHADOW_READY = "shadow_ready"
CI_EXISTING = "existing"
PROVIDERS = ("claude", "codex")
MAX_CHECKS = 4096
MAX_REVIEWS = 64
MAX_MS = 253_402_300_799_999
# A snapshot older than this against the caller's clock is stale. The host must not cache one.
MAX_SNAPSHOT_AGE_MS = 60_000
REQUEST_FIELDS = frozenset(("recipe", "revision", "tree", "toolchain", "command", "dir", "now_ms"))
_ENVIRONMENT_VERSION = "council-pilot-host-environment-v1"
_KEY_PREFIX = "council-verify-key:"


# ---- mirrors of eligibility.rs ----------------------------------------------

class Scope(NamedTuple):
    project: str
    trust_domain: str
    repository: str


class Target(NamedTuple):
    scope: Scope
    branch: str
    base_branch: str
    source_revision: str
    base_revision: str
    integration_candidate: str
    policy_revision: str
    head_generation: int
    plan_binding: str


class Actor(NamedTuple):
    principal: str
    account: str
    thread: str
    session: str
    generation: int
    provider: str


class Current(NamedTuple):
    target: Target
    worker: Actor
    now_ms: int
    ci: str
    shadow_enabled: bool


class Policy(NamedTuple):
    revision: str
    plan_binding: str
    required: tuple
    minimum_reviews: int
    cross_provider: bool


class Attestation(NamedTuple):
    check_id: str
    executor: str
    run_id: str
    result_binding: str
    dependencies: tuple  # sorted (component, key) pairs


class Receipt(NamedTuple):
    project: str
    trust_domain: str
    head_generation: int
    plan_binding: str
    run: Attestation
    executor_principal: str
    exit_code: int
    completed_ms: int
    checked_ms: int
    valid_until_ms: int


class Binding(NamedTuple):
    target: Target
    aggregate: str


class Ready(NamedTuple):
    """``Evidence::Ready``. Any other evidence state is not this type."""
    binding: Binding
    runs: tuple


class Record(NamedTuple):
    binding: Binding
    worker: Actor
    issued_ms: int
    valid_until_ms: int


class FormalReview(NamedTuple):
    record: Record
    reviewer: Actor


class Passes(NamedTuple):
    """``Reviews::Passes``. Any other review state is not this type."""
    reviews: tuple


class Approval(NamedTuple):
    record: Record
    principal: str


# ---- mirror of verify/mod.rs ------------------------------------------------

class VerifyRun(NamedTuple):
    id: str
    key: str
    project_id: str
    thread_id: str
    command: str
    dir: str
    tree: str
    source: str
    lane: str
    state: str
    exit_code: object
    queued_ms: int
    started_ms: object
    finished_ms: object
    log_path: str
    reusable: bool
    note: object


class Platform(NamedTuple):
    """Rust's ``std::env::consts::OS`` and ``ARCH`` of the host that ran the checks."""
    os: str
    arch: str


class Snapshot(NamedTuple):
    """One consistent host view, taken under the host's lock after all waits."""
    decision: str
    current: object
    policy: object
    receipts: object
    evidence: object
    reviews: object
    approval: object
    verifications: object
    platform: object


class Outcome(NamedTuple):
    accepted: bool
    reason: str
    synthetic: bool
    basis: str
    expected: object
    record: object
    now_ms: object
    authorizes_activation: bool

    @property
    def reusable(self) -> bool:
        """Always false: reuse needs an authenticated host authority, and none can be issued yet."""
        return False


def verify_run_from_row(row) -> VerifyRun:
    """A ``runs`` row selected with ``VERIFY_COLUMNS``, with ``reusable`` read as Rust reads it."""
    if type(row) is not tuple or len(row) != len(VERIFY_COLUMNS) or type(row[15]) is not int:
        raise ValueError("not a runs row")
    return VerifyRun(*row[:15], row[15] != 0, row[16])


def verify_key(project: str, tree: str, folder: str, argv: list, toolchain: str, platform: Platform) -> str:
    """``verify::key`` of Council's verify service, byte for byte."""
    h = hashlib.sha256()
    for part in (KEY_VERSION, platform.os, platform.arch, project, tree, folder, toolchain):
        h.update(part.encode("utf-8"))
        h.update(b"\x00")
    for arg in argv:
        h.update(arg.encode("utf-8"))
        h.update(b"\x01")
    return h.hexdigest()


# ---- authority --------------------------------------------------------------

class Authority:
    """Opaque handle. Only ``bind_synthetic`` makes one that works; see ``bind_host``."""
    __slots__ = ()

    def __init_subclass__(cls, **kwargs):
        raise TypeError("Authority cannot be subclassed")

    def __reduce__(self):
        raise TypeError("Authority cannot be copied or serialized")


class _State:
    __slots__ = ("handle", "snapshot", "basis", "generations", "now_ms")

    def __init__(self, handle, snapshot, basis):
        self.handle, self.snapshot, self.basis = handle, snapshot, basis
        self.generations = {}  # scope -> (highest head_generation seen, its target)
        self.now_ms = 0


_LOCK = threading.RLock()
_ISSUED = {}


def _issue(snapshot, basis):
    if not callable(snapshot) or isinstance(snapshot, type):
        return None
    handle = Authority()
    _ISSUED[id(handle)] = _State(handle, snapshot, basis)
    return handle


def bind_host(snapshot):
    """Always ``None``: there is no authenticated host authority to bind yet.

    This module cannot tell the Council host from any other caller, so it
    accepts no callback as host authority. See the module docstring.
    """
    return None


def bind_synthetic(snapshot):
    """Bind a test double. Its outcomes are marked synthetic and are never reusable."""
    with _LOCK:
        return _issue(snapshot, "synthetic")


def revoke(authority) -> None:
    """Make a handle useless. Unknown handles are ignored."""
    with _LOCK:
        state = _ISSUED.get(id(authority))
        if state is not None and state.handle is authority:
            del _ISSUED[id(authority)]


# ---- strict value checks ----------------------------------------------------

class _Refused(Exception):
    pass


def _need(ok, reason):
    if ok is not True:
        raise _Refused(reason)


def _text(v) -> bool:
    return type(v) is str


def _token(v) -> bool:
    return type(v) is str and 1 <= len(v) <= 256 and all(33 <= ord(c) <= 126 for c in v)


def _hex(v, sizes) -> bool:
    return (type(v) is str and len(v) in sizes and all(c in "0123456789abcdef" for c in v)
            and any(c != "0" for c in v))


def _digest(v) -> bool:
    return type(v) is str and v.startswith("sha256:") and _hex(v[7:], (64,))


def _time(v) -> bool:
    return type(v) is int and 0 < v <= MAX_MS


def _count(v) -> bool:
    return type(v) is int and 0 <= v < 2 ** 64


def _is(v, kind) -> bool:
    return type(v) is kind


def _items(v, kind, limit) -> bool:
    return type(v) is tuple and len(v) <= limit and all(type(x) is kind for x in v)


def _argv(v) -> bool:
    return (type(v) is list and 0 < len(v) <= 256
            and all(type(a) is str and a != "" and not any(ord(c) < 32 or ord(c) == 127 for c in a) for a in v))


def _folder(v) -> bool:
    """A folder as ``verify::clean_dir`` returns it: "" or a relative path inside the checkout."""
    if type(v) is not str or len(v) > 512:
        return False
    if v == "":
        return True
    return (v != "." and not any(ord(c) < 32 or ord(c) == 127 or c == "\\" for c in v)
            and all(p not in ("", "..") for p in v.split("/")))


def _scope_ok(s) -> bool:
    return _is(s, Scope) and all(_token(x) for x in s)


def _target_ok(t) -> bool:
    return (_is(t, Target) and _scope_ok(t.scope) and _token(t.branch) and _token(t.base_branch)
            and t.branch != t.base_branch and _hex(t.source_revision, (40,)) and _hex(t.base_revision, (40,))
            and _hex(t.integration_candidate, (40, 64)) and _digest(t.policy_revision)
            and _count(t.head_generation) and _digest(t.plan_binding))


def _actor_ok(a) -> bool:
    return (_is(a, Actor) and type(a.generation) is int and 0 < a.generation < 2 ** 63
            and all(_token(x) for x in (a.principal, a.account, a.thread, a.session))
            and type(a.provider) is str and a.provider in PROVIDERS)


def _independent(a: Actor, b: Actor) -> bool:
    return (a.principal != b.principal and a.account != b.account
            and a.thread != b.thread and a.session != b.session)


def _attestation_ok(a, limit) -> bool:
    if not (_is(a, Attestation) and _token(a.check_id) and _token(a.executor) and _token(a.run_id)
            and _digest(a.result_binding) and type(a.dependencies) is tuple and len(a.dependencies) <= limit):
        return False
    pairs = a.dependencies
    if not all(type(p) is tuple and len(p) == 2 and _token(p[0]) and _token(p[1]) for p in pairs):
        return False
    names = [p[0] for p in pairs]
    return names == sorted(set(names))


def _record_ok(r) -> bool:
    return (_is(r, Record) and _is(r.binding, Binding) and _target_ok(r.binding.target)
            and _digest(r.binding.aggregate) and _actor_ok(r.worker) and _time(r.issued_ms)
            and _time(r.valid_until_ms))


def _record_current(r: Record, live: Current, binding: Binding, completed_ms: int) -> bool:
    return (r.binding == binding and r.worker == live.worker
            and completed_ms <= r.issued_ms <= live.now_ms < r.valid_until_ms)


# ---- the eligibility rules, repeated ----------------------------------------

def _eligible(snap: Snapshot, state: _State):
    """``eligibility::verify`` over the whole snapshot. Returns (live, policy, binding, attested, receipts)."""
    live = snap.current
    _need(_is(live, Current) and _target_ok(live.target) and _actor_ok(live.worker) and _time(live.now_ms),
          "unknown_target")
    target = live.target

    # Replay, checked and recorded before anything else so that a refused snapshot is spent too:
    # a snapshot this authority already read (its host clock is not later than the last one),
    # a head generation that goes back, or a generation used for two targets.
    _need(live.now_ms > state.now_ms, "replayed_snapshot")
    state.now_ms = live.now_ms
    seen = state.generations.get(target.scope)
    if seen is not None:
        _need(target.head_generation >= seen[0], "replayed_generation")
        _need(target.head_generation > seen[0] or target == seen[1], "replayed_generation")
    state.generations[target.scope] = (target.head_generation, target)

    _need(type(snap.decision) is str and snap.decision == SHADOW_READY, "host_decision")
    _need(type(live.ci) is str and live.ci == CI_EXISTING, "no_existing_ci")
    _need(live.shadow_enabled is True, "shadow_disabled")

    policy = snap.policy
    _need(_is(policy, Policy) and _digest(policy.revision) and _digest(policy.plan_binding)
          and _items(policy.required, str, MAX_CHECKS) and len(policy.required) >= 1
          and all(_token(c) for c in policy.required) and len(set(policy.required)) == len(policy.required)
          and type(policy.minimum_reviews) is int and 1 <= policy.minimum_reviews <= MAX_REVIEWS
          and type(policy.cross_provider) is bool, "policy")
    _need(policy.revision == target.policy_revision and policy.plan_binding == target.plan_binding, "policy")
    n = len(policy.required)

    ready = snap.evidence
    _need(_is(ready, Ready) and _is(ready.binding, Binding) and _target_ok(ready.binding.target)
          and _digest(ready.binding.aggregate) and _items(ready.runs, Attestation, MAX_CHECKS), "evidence")
    binding = ready.binding
    _need(binding.target == target, "evidence")
    _need(len(ready.runs) == n and all(_attestation_ok(a, n) for a in ready.runs), "evidence")
    attested = {a.check_id: a for a in ready.runs}
    _need(len(attested) == n and set(attested) == set(policy.required), "evidence")

    receipts = snap.receipts
    _need(_items(receipts, Receipt, MAX_CHECKS) and len(receipts) == n, "receipts")
    by_check, run_ids, executors = {}, set(), set()
    for r in receipts:
        _need(_token(r.project) and _token(r.trust_domain) and _count(r.head_generation)
              and _digest(r.plan_binding) and _attestation_ok(r.run, n) and _token(r.executor_principal)
              and type(r.exit_code) is int and _time(r.completed_ms) and _time(r.checked_ms)
              and _time(r.valid_until_ms), "receipts")
        _need(r.project == target.scope.project and r.trust_domain == target.scope.trust_domain, "receipt_scope")
        _need(r.head_generation == target.head_generation, "receipt_generation")
        _need(r.plan_binding == target.plan_binding, "receipt_plan")
        _need(r.executor_principal != live.worker.principal, "same_principal")
        _need(r.exit_code == 0, "receipt_failed")
        _need(r.completed_ms <= r.checked_ms <= live.now_ms, "receipt_time")
        _need(live.now_ms < r.valid_until_ms, "receipt_expired")
        _need(r.run.check_id in attested and r.run.check_id not in by_check, "receipt_recipe")
        _need(attested[r.run.check_id] == r.run, "receipt_artifact")
        _need(r.run.run_id not in run_ids, "replayed_run")
        run_ids.add(r.run.run_id)
        by_check[r.run.check_id] = r
        executors.add(r.executor_principal)
    completed_ms = max(r.completed_ms for r in receipts)

    passes = snap.reviews
    _need(_is(passes, Passes) and _items(passes.reviews, FormalReview, MAX_REVIEWS)
          and len(passes.reviews) >= policy.minimum_reviews, "review")
    reviewers = []
    for review in passes.reviews:
        _need(_record_ok(review.record) and _actor_ok(review.reviewer), "review")
        _need(_record_current(review.record, live, binding, completed_ms), "review_stale")
        actor = review.reviewer
        _need(_independent(actor, live.worker) and actor.principal not in executors
              and all(_independent(actor, other) for other in reviewers), "same_principal")
        _need(not (policy.cross_provider and actor.provider == live.worker.provider), "review_provider")
        reviewers.append(actor)

    approval = snap.approval
    _need(_is(approval, Approval) and _record_ok(approval.record) and _token(approval.principal), "approval")
    _need(_record_current(approval.record, live, binding, completed_ms), "approval_stale")
    _need(approval.principal != live.worker.principal and approval.principal not in executors
          and all(approval.principal != a.principal for a in reviewers), "same_principal")
    return live, policy, binding, attested, by_check


def _environment(platform, project, trust_domain, repository, folder, generation, plan, aggregate, result) -> str:
    h = hashlib.sha256()
    for part in (_ENVIRONMENT_VERSION, platform.os, platform.arch, project, trust_domain, repository, folder,
                 str(generation), plan, aggregate, result):
        h.update(part.encode("utf-8"))
        h.update(b"\x00")
    return "sha256:" + h.hexdigest()


def _project(snap: Snapshot, state: _State, request: dict):
    live, policy, binding, attested, by_check = _eligible(snap, state)
    target, scope = live.target, live.target.scope
    recipe, argv, folder = request["recipe"], request["command"], request["dir"]

    # The caller's clock bounds the snapshot's age; the host's clock decided the rules above.
    age = request["now_ms"] - live.now_ms
    _need(0 <= age <= MAX_SNAPSHOT_AGE_MS, "stale_snapshot")

    _need(recipe in by_check, "recipe")
    receipt, attestation = by_check[recipe], attested[recipe]
    _need(request["revision"] == target.source_revision, "revision")

    platform = snap.platform
    _need(_is(platform, Platform) and _token(platform.os) and _token(platform.arch), "platform")

    runs = snap.verifications
    _need(_items(runs, VerifyRun, MAX_CHECKS), "run")
    found = [v for v in runs if type(v.id) is str and v.id == receipt.run.run_id]
    _need(len(found) == 1, "run")
    run = found[0]
    _need(_token(run.id) and _hex(run.key, (64,)) and _token(run.project_id) and _token(run.thread_id)
          and _text(run.command) and _folder(run.dir) and _hex(run.tree, (40, 64)) and _text(run.source)
          and _text(run.state) and type(run.reusable) is bool and _time(run.queued_ms), "run")
    _need(run.project_id == scope.project, "run_project")
    _need(run.state == "passed" and run.reusable is True and type(run.exit_code) is int and run.exit_code == 0,
          "run_not_passed")
    _need(_time(run.started_ms) and _time(run.finished_ms)
          and run.queued_ms <= run.started_ms <= run.finished_ms <= receipt.checked_ms, "run_time")
    _need(run.source.startswith("commit ") and _hex(run.source[7:], (40,)), "run_not_pinned")
    _need(run.source[7:] == target.source_revision, "revision")
    _need(run.tree == request["tree"], "artifact")
    _need(run.dir == folder, "run_folder")
    _need(run.command == " ".join(argv), "run_command")
    key = verify_key(scope.project, request["tree"], folder, argv, request["toolchain"], platform)
    # The key binds the exact argument list and toolchain output, which the run row does not carry apart.
    _need(run.key == key, "run_key")

    approval = snap.approval
    # Eligibility rests on every required receipt, so the earliest expiry of any of them ends reuse.
    expires = min([r.valid_until_ms for r in by_check.values()] + [approval.record.valid_until_ms]
                  + [review.record.valid_until_ms for review in snap.reviews.reviews])
    expected = {
        "recipe": recipe, "revision": request["revision"], "tree": request["tree"],
        "toolchain": _KEY_PREFIX + key,
        "environment": _environment(platform, scope.project, scope.trust_domain, scope.repository, folder,
                                    target.head_generation, target.plan_binding, binding.aggregate,
                                    attestation.result_binding),
        "policy": target.policy_revision, "producer": receipt.executor_principal,
        "reviewer": approval.principal, "run_id": attestation.run_id, "command": list(argv),
    }
    stored = approval.record.binding
    record = {
        "recipe": receipt.run.check_id, "revision": run.source[7:], "tree": run.tree,
        "toolchain": _KEY_PREFIX + run.key,
        "environment": _environment(platform, receipt.project, receipt.trust_domain,
                                    stored.target.scope.repository, run.dir, receipt.head_generation,
                                    receipt.plan_binding, stored.aggregate, receipt.run.result_binding),
        "policy": policy.revision, "producer": receipt.executor_principal,
        "reviewer": approval.principal, "run_id": run.id, "command": list(argv),
        "status": "pass", "completed_ms": receipt.completed_ms, "expires_ms": expires,
    }
    return expected, record


def _request_ok(request) -> bool:
    if type(request) is not dict or len(request) != len(REQUEST_FIELDS):
        return False
    if not all(type(k) is str and k in REQUEST_FIELDS for k in request):
        return False
    return (_token(request["recipe"]) and _hex(request["revision"], (40,)) and _hex(request["tree"], (40, 64))
            and _text(request["toolchain"]) and len(request["toolchain"]) <= 65_536
            and _argv(request["command"]) and _folder(request["dir"]) and _time(request["now_ms"]))


def _evidence_check():
    """``reusable`` from the ``evidence.py`` beside this file, or None. Never from the import path."""
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "evidence.py")
    if not os.path.isfile(path):
        return None
    with open(path, "rb") as fh:
        code = compile(fh.read(), path, "exec", dont_inherit=True)
    scope = {"__name__": "_council_pilot_evidence", "__file__": path}
    exec(code, scope)  # the sibling pilot module itself: no import path, no bytecode file
    check = scope.get("reusable")
    return check if callable(check) else None


def _refuse(reason, basis="none"):
    return Outcome(False, reason, basis == "synthetic", basis, None, None, None, False)


def assess(authority, request) -> Outcome:
    """Decide whether the host's facts allow reuse for ``request``. Never raises.

    ``request`` holds what the caller measured itself, exactly these fields:
    ``recipe`` (the policy's check id), ``revision`` (full commit), ``tree``
    (git tree id), ``toolchain`` (the probe's raw output, as the verify key
    uses it; may be empty), ``command`` (argument list), ``dir`` (folder in the
    checkout, "" for the top) and ``now_ms`` (the caller's clock).

    ``Outcome.accepted`` says every rule held. ``Outcome.reusable`` would also
    need an authenticated host authority, which does not exist yet, so it is
    false. Neither is an approval: ``authorizes_activation`` is always false.
    """
    basis = "none"
    try:
        with _LOCK:
            state = _ISSUED.get(id(authority)) if type(authority) is Authority else None
            if state is None or state.handle is not authority:
                return _refuse("no_host_authority")
            basis = state.basis
            if not _request_ok(request):
                return _refuse("request", basis)
            request = {**request, "command": list(request["command"])}
            check = _evidence_check()
            if check is None:
                return _refuse("no_evidence_module", basis)
            snap = state.snapshot()
            if type(snap) is not Snapshot:
                return _refuse("unverified_payload", basis)
            try:
                expected, record = _project(snap, state, request)
            except _Refused as refusal:
                return _refuse(str(refusal), basis)
            now_ms = request["now_ms"]
            answer = check({**expected, "command": list(expected["command"])},
                           {**record, "command": list(record["command"])}, now_ms)
            if answer is not True:
                return _refuse("evidence_refused", basis)
            return Outcome(True, "ok", basis == "synthetic", basis, expected, record, now_ms, False)
    except Exception:
        return _refuse("uncertain", basis)


def reusable(authority, request) -> bool:
    """``assess(...).reusable``, which is false until an authenticated host authority exists."""
    return assess(authority, request).reusable is True
