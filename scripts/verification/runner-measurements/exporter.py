"""Host-only, unsigned runner measurements for Council preflight. No CLI or discovery."""

from dataclasses import asdict, dataclass, replace
import hashlib
import json
import re


# T223 covers file contents only. Versions and all other entries must come
# from a separate host observation of this exact workspace.
TOOLS = {"rust": ("cargo", "rustc", "cc"), "npm": ("node", "npm")}
FILES = (*TOOLS["rust"], *TOOLS["npm"])
DECLARATIONS = ("package.json", "package-lock.json", "src-tauri/Cargo.toml", "src-tauri/Cargo.lock")
GROUPS = {
    "environment": ("image", "os", "target", "isolation", "effective_environment", "flags"),
    "toolchain": (*FILES, *(name + ".version" for name in FILES),
                  "git", "python", "frontend", "tauri", "linker", "native_tools"),
    "dependencies": (*DECLARATIONS, "installed_npm", "installed_cargo", "offline_inputs",
                     "gtk", "webkit", "vulkan", "gstreamer", "other_native"),
}
FIELDS = frozenset().union(*GROUPS.values())
MANIFESTS = FIELDS.difference(FILES, {"flags"})
MIB = 1 << 20
GAPS = ("profile_enrollment_external", "unsigned_tool_observations",
        "snapshot_provenance_external", "independent_runner_verification_required")


@dataclass(frozen=True)
class Context:
    project: str
    trust_domain: str
    runner: str
    snapshot: str
    head_generation: int
    target: str
    policy_revision: str


@dataclass(frozen=True)
class Profile:
    """From independent enrollment only. No construction from observations."""
    context: Context
    valid_from: int
    expires_at: int
    pins: tuple[tuple[str, str], ...]


@dataclass(frozen=True)
class Snapshot:
    """Bounded, non-secret manifests from the host, never from the worker."""
    context: Context
    request_id: str
    observed_at: int
    expires_at: int
    manifests: dict[str, bytes]
    flags: tuple[str, ...]


@dataclass(frozen=True)
class Export:
    # Exact T214 Record instances and exact unsigned T223 bytes for the host.
    records: dict
    observations: dict[str, bytes]
    gaps: tuple[str, ...]


class _Gap(Exception):
    pass


def _need(ok, reason):
    if not ok:
        raise _Gap(reason)


def _time(value):
    return type(value) is int and 0 <= value < 2**63


def _digest(value):
    return (type(value) is str and re.fullmatch(r"sha256:[0-9a-f]{64}", value)
            and value != "sha256:" + "0" * 64)


def _encode(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def _sha(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


def _facts(preflight, facts):
    # Only the fixed, bounded output of T214 fingerprints(). Do not accept
    # candidate metadata or a subset of the declaration set.
    names = {"host_revision", "host_files", "recipe_definitions", "source_tree", "declarations"}
    _need(facts.keys() == names and facts["host_revision"] == preflight.HOST_REVISION
          and _digest(facts["recipe_definitions"]) and _digest(facts["source_tree"]),
          "invalid_facts")
    for key, expected in (("host_files", {"adapter.py", "compare.py", "shadow.py"}),
                          ("declarations", set(preflight.DECLARATIONS))):
        items = facts[key]
        _need(type(items) is dict and items.keys() == expected
              and all(_digest(value) for value in items.values()), "invalid_facts")
    return {**facts, "host_files": facts["host_files"].copy(),
            "declarations": facts["declarations"].copy()}


def _profile(profile, snapshot, host):
    _need(type(profile) is Profile and type(snapshot) is Snapshot, "missing_profile_or_snapshot")
    ctx = profile.context
    _need(type(ctx) is Context and type(snapshot.context) is Context
          and snapshot.context == ctx and type(snapshot.context.head_generation) is int
          and type(ctx.head_generation) is int and _digest(ctx.policy_revision)
          and (ctx.project, ctx.trust_domain, ctx.runner, ctx.snapshot, ctx.head_generation)
          == (host.project, host.trust_domain, host.runner, host.snapshot, host.head_generation),
          "scope_mismatch")
    for label in (ctx.project, ctx.trust_domain, ctx.runner, ctx.target, snapshot.request_id):
        _need(type(label) is str and re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9._/-]{0,127}", label),
              "invalid_scope")
    _need(ctx.target in ("linux-x86_64", "x86_64-unknown-linux-gnu"), "unsupported_target")
    _need(type(profile.pins) is tuple and len(profile.pins) == len(FIELDS)
          and all(type(pair) is tuple and len(pair) == 2 and type(pair[0]) is str
                  and pair[0] in FIELDS and _digest(pair[1]) for pair in profile.pins),
          "invalid_profile")
    pins = dict(profile.pins)
    _need(pins.keys() == FIELDS, "invalid_profile")
    return pins


def _measure(snapshot, facts, pins):
    _need(snapshot.manifests.keys() <= MANIFESTS, "invalid_manifests")
    flags = snapshot.flags
    _need(type(flags) is tuple and len(flags) <= 256
          and all(type(s) is str and re.fullmatch(r"[ -~]{1,256}", s) for s in flags),
          "invalid_flags")
    measured = {"flags": _sha(_encode(flags))}
    _need(measured["flags"] == pins["flags"], "changed_flags")
    remaining = 8 * MIB
    for name in sorted(MANIFESTS):
        raw = snapshot.manifests.get(name)
        _need(type(raw) is bytes and 0 < len(raw) <= min(MIB, remaining), "missing_or_invalid_" + name)
        remaining -= len(raw)
        measured[name] = _sha(raw)
        _need(measured[name] == pins[name], "changed_" + name)
        if name in DECLARATIONS:
            _need(measured[name] == facts["declarations"][name], "declaration_drift")
        if name == "target":
            _need(raw == snapshot.context.target.encode(), "target_mismatch")
    return measured


def scopes(preflight, collector, host, facts, profile, request_id):
    """Correlation for two separately authorized T223 reads. Grants no access."""
    ctx = profile.context
    binding = preflight.binding(host, facts, "toolchain", ctx.policy_revision)
    return {
        kind: collector.Scope(
            kind, ctx.project, ctx.runner, ctx.trust_domain, ctx.target,
            ctx.policy_revision.removeprefix("sha256:"),
            _sha(_encode([binding, request_id, kind, profile.valid_from, profile.expires_at,
                          sorted(profile.pins)]))[7:],
        )
        for kind in TOOLS
    }


def _grants(collector, scopes_by_kind, approvals, pins, now):
    _need(type(approvals) is dict and approvals.keys() == TOOLS.keys(), "missing_tool_grants")
    frozen = {}
    for kind, names in TOOLS.items():
        grant = approvals[kind]
        _need(type(grant) is collector.Approval and grant.scope == scopes_by_kind[kind]
              and _time(grant.valid_from) and _time(grant.expires_at)
              and grant.valid_from <= now < grant.expires_at
              and type(grant.tools) is dict and grant.tools.keys() == set(names),
              "invalid_tool_grant")
        frozen[kind] = replace(grant, tools=grant.tools.copy())
        for name, pin in frozen[kind].tools.items():
            _need(type(pin) is collector.ToolPin and pin.sha256 == pins[name][7:], "tool_pin_drift")
    return frozen


def _read(collector, scope, grant, clock, measured):
    raw = collector.collect(scope, approval=grant, clock=clock)
    _need(type(raw) is bytes and 0 < len(raw) <= MIB, "invalid_tool_observation")
    doc = json.loads(raw)
    # T223 emits canonical bytes. Reject duplicates, unknown fields and partial states.
    expected = collector.fingerprint(b"council/tool-observations/v1", asdict(scope))
    _need(type(doc) is dict and doc.keys() == {"observed_at", "scope_sha256", "tools"}
          and raw == _encode(doc) and doc["scope_sha256"] == expected
          and _time(doc["observed_at"]) and grant.valid_from <= doc["observed_at"] < grant.expires_at
          and type(doc["tools"]) is dict and doc["tools"].keys() == grant.tools.keys(),
          "incomplete_" + scope.kind + "_observation")
    for name, tool in doc["tools"].items():
        if type(tool) is dict and tool.get("state") in ("absent", "inaccessible", "changed", "unknown"):
            raise _Gap(name + "_" + tool["state"])
        _need(tool == {"state": "present", "sha256": grant.tools[name].sha256},
              "unmeasured_" + name)
        measured[name] = "sha256:" + tool["sha256"]
    return raw, doc["observed_at"]


def export(preflight, collector, *, host, facts, profile, snapshot, approvals, clock):
    """Return all three candidate records or none. Never install or verify runner records."""
    try:
        _need(type(host) is preflight.Host and type(host.records) is dict
              and host.records.keys() == {"policy_revision"} and type(facts) is dict,
              "missing_policy_or_facts")
        policy = host.records["policy_revision"]
        source_facts = facts
        facts = _facts(preflight, source_facts)
        pins = _profile(profile, snapshot, host)
        source_manifests = snapshot.manifests
        _need(type(source_manifests) is dict and len(source_manifests) <= len(MANIFESTS),
              "invalid_manifests")
        snapshot = replace(snapshot, manifests=source_manifests.copy())
        ctx = profile.context
        _need(_time(host.now) and host.now > 0 and _time(host.max_age) and host.max_age > 0
              and _time(profile.valid_from) and _time(profile.expires_at)
              and _time(snapshot.observed_at) and _time(snapshot.expires_at), "invalid_time")
        last = host.now

        def current():
            nonlocal last
            now = clock()
            _need(_time(now) and last <= now, "invalid_clock")
            last = now
            return now

        def check_policy(now):
            _need(host.records == {"policy_revision": policy}, "policy_changed")
            policy_host = replace(host, now=now, records={"policy_revision": policy})
            approved, _ = preflight.control_inputs(policy_host, facts)
            _need(approved == {"policy_revision": ctx.policy_revision}, "policy_unverified")

        now = current()
        check_policy(now)
        _need(profile.valid_from <= snapshot.observed_at <= now
              < min(profile.expires_at, snapshot.expires_at)
              and now - snapshot.observed_at <= host.max_age, "stale_snapshot")
        measured = _measure(snapshot, facts, pins)
        requested = scopes(preflight, collector, host, facts, profile, snapshot.request_id)
        # Retain independent baselines but pass original grants so T223 can
        # detect changes to each pin set between its individual reads.
        grants = _grants(collector, requested, approvals, pins, now)
        expires = min(profile.expires_at, snapshot.expires_at, policy.expires_at,
                      *(g.expires_at for g in grants.values()))
        observed = snapshot.observed_at
        observations = {}
        for kind, scope in requested.items():
            before = current()
            _need(approvals == grants and before < expires, "grants_changed_or_expired")
            raw, started = _read(collector, scope, approvals[kind], current, measured)
            _need(before <= started <= current(), "invalid_observation_time")
            observations[kind] = raw
            observed = min(observed, started)

        check_policy(current())
        finished = current()
        _need(approvals == grants and source_facts == facts
              and source_manifests == snapshot.manifests
              and host.records == {"policy_revision": policy}, "context_changed")
        _need(finished < expires and finished - min(observed, policy.observed_at) <= host.max_age,
              "stale_observation")
        _need(measured == pins, "profile_mismatch")

        # Stable content only. T214 binds the exact target, facts, snapshot and
        # generation separately. Keep the unsigned collector bytes for provenance.
        profile_id = _sha(_encode({"project": ctx.project, "trust_domain": ctx.trust_domain,
                                  "runner": ctx.runner, "target": ctx.target,
                                  "policy_revision": ctx.policy_revision, "pins": pins}))
        records = {}
        for key, fields in GROUPS.items():
            manifest = _encode({
                "format": "council.runner-measurements.v1", "input": key, "profile": profile_id,
                "measured": {name: measured[name] for name in fields},
            })
            records[key] = preflight.Record(
                preflight.binding(host, facts, key, ctx.policy_revision), observed, expires, manifest
            )
        return Export(records, observations, GAPS)
    except _Gap as gap:
        return Export({}, {}, (str(gap),))
    except Exception:
        # No device paths, contents, exception text, environment values or worker data.
        return Export({}, {}, ("measurement_unavailable",))
