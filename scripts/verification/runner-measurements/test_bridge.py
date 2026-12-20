"""Adversarial, synthetic T217 handoffs with the real pinned T214 and T223 modules."""

from dataclasses import asdict, replace
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bridge as b
import exporter as e
import test_exporter as fixtures


def setUpModule():
    fixtures.setUpModule()
    global p, collector, suitability
    p, collector = fixtures.p, fixtures.collector
    from environment import suitability


def encode(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def scoped(raw):
    return p.adapter.digest(["project", "test-domain", p.sha(raw)])


def inventory(kind, policy):
    rust = kind == "rust"
    manifest, lock = (("src-tauri/Cargo.toml", "src-tauri/Cargo.lock") if rust
                      else ("package.json", "package-lock.json"))
    pins = fixtures.expected()
    return {
        "kind": kind, "runner": "runner-a", "project": "project", "trust_domain": "test-domain",
        "target": "x86_64-unknown-linux-gnu", "runner_image_sha256": "a" * 64,
        "policy_sha256": policy[7:],
        "inputs": {"manifest": pins[manifest][7:], "lock": pins[lock][7:],
                   "archive:sample-1.0.0": "b" * (64 if rust else 128)},
        "tools": {k: {"version": "1.2.3", "sha256": pins[k][7:]} for k in e.TOOLS[kind]},
    }


class Transport:
    """Separate RAM-only records. No signing, production verifier or execution."""

    def __init__(self, grant, issued, raw, evidence):
        self.grant = self.enrolled = grant
        self.issued = issued
        self.raw, self.evidence = raw, evidence
        self.now = 100_000
        self.spent = set()
        self.on_claim = lambda capture: capture
        self.calls = 0

    def current(self):
        return self.grant, self.now

    def authenticate(self, grant, purpose, raw):
        return grant == self.enrolled and self.issued.get(purpose) == raw

    def claim_and_handoff(self, capture, receive):
        self.calls += 1
        grant = capture.grant
        if grant != self.enrolled or grant.challenge in self.spent:
            return None
        self.spent.add(grant.challenge)
        self.now = 100_015
        receive(self.on_claim(capture), self.raw, self.evidence)


class BridgeTests(unittest.TestCase):
    def setUp(self):
        # Isolated enrolled directories and synthetic tool files from the exporter suite.
        f = fixtures.RunnerTests()
        self.addCleanup(f.doCleanups)
        f.setUp()
        self.source = {"base": p.BASE, "head": p.HEAD, "candidate": p.HEAD, "git_tree": p.TREE}
        f.facts["source_tree"] = p.adapter.digest(self.source)
        f.facts["recipe_definitions"] = p.adapter.digest(
            {name: asdict(recipe) for name, recipe in p.adapter.RECIPES.items()})
        f.setup_scope("runner-a")
        req = {kind: inventory(kind, f.policy) for kind in ("rust", "npm")}
        extra = {"image": b"a" * 64,
                 "offline_inputs": encode({k: doc["inputs"] for k, doc in req.items()})}
        pins = fixtures.expected() | {k: p.sha(v) for k, v in extra.items()}
        f.snapshot = replace(f.snapshot, manifests=fixtures.parts() | extra)
        f.profile = replace(f.profile, pins=tuple(pins.items()))
        f.grants = f.fixture_grants()
        self.exported = f.observe()
        self.assertEqual(len(self.exported.records), 3)
        self.snap, self.facts = f.snapshot, f.facts
        self.inventories = {k: encode(doc | {"observed_at": 97, "expires_at": 108})
                            for k, doc in req.items()}

        # The test registry is built from the independent synthetic catalogue.
        # No submitted record is trusted merely because it hashes correctly.
        profile_id = p.adapter.digest({
            "project": "project", "runner": "runner-a", "trust_domain": "test-domain",
            "target": "x86_64-unknown-linux-gnu", "policy_revision": f.policy, "pins": pins,
        })
        registry = {}
        controls = {}
        for key, names in e.GROUPS.items():
            data = encode({"format": "council.runner-measurements.v1", "input": key,
                           "profile": profile_id, "measured": {k: pins[k] for k in names}})
            rec = p.Record(p.binding(f.host, f.facts, key, f.policy), 96, 110, data)
            registry[rec] = controls[key] = p.sha(data)
        self.host = replace(f.host, verify_runner=registry.get)
        issued = {"inventory." + k: raw for k, raw in self.inventories.items()}
        for kind, grant in f.grants.items():
            issued["collector." + kind] = encode({
                "observed_at": 100,
                "scope_sha256": collector.fingerprint(b"council/tool-observations/v1", asdict(grant.scope)),
                "tools": {name: {"state": "present", "sha256": pins[name][7:]}
                          for name in e.TOOLS[kind]},
            })

        self.plan = p.adapter._plan(p.BASE, p.HEAD, p.HEAD, p.TREE, f.policy, controls,
                                    p.adapter.select_checks([], structural=True))
        self.raw_plan = encode(self.plan)
        key = "frontend.build"
        check = next(c for c in self.plan["required_checks"] if c["check_id"] == key)
        gates = {c["check_id"]: c["input_fingerprint"] for c in self.plan["required_checks"]}
        components = tuple(sorted((dep, p.sha(dep.encode())) for dep in check["dependencies"]))
        grant = b.Grant("enrollment-3", f.profile, "test-1", encode(req["rust"]), encode(req["npm"]),
                        scoped(self.raw_plan), key, "executor-7", "run-1", bytes(range(32)),
                        "linux-x86_64", "1", components, 100_000, 103_000)
        result = {k: self.plan[k] for k in ("schema_version", "repository", "base_revision",
                                             "source_revision", "integration_candidate", "policy_revision")}
        result.update({k: check[k] for k in ("check_id", "platform", "recipe_version", "input_fingerprint")})
        result.update(
            actual_inputs=p.adapter.inputs_for(key, self.source, f.policy, controls, gates),
            provenance={"executor": "executor-7", "run_id": "run-1"}, outcome="passed", failure=None,
            artifacts=[{"id": "frontend.dist", "size_bytes": 3, "digest": p.sha(b"out")}],
            duration_ms=12, completed_at="1970-01-01T00:01:40.012Z",
            valid_until="1970-01-01T00:01:43.000Z",
        )
        raw = encode(result)
        evidence = b.Evidence("executor-7", "run-1", scoped(raw), components, "project",
                              "test-domain", 7, scoped(self.raw_plan), key, p.sha(b"log"), 3,
                              0, 100_012, 100_014)
        self.transport = Transport(grant, issued, raw, evidence)
        self.consume = Mock()
        self.session = self.bridge()

    def bridge(self):
        return b.Bridge(p, collector, suitability, self.host, self.transport)

    def send(self, session=None, **changes):
        args = dict(enrollment="enrollment-3", check_id="frontend.build", plan=self.raw_plan,
                    facts=self.facts, snapshot=self.snap, exported=self.exported,
                    inventories=self.inventories, consume=self.consume)
        with patch("subprocess.Popen") as launch, patch("os.open") as opened:
            delivered = (session or self.session).handoff(**(args | changes))
            launch.assert_not_called()
            opened.assert_not_called()
        return delivered

    def reject(self, **changes):
        self.assertFalse(self.send(**changes))
        self.consume.assert_not_called()

    def test_complete_private_handoff_and_replay_across_sessions(self):
        self.assertTrue(self.send())
        self.consume.assert_called_once_with(self.transport.raw, self.transport.evidence)
        self.consume.reset_mock()
        self.reject()
        self.assertEqual(self.transport.calls, 1)
        self.reject(session=self.bridge())
        self.assertEqual(self.transport.calls, 2)

    def test_authenticated_failure_is_delivered_without_pass_artifacts(self):
        t = self.transport
        t.raw = encode(json.loads(t.raw) | {"outcome": "failed", "artifacts": [],
                                            "failure": "Check exited unsuccessfully"})
        t.evidence = replace(t.evidence, exit_code=1, result_binding=scoped(t.raw))
        self.assertTrue(self.send())
        self.consume.assert_called_once_with(t.raw, t.evidence)

    def test_unsigned_observations_require_independent_authentication(self):
        self.reject(session=b.Bridge(p, collector, suitability, self.host))
        self.reject(session=b.Bridge(p, collector, suitability, replace(self.host, verify_runner=None),
                                     self.transport))
        self.reject(inventories=self.exported.observations)
        for purpose in tuple(self.transport.issued):
            with self.subTest(purpose=purpose):
                raw = self.transport.issued.pop(purpose)
                self.reject()
                self.transport.issued[purpose] = raw
        for answer in (1, "yes", None, OSError("private")):
            with patch.object(self.transport, "authenticate", side_effect=[answer]):
                self.reject()
        self.assertEqual(self.transport.calls, 0)

    def test_scope_target_generation_and_exact_bytes(self):
        self.reject(enrollment="enrollment-4")
        self.reject(check_id="rust.lib")
        self.reject(plan=self.raw_plan + b" ")
        self.reject(facts=self.facts | {"source_tree": p.sha(b"other")})
        self.reject(snapshot=replace(self.snap, request_id="different"))
        self.reject(snapshot=replace(self.snap, flags=self.snap.flags[::-1]))
        for name, val in (("project", "another"), ("runner", "alternate"), ("trust_domain", "other"),
                          ("head_generation", 8), ("snapshot", "new"), ("target", "aarch64")):
            self.reject(snapshot=replace(self.snap, context=replace(self.snap.context, **{name: val})))
        for kind in e.TOOLS:
            self.reject(inventories=self.inventories | {kind: self.inventories[kind] + b" "})
        self.assertEqual(self.transport.calls, 0)

    def test_suitable_but_unrelated_inventories_and_stale_windows(self):
        for kind in e.TOOLS:
            for field in ("lock", "tool", "version", "archive", "image", "runner", "policy",
                          "expired", "future", "stale", "short"):
                with self.subTest(kind=kind, field=field):
                    doc = json.loads(self.inventories[kind])
                    tool = doc["tools"][e.TOOLS[kind][0]]
                    if field == "lock":
                        doc["inputs"]["lock"] = "4" * 64
                    elif field == "tool":
                        tool["sha256"] = "4" * 64
                    elif field == "version":
                        tool["version"] = "4.0.0"
                    elif field == "archive":
                        doc["inputs"]["archive:sample-1.0.0"] = "4" * (128 if kind == "npm" else 64)
                    elif field == "image":
                        doc["runner_image_sha256"] = "4" * 64
                    elif field == "runner":
                        doc["runner"] = "another"
                    elif field == "policy":
                        doc["policy_sha256"] = "4" * 64
                    elif field == "expired":
                        doc["expires_at"] = 100
                    elif field == "future":
                        doc["observed_at"] = 101
                    elif field == "stale":
                        doc["observed_at"] = 89
                    else:
                        doc["expires_at"] = 102  # Valid now, but too short for this grant.
                    req = {k: v for k, v in doc.items() if k not in ("observed_at", "expires_at")}
                    raw = encode(doc)
                    grant = replace(self.transport.enrolled, **{kind + "_requirements": encode(req)})
                    with patch.multiple(self.transport, grant=grant, enrolled=grant), patch.dict(
                            self.transport.issued, {"inventory." + kind: raw}):
                        self.reject(inventories=self.inventories | {kind: raw})
        self.assertEqual(self.transport.calls, 0)

    def test_rebound_result_still_needs_the_correct_inputs_and_private_evidence(self):
        t = self.transport
        original = json.loads(t.raw)
        mutations = [
            {"artifacts": []}, {"artifacts": original["artifacts"] * 2}, {"raw_log": "private"},
            {"provenance": {"executor": "another", "run_id": "run-1"}},
            {"failure": "private"}, {"outcome": "interrupted"}, {"integration_candidate": p.BASE},
            {"duration_ms": True}, {"valid_until": "1970-01-01T00:01:45.000Z"},
        ]
        for key in original["actual_inputs"]:
            mutations.append({"actual_inputs": original["actual_inputs"] | {key: p.sha(b"other")}})
        for changes in mutations:
            raw = encode(original | changes)
            with self.subTest(fields=tuple(changes)), patch.multiple(
                    t, raw=raw, evidence=replace(t.evidence, result_binding=scoped(raw)),
                    spent=set(), now=100_000):
                self.reject(session=self.bridge())
        self.assertEqual(t.calls, len(mutations))

    def test_private_scope_swap_and_worker_result_substitution(self):
        t = self.transport
        for changes in ({"run_id": "old"}, {"executor": "runner-a"}, {"check_id": "rust.lib"},
                        {"head_generation": 8}, {"project": "other"}, {"trust_domain": "other"},
                        {"dependencies": ()}, {"plan_binding": p.sha(self.raw_plan)},
                        {"completed_ms": 99_999}, {"checked_ms": 100_016}, {"exit_code": 1}):
            with self.subTest(fields=tuple(changes)), patch.multiple(
                    t, evidence=replace(t.evidence, **changes), spent=set(), now=100_000):
                self.reject(session=self.bridge())
        with patch.object(t, "raw", t.raw + b" "):
            self.reject()

    def test_collector_request_splice_and_duplicate_inventory_fields(self):
        t = self.transport
        for kind in e.TOOLS:
            raw = self.exported.observations[kind]
            other = encode(json.loads(raw) | {"scope_sha256": "f" * 64})
            with patch.dict(t.issued, {"collector." + kind: other}):
                changed = self.exported.observations | {kind: other}
                self.reject(exported=replace(self.exported, observations=changed))
            duplicate = b'{"runner":"runner-a",' + self.inventories[kind][1:]
            with patch.dict(t.issued, {"inventory." + kind: duplicate}):
                self.reject(inventories=self.inventories | {kind: duplicate})
        self.assertEqual(t.calls, 0)

    def test_revocation_and_snapshot_substitution_at_handoff(self):
        t = self.transport

        def change(capture):
            t.issued.pop("inventory.npm")
            return capture

        def revoke(capture):
            t.grant = None
            return capture

        def swap(capture):
            return replace(capture, grant=replace(capture.grant, enrollment="other"))

        def expire(capture):
            t.now = capture.grant.expires_ms
            return capture

        for action in (change, revoke, swap, expire):
            with self.subTest(action=action.__name__), patch.multiple(
                    t, on_claim=action, issued=t.issued.copy(), spent=set(), grant=t.enrolled, now=100_000):
                self.reject(session=self.bridge())
        self.assertEqual(t.calls, 4)

    def test_rebound_truncated_plan_and_external_checks_fail_before_claim(self):
        t = self.transport
        for checks in (self.plan["required_checks"][:-1], self.plan["required_checks"][::-1]):
            raw = encode(self.plan | {"required_checks": checks})
            grant = replace(t.grant, plan_binding=scoped(raw))
            with patch.multiple(t, grant=grant, enrolled=grant):
                self.reject(plan=raw)
        for key in ("security.review", "release.verify"):
            grant = replace(t.grant, check_id=key, components=())
            with patch.multiple(t, grant=grant, enrolled=grant):
                self.reject(check_id=key)
        self.assertEqual(t.calls, 0)

    def test_one_synchronous_delivery_only_and_no_escaped_callback(self):
        t = self.transport
        late = []

        def repeat(capture, receive):
            t.now = 100_015
            self.assertTrue(receive(capture, t.raw, t.evidence))
            self.assertFalse(receive(capture, t.raw, t.evidence))

        def retain(capture, receive):
            late.append(lambda: receive(capture, t.raw, t.evidence))

        with patch.object(t, "claim_and_handoff", side_effect=retain):
            self.reject()
        self.assertFalse(late[0]())
        self.consume.assert_not_called()
        with patch.object(t, "claim_and_handoff", side_effect=repeat):
            self.assertTrue(self.send(session=self.bridge()))
        self.consume.assert_called_once()

    def test_replay_denied_on_each_identifier_even_after_interruption(self):
        t = self.transport
        with patch.object(t, "claim_and_handoff", side_effect=TimeoutError("private")) as claim:
            self.reject()
            for values in ({"run_id": "other", "request_id": "other"},
                           {"challenge": b"x" * 32, "request_id": "other"},
                           {"run_id": "other", "challenge": b"x" * 32}):
                with patch.object(t, "grant", replace(t.enrolled, **values)), \
                        patch.object(t, "authenticate") as verify:
                    self.reject()
                    verify.assert_not_called()
            claim.assert_called_once()

    def test_expired_zero_challenge_nonmonotonic_or_malformed_grant(self):
        t = self.transport
        for values in ({"expires_ms": t.now}, {"issued_ms": t.now + 1}, {"challenge": bytes(32)},
                       {"challenge": b"x"}, {"issued_ms": True}, {"components": ()}):
            grant = replace(t.enrolled, **values)
            with patch.multiple(t, grant=grant, enrolled=grant):
                self.reject()
        t.now -= 1
        self.reject()
        self.assertEqual(t.calls, 0)


if __name__ == "__main__":
    unittest.main()
