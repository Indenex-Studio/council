"""Offline integration with the pinned Studio modules and private RAM-only fixtures."""

from dataclasses import replace
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE))
import exporter as e


T214 = "4b037e809d8513d4c5b19d225e12858a4ce3185a"
T223 = "a1689f48380da228fd17f99fff0199e8115cf6c3"


def setUpModule():
    # Only these reviewed Python blobs from already-cached commits. No checkout,
    # working-tree imports of dependencies, lazy fetch or candidate inspection.
    root = Path(unittest.enterModuleContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
    libs = root / "scripts" / "verification"
    for revision, package, names in (
        (T214, "council", ("adapter", "compare", "shadow", "preflight")),
        (T223, "environment", ("preflight", "suitability", "collector")),
    ):
        dest = libs / package
        dest.mkdir(parents=True)
        for name in names:
            path = f"scripts/verification/{package}/{name}.py"
            raw = subprocess.run(
                ["/usr/bin/git", "--no-replace-objects", "cat-file", "blob", f"{revision}:{path}"],
                cwd=ROOT, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, check=True, timeout=2,
                env={"GIT_NO_LAZY_FETCH": "1", "GIT_CONFIG_NOSYSTEM": "1",
                     "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_ALLOW_PROTOCOL": ""},
            ).stdout
            (dest / (name + ".py")).write_bytes(raw)
    sys.path.insert(0, str(libs))
    global p, collector
    from council import preflight as p
    from environment import collector


def tool_bytes(name):
    return b"synthetic tool only " + name.encode()


def parts():
    return {name: b"synthetic host input " + name.encode() for name in e.MANIFESTS} | {
        "target": b"x86_64-unknown-linux-gnu",
        **{name + ".version": b"1.2.3" for name in e.FILES},
    }


FLAGS = ("--offline", "--locked")


def expected():
    # A fixed independent catalogue. Never approve a digest read from the collector.
    return {
        **{name: p.sha(raw) for name, raw in parts().items()},
        **{name: p.sha(tool_bytes(name)) for name in e.FILES},
        "flags": p.adapter.digest(FLAGS),
    }


class RunnerTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
        self.fd = os.open(self.root, os.O_RDONLY | os.O_DIRECTORY)
        self.addCleanup(os.close, self.fd)
        for name in e.FILES:
            path = self.root / name
            path.write_bytes(tool_bytes(name))
            path.chmod(0o555)
        self.facts = {
            "host_revision": p.HOST_REVISION,
            "host_files": {k: p.sha(k.encode()) for k in ("adapter.py", "compare.py", "shadow.py")},
            "recipe_definitions": p.sha(b"catalogue"),
            "source_tree": p.sha(b"source"),
            "declarations": {k: expected().get(k, p.sha(b"workflow")) for k in p.DECLARATIONS},
        }
        self.setup_scope("runner-a")

    def setup_scope(self, runner):
        # Same independent in-memory policy lookup as T214's SyntheticHost.
        # There is deliberately no issuer for runner observations.
        host = p.Host("project", "test-domain", runner, "snap-1", 7, 100, 10, {}, None, None)
        policy = p.Record(p.binding(host, self.facts, "policy_revision", None), 93, 125,
                          b"synthetic released policy")
        self.policy = p.sha(policy.manifest)
        self.host = replace(host, records={"policy_revision": policy},
                            verify_policy={policy: self.policy}.get, verify_runner=Mock(return_value=None))
        ctx = e.Context(host.project, host.trust_domain, runner, host.snapshot,
                        host.head_generation, "x86_64-unknown-linux-gnu", self.policy)
        self.profile = e.Profile(ctx, 90, 120, tuple(expected().items()))
        self.snapshot = e.Snapshot(ctx, "test-1", 96, 115, parts(), FLAGS)
        self.grants = self.fixture_grants()

    def fixture_grants(self):
        scopes = e.scopes(p, collector, self.host, self.facts, self.profile, self.snapshot.request_id)
        result = {}
        for kind, scope in scopes.items():
            tools = {k: collector.ToolPin(self.root / k, self.fd, expected()[k][7:])
                     for k in collector.TOOL_NAMES[kind]}
            result[kind] = collector.Approval(scope, 95, 110 if kind == "rust" else 112, tools)
        return result

    def observe(self, **changes):
        args = dict(host=self.host, facts=self.facts, profile=self.profile, snapshot=self.snapshot,
                    approvals=self.grants, clock=lambda: 100)
        with patch("subprocess.Popen") as launch, patch("os.system") as system:
            result = e.export(p, collector, **(args | changes))
            launch.assert_not_called()
            system.assert_not_called()
        self.host.verify_runner.assert_not_called()
        return result

    def rejected(self, **changes):
        result = self.observe(**changes)
        self.assertEqual((result.records, result.observations), ({}, {}))
        self.assertTrue(result.gaps)
        self.assertNotIn("private", repr(result))
        return result.gaps

    def test_exact_t214_records_and_unsigned_boundary(self):
        result = self.observe()
        self.assertEqual(result.gaps, e.GAPS)
        self.assertEqual(set(result.records), set(p.adapter.PROFILE_KEYS))
        self.assertEqual(set(self.host.records), {"policy_revision"})
        self.assertEqual(set(result.observations), {"rust", "npm"})
        for kind, raw in result.observations.items():
            self.assertIs(type(raw), bytes)
            self.assertEqual(set(json.loads(raw)["tools"]), set(collector.TOOL_NAMES[kind]))
        for key, record in result.records.items():
            self.assertIs(type(record), p.Record)
            self.assertEqual(record.binding, p.binding(self.host, self.facts, key, self.policy))
            self.assertEqual((record.observed_at, record.expires_at), (96, 110))
            self.assertTrue(0 < len(record.manifest) <= e.MIB)
            doc = json.loads(record.manifest)
            self.assertEqual(doc["input"], key)
            self.assertEqual(doc["measured"], {k: expected()[k] for k in e.GROUPS[key]})
            for private in (bytes(self.root), b"test-domain", b"runner-a", b"synthetic", b"--locked"):
                self.assertNotIn(private, record.manifest)
        host = replace(self.host, records=self.host.records | result.records)
        pins, states = p.control_inputs(host, self.facts)
        self.assertEqual(pins, {"policy_revision": self.policy})
        for key in result.records:
            self.assertEqual(states[key], "unverified")

    def test_fresh_request_changes_provenance_not_content(self):
        first = self.observe()
        self.snapshot = replace(self.snapshot, request_id="test-2", observed_at=97)
        self.rejected()
        self.grants = self.fixture_grants()
        other = self.observe(clock=lambda: 101)
        self.assertEqual(len(other.records), 3)
        self.assertNotEqual(first.observations, other.observations)
        for key, record in first.records.items():
            self.assertEqual(record.manifest, other.records[key].manifest)
            self.assertEqual(other.records[key].observed_at, 97)

    def test_effective_flag_order_locks_and_installed_content(self):
        with patch.object(collector, "collect") as collect:
            for flags in (FLAGS[::-1], FLAGS + ("--other",), (), "--private"):
                self.rejected(snapshot=replace(self.snapshot, flags=flags))
            for name in e.MANIFESTS:
                with self.subTest(name=name):
                    data = self.snapshot.manifests | {name: b"private change"}
                    self.rejected(snapshot=replace(self.snapshot, manifests=data))
                    self.rejected(snapshot=replace(self.snapshot, manifests={
                        k: v for k, v in parts().items() if k != name
                    }))
            collect.assert_not_called()

    def test_newly_enrolled_flags_change_the_content_fingerprints(self):
        first = self.observe()
        flags = FLAGS[::-1]
        self.snapshot = replace(self.snapshot, flags=flags)
        pins = tuple((expected() | {"flags": p.adapter.digest(flags)}).items())
        self.profile = replace(self.profile, pins=pins)
        self.rejected()  # Old grants cannot describe the new profile.
        self.grants = self.fixture_grants()
        second = self.observe()
        for key in e.GROUPS:
            self.assertNotEqual(first.records[key].manifest, second.records[key].manifest)

    def test_changed_lock_cannot_be_hidden_by_new_runner_pins(self):
        for name in ("package-lock.json", "src-tauri/Cargo.lock"):
            new = b"changed"
            pins = tuple((expected() | {name: p.sha(new)}).items())
            profile = replace(self.profile, pins=pins)
            snapshot = replace(self.snapshot, manifests=parts() | {name: new})
            self.assertEqual(self.rejected(profile=profile, snapshot=snapshot), ("declaration_drift",))

    def test_runner_and_context_invalidation(self):
        first = self.observe()
        for field, value in (("project", "other"), ("trust_domain", "other"), ("runner", "runner-b"),
                             ("snapshot", "snap-2"), ("head_generation", 8)):
            self.rejected(host=replace(self.host, **{field: value}))
            ctx = replace(self.snapshot.context, **{field: value})
            self.rejected(snapshot=replace(self.snapshot, context=ctx))
        old = self.grants
        self.setup_scope("runner-b")
        self.rejected(approvals=old)
        second = self.observe()
        self.assertEqual(len(second.records), 3)
        for key, record in first.records.items():
            self.assertNotEqual(record.binding, second.records[key].binding)
            self.assertNotEqual(record.manifest, second.records[key].manifest)

    def test_no_io_without_current_profile_policy_facts_and_enrollment(self):
        with patch.object(collector, "collect") as collect:
            for key in ("host", "profile", "facts", "snapshot", "approvals"):
                self.rejected(**{key: None})
            self.rejected(profile=replace(self.profile, pins=self.profile.pins[:-1]))
            self.rejected(profile=replace(self.profile, pins=list(self.profile.pins)))
            self.rejected(profile=replace(self.profile, expires_at=100))
            self.rejected(facts=self.facts | {"source_tree": p.sha(b"other")})
            self.rejected(host=replace(self.host, records={}))
            self.rejected(host=replace(self.host, verify_policy=None))
            self.rejected(host=replace(self.host, verify_policy=Mock(side_effect=OSError("private"))))
            self.rejected(snapshot=replace(self.snapshot, observed_at=101))
            self.rejected(snapshot=replace(self.snapshot, observed_at=89))
            self.rejected(snapshot=replace(self.snapshot, expires_at=100))
            self.rejected(clock=lambda: True)
            self.rejected(clock=lambda: 99)
            self.rejected(approvals={"rust": self.grants["rust"]})
            collect.assert_not_called()

    def test_tool_file_drift_missing_and_unreadable_are_not_versions(self):
        cargo = self.root / "cargo"
        cargo.chmod(0o755)
        cargo.write_bytes(b"private changed bytes")
        cargo.chmod(0o555)
        self.assertEqual(self.rejected(), ("cargo_changed",))
        cargo.chmod(0o111)
        self.assertEqual(self.rejected(), ("cargo_inaccessible",))
        cargo.unlink()
        self.assertEqual(self.rejected(), ("cargo_absent",))

    def test_profile_window_and_target_cannot_be_replaced(self):
        with patch.object(collector, "collect") as collect:
            for change in ({"valid_from": 91}, {"expires_at": 121}):
                self.rejected(profile=replace(self.profile, **change))
            ctx = replace(self.profile.context, target="aarch64-unknown-linux-gnu")
            data = parts() | {"target": ctx.target.encode()}
            pins = tuple((expected() | {"target": p.sha(data["target"])}).items())
            self.profile = replace(self.profile, context=ctx, pins=pins)
            self.snapshot = replace(self.snapshot, context=ctx, manifests=data)
            self.grants = self.fixture_grants()
            self.assertEqual(self.rejected(), ("unsupported_target",))
            collect.assert_not_called()

    def test_revoke_original_tool_pins_before_the_collector_opens_any_file(self):
        original = collector.collect

        def revoke(*args, **kwargs):
            self.grants["rust"].tools.clear()
            return original(*args, **kwargs)

        with patch.object(collector, "collect", side_effect=revoke), patch("os.open") as opened:
            self.rejected()
            opened.assert_not_called()

    def test_revocation_and_mutation_during_collection(self):
        self.rejected(host=replace(self.host, verify_policy=Mock(side_effect=[self.policy, None])))
        original = collector.collect

        def mutate(*args, **kwargs):
            raw = original(*args, **kwargs)
            self.snapshot.manifests["installed_cargo"] = b"private substitution"
            return raw

        with patch.object(collector, "collect", side_effect=mutate):
            self.rejected()

    def test_malformed_partial_expired_and_substituted_observations(self):
        source = self.observe().observations["rust"]
        for invalid in (source, b"{}", source + b" ", source.replace(b'"observed_at":100',
                        b'"observed_at":100,"observed_at":100'), b"x" * (e.MIB + 1)):
            # The unaltered Rust bytes also fail when replayed as npm.
            with patch.object(collector, "collect", return_value=invalid):
                self.rejected()
        with patch.object(collector, "collect", side_effect=OSError("private")):
            self.rejected()
        ticks = iter([100, 100, 100, 110])
        self.rejected(clock=lambda: next(ticks, 110))


if __name__ == "__main__":
    unittest.main()
