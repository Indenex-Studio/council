"""PR #5 admission using the pinned T217 exporter and synthetic in-memory issuers."""

from dataclasses import replace
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE))
import pr5
import test_adapter
from preflight import sha


T217 = "1ebf8a45d9d6030d57c1700262d967df6f293d5a"
T223 = "a1689f48380da228fd17f99fff0199e8115cf6c3"
POLICY = b"synthetic PR5 policy release"


def export(root, host, facts):
    # Stage only pinned host modules. No imports, scripts or executables from PR #5.
    libs = root / "host/scripts/verification"
    for pin, package, modules in (
        (T217, "runner-measurements", ("exporter",)),
        (T223, "environment", ("collector", "suitability", "preflight")),
    ):
        dest = libs if pin == T217 else libs / package
        dest.mkdir(parents=True)
        for name in modules:
            ref = f"{pin}:scripts/verification/{package}/{name}.py"
            (dest / f"{name}.py").write_bytes(pr5.adapter.git(ROOT, "cat-file", "blob", ref))
    with patch.object(sys, "path", [str(libs), *sys.path]), patch.dict(sys.modules):
        import exporter as e
        from environment import collector

    # T223 reads five inert files in a different private directory. Nothing runs.
    tools = {k: f"fake tool {k}".encode() for k in e.FILES}
    for name, data in tools.items():
        (root / name).write_bytes(data)
        (root / name).chmod(0o555)
    parts = {k: f"synthetic {k}".encode() for k in e.MANIFESTS}
    parts["target"] = b"linux-x86_64"
    for name in e.DECLARATIONS:
        ref = f"{pr5.REQUEST['base_revision']}:{name}"
        parts[name] = pr5.adapter.git(ROOT, "cat-file", "blob", ref)
    flags = ("--offline",)
    pins = {k: sha(data) for k, data in (parts | tools).items()}
    pins["flags"] = pr5.adapter.digest(flags)
    scope = e.Context(host.project, host.trust_domain, host.runner, host.snapshot,
                      host.head_generation, "linux-x86_64", sha(POLICY))
    profile = e.Profile(scope, 90, 120, tuple(pins.items()))
    snapshot = e.Snapshot(scope, "test-request", 96, 115, parts, flags)
    scopes = e.scopes(pr5, collector, host, facts, profile, snapshot.request_id)
    fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
    try:
        grants = {}
        for kind, request in scopes.items():
            files = {k: collector.ToolPin(root / k, fd, pins[k][7:]) for k in e.TOOLS[kind]}
            grants[kind] = collector.Approval(request, 95, 110, files)
        return e.export(pr5, collector, host=host, facts=facts, profile=profile,
                        snapshot=snapshot, approvals=grants, clock=lambda: 100)
    finally:
        os.close(fd)


def fixture():
    facts = pr5.fingerprints(ROOT)
    host = pr5.Host("project", "test-domain", "runner", "snapshot", 7, 100, 10, {}, None, None)
    policy = pr5.Record(pr5.binding(host, facts, "policy_revision", None), 95, 125, POLICY)
    host = replace(host, records={"policy_revision": policy},
                   verify_policy={policy: sha(POLICY)}.get)
    with tempfile.TemporaryDirectory(dir="/dev/shm") as scratch:
        result = export(Path(scratch), host, facts)
    return facts, host, result

# Frozen fixture hashes only. The runner verifier never grants trust by hashing
# whatever bytes it receives. T217 supplies no verifier or pass.
EXPECTED = {
    "environment": "sha256:7f069773c358d7da101ab99bbf7605d4103d3db27e7e5f1d1276abc89e5b8dfe",
    "toolchain": "sha256:51232cbba4d1ec97d961fa557ce3a2fa30598fa3bb8dd65b55d091ab21d03873",
    "dependencies": "sha256:cda515e01e5fea1a227075ca4d64db766eb77706062e24de79b742ed01b922bc",
}


class HostHandoff(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.facts, cls.unsigned, result = fixture()
        cls.records = result.records
        if cls.records.keys() != EXPECTED.keys():
            raise AssertionError(result.gaps)
        approved = {
            pr5.Record(pr5.binding(cls.unsigned, cls.facts, key, sha(POLICY)), 96, 110,
                       record.manifest): EXPECTED[key] for key, record in cls.records.items()
        }
        cls.host = replace(cls.unsigned, verify_runner=approved.get)

    def test_exact_adapter_plan_never_supplies_results(self):
        result = pr5.inventory(ROOT, host=self.host, runner_records=self.records)
        req = pr5.REQUEST
        args = [arg for k, v in EXPECTED.items() for arg in ("--" + k, v)]
        code, out, err = test_adapter.invoke(
            "plan", "--repo", str(ROOT), "--base", req["base_revision"],
            "--head", req["source_revision"], "--candidate", req["integration_candidate"],
            "--policy-revision", sha(POLICY), *args)
        self.assertEqual((code, err), (0, ""))
        report = result["shadow"]
        self.assertEqual(report["plan"], json.loads(out))
        self.assertEqual(report["verified_tree"], req["git_tree"])
        self.assertEqual(report["missing_pins"], [])
        self.assertFalse(report["deferred"])
        self.assertTrue(report["fallback"]["required"])
        self.assertEqual(report["evidence"]["authenticated"], [])
        self.assertEqual(report["evidence"]["missing"], [*pr5.adapter.RECIPES, "security.codeql"])
        self.assertTrue(all(gate["verdict"] == "unknown" for gate in report["required_external_gates"]))
        self.assertEqual(result["next_verification"]["authorized_executions"], [])
        self.assertIsNone(result["codeql"]["verified_outcome"])
        self.assertEqual(set(self.host.records), {"policy_revision"})

    def reject(self, host, records):
        result = pr5.inventory(ROOT, host=host, runner_records=records)
        self.assertIsNone(result["shadow"]["plan"])
        self.assertTrue(result["shadow"]["deferred"])
        self.assertEqual(result["next_verification"]["authenticate_first"],
                         list(pr5.shadow.CONTROL_PINS))

    def test_no_unsigned_partial_swapped_or_worker_inputs(self):
        runner = self.records
        self.reject(self.unsigned, runner)
        self.reject(replace(self.host, verify_policy=None), runner)
        self.reject(self.host, {"environment": runner["environment"]})
        self.reject(self.host, runner | self.host.records)
        self.reject(replace(self.host, records=runner | self.host.records), runner)
        self.reject(self.host, runner | {"toolchain": runner["dependencies"],
                                        "dependencies": runner["toolchain"]})
        self.reject(self.host, runner | {"environment": {"status": "passed", "trusted": True}})
        self.reject({"policy_revision": "candidate", "approved": True}, runner)
        policy = replace(self.host.records["policy_revision"], manifest=b"candidate policy")
        self.reject(replace(self.host, records={"policy_revision": policy}), runner)
        altered = replace(runner["dependencies"], manifest=b"worker claim")
        self.reject(self.host, runner | {"dependencies": altered})

    def test_expiry_and_independent_release(self):
        self.reject(replace(self.host, now=110, max_age=30), self.records)
        self.reject(replace(self.host, head_generation=8), self.records)
        self.reject(replace(self.host, snapshot="other"), self.records)
        different = replace(self.host.records["policy_revision"], manifest=b"other policy")
        self.reject(replace(self.host, records={"policy_revision": different},
                            verify_policy={different: sha(different.manifest)}.get), self.records)

    def test_even_approved_other_requests_cannot_replay(self):
        for target in (pr5.preflight.TARGET,
                       dict(pr5.REQUEST, integration_candidate=pr5.REQUEST["source_revision"]),
                       dict(pr5.REQUEST, git_tree="e" * 40)):
            binding = pr5.preflight.binding(self.host, self.facts, "policy_revision", None,
                                            target=target)
            policy = replace(self.host.records["policy_revision"], binding=binding)
            self.reject(replace(self.host, records={"policy_revision": policy},
                                verify_policy={policy: sha(POLICY)}.get), self.records)

    def test_candidate_control_drift_withholds_every_pin(self):
        git = pr5.adapter.git

        def change(repo, *args, **kwargs):
            data = git(repo, *args, **kwargs)
            if args[:3] == ("ls-tree", "-rz", pr5.REQUEST["integration_candidate"]):
                return data.replace(b"100644", b"100755", 1)
            return data

        with patch.object(pr5.adapter, "git", side_effect=change):
            self.reject(self.host, self.records)


if __name__ == "__main__":
    unittest.main()
