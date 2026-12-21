"""Offline compatibility tests across the published Verification v1 boundary.

Every schema, observer and fixture is read from two pinned local Git commits.
Nothing is fetched, no project recipe runs and no evidence or trust is created.
"""

from contextlib import redirect_stderr, redirect_stdout
from copy import deepcopy
from datetime import datetime, timezone
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]

# Published tips under test. Neither commit is part of main.
T199 = "8ad18e999d9be9c2419d7fef612f90dc0089385d"  # contract, schemas and observer
T214 = "c820e9fa85783178b736f0d1445b5deb8f076ad3"  # Council adapter and its fixtures
# Earlier pins that the two READMEs hand to adapters.
ORIGINAL = "fb516678175acd336a089392583cfbe548e165bf"  # first schemas and examples
REVISED = "ec0adaf91420e4d5505d1ad2f23b2d4e550a46d9"  # stricter result and decision
TARGETED = "8190d326fa1348724210f754a79a8094839ee63b"  # contract that T214 names
CORPUS = "c854663466066ce8de079f96677bca77a7033814"  # conformance vectors

V1 = "docs/verification/v1/"
ADAPTER = "scripts/verification/council/"
KINDS = ("plan", "result", "decision")
NOW = datetime(2026, 12, 19, 10, 30, tzinfo=timezone.utc)  # inside every fixture window
REQUIRE = os.environ.get("COUNCIL_COMPAT_REQUIRE") == "1"


class Unavailable(Exception):
    pass


def git(*args):
    """Read local objects only. Argument list, no lazy fetch, prompt or replacement."""
    env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "GIT_NO_LAZY_FETCH": "1",
           "GIT_TERMINAL_PROMPT": "0", "GIT_NO_REPLACE_OBJECTS": "1",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "LC_ALL": "C"}
    try:
        done = subprocess.run(
            ["git", "-c", "safe.directory=" + str(ROOT), "-C", str(ROOT), *args],
            stdin=subprocess.DEVNULL, capture_output=True, timeout=10, env=env)
    except (OSError, subprocess.TimeoutExpired):
        raise Unavailable("Git is unavailable") from None
    if done.returncode:
        raise Unavailable("A pinned Git object is not available locally")
    return done.stdout


def blob(commit, path):
    return git("cat-file", "blob", f"{commit}:{path}")


def names(commit, folder):
    listed = git("ls-tree", "-z", "--name-only", f"{commit}:{folder}").split(b"\0")
    return sorted(name.decode() for name in listed if name.endswith(b".json"))


def mutations(doc, schema):
    """Yield (label, copy) with one mandatory field removed, as the schema requires."""
    for field in schema["required"]:
        changed = deepcopy(doc)
        del changed[field]
        yield field, changed


class Boundary(unittest.TestCase):
    """Loads the published producer once, in a private directory removed afterwards."""

    @classmethod
    def setUpClass(cls):
        try:
            import jsonschema  # noqa: F401  The producer's only dependency.
            for commit in (T199, T214, ORIGINAL, REVISED, TARGETED, CORPUS):
                if git("cat-file", "-t", commit).strip() != b"commit":
                    raise Unavailable("A pin is not a commit")
            files = {name: blob(T199, V1 + name)
                     for name in ("verify.py", *(f"{k}.schema.json" for k in KINDS))}
        except (ImportError, Unavailable) as error:
            reason = ("Needs jsonschema and the two published commits in the local "
                      f"repository ({type(error).__name__}). See README.md.")
            if REQUIRE:
                raise AssertionError(reason) from None
            raise unittest.SkipTest(reason)
        base = "/dev/shm" if os.access("/dev/shm", os.W_OK) else None
        scratch = tempfile.TemporaryDirectory(prefix="council-compat-", dir=base)
        cls.addClassCleanup(scratch.cleanup)
        for name, data in files.items():
            (Path(scratch.name) / name).write_bytes(data)
        spec = importlib.util.spec_from_file_location(
            "council_verification_v1_published", Path(scratch.name) / "verify.py")
        cls.v = importlib.util.module_from_spec(spec)
        with patch.object(sys, "dont_write_bytecode", True):
            spec.loader.exec_module(cls.v)
        cls.schemas = {kind: json.loads(files[f"{kind}.schema.json"]) for kind in KINDS}
        cls.plan = cls.v.decode(blob(T214, ADAPTER + "examples/plan.json"))
        cls.ids = [check["check_id"] for check in cls.plan["required_checks"]]

    def invalid(self, kind, doc):
        with self.assertRaises(self.v.Invalid):
            self.v.validate(kind, doc)

    def decide(self, plan, results=()):
        decision = self.v.evaluate(plan, list(results), now=NOW)
        self.v.validate("decision", decision)
        return decision

    def result(self, check_id):
        """The published example result, rebound to one real adapter check.

        It is synthetic and unauthenticated. Only its wire shape is exercised.
        """
        check = next(c for c in self.plan["required_checks"] if c["check_id"] == check_id)
        doc = self.v.decode(blob(T199, V1 + "examples/result.json"))
        doc.update({key: self.plan[key] for key in self.v.IDENTITY})
        doc.update({key: check[key] for key in
                    ("check_id", "input_fingerprint", "recipe_version", "platform")})
        self.v.validate("result", doc)
        return doc


class PublishedPins(Boundary):
    def test_adapter_target_matches_the_published_contract(self):
        # T214 names 8190d326. The published tip must still serve the same schemas.
        for kind in KINDS:
            path = f"{V1}{kind}.schema.json"
            tip = git("rev-parse", f"{T199}:{path}")
            for pin in (TARGETED, CORPUS, REVISED):
                with self.subTest(kind=kind, pin=pin):
                    self.assertEqual(git("rev-parse", f"{pin}:{path}"), tip)
        self.assertEqual(git("rev-parse", f"{ORIGINAL}:{V1}plan.schema.json"),
                         git("rev-parse", f"{T199}:{V1}plan.schema.json"))
        readme = blob(T214, ADAPTER + "README.md").decode()
        self.assertIn(TARGETED, readme)
        vectors = self.v.decode(blob(T199, V1 + "conformance/vectors.json"))
        self.assertEqual(vectors["contract_commit"], TARGETED)

    def test_every_revision_declares_the_same_identity_and_fields(self):
        for kind in KINDS:
            tip = self.schemas[kind]
            old = json.loads(blob(ORIGINAL, f"{V1}{kind}.schema.json"))
            with self.subTest(kind=kind):
                self.assertEqual(tip["$id"], f"urn:council:verification:v1:{kind}")
                self.assertEqual(old["$id"], tip["$id"])
                self.assertEqual(tip["properties"]["schema_version"],
                                 {"type": "integer", "const": 1})
                self.assertEqual(old["properties"]["schema_version"],
                                 tip["properties"]["schema_version"])
                self.assertIs(tip["additionalProperties"], False)
                # No field became mandatory, optional or new between revisions.
                self.assertEqual(old["required"], tip["required"])
                self.assertEqual(sorted(old["properties"]), sorted(tip["properties"]))
                self.assertEqual(sorted(tip["properties"]), sorted(tip["required"]))


class SchemaRevisions(Boundary):
    """Documents published under one revision, read with the other."""

    def corpus(self):
        docs = [("plan", "examples/plan.json"), ("result", "examples/result.json"),
                ("decision", "examples/decision.json"), ("plan", "mock/plan.json")]
        for kind in KINDS:
            folder = f"conformance/{kind}s"
            docs += [(kind, f"{folder}/{name}") for name in names(T199, V1 + folder)]
        return [(kind, path, self.v.decode(blob(T199, V1 + path))) for kind, path in docs]

    def test_current_documents_remain_valid_for_an_original_reader(self):
        from jsonschema import Draft202012Validator, FormatChecker
        old = {kind: Draft202012Validator(json.loads(blob(ORIGINAL, f"{V1}{kind}.schema.json")),
                                          format_checker=FormatChecker())
               for kind in KINDS}
        new = self.v.VALIDATORS
        corpus = self.corpus()
        self.assertEqual(sum(kind == "result" for kind, _, _ in corpus), 11)
        narrowed = []
        for kind, path, doc in corpus:
            with self.subTest(path=path):
                if new[kind].is_valid(doc):
                    self.assertTrue(old[kind].is_valid(doc))
                elif old[kind].is_valid(doc):
                    narrowed.append(path)
        # The revision only narrowed v1. This is the one published record that an
        # adapter still holding the original schema accepts and the observer rejects.
        self.assertEqual(narrowed, ["conformance/results/seven-digits.json"])
        self.assertTrue(old["plan"].is_valid(self.plan))
        self.assertTrue(new["plan"].is_valid(self.plan))

    def test_original_reader_needs_the_stricter_rules_for_adapter_records(self):
        from jsonschema import Draft202012Validator
        old = Draft202012Validator(json.loads(blob(ORIGINAL, V1 + "result.schema.json")))
        ready = {**{k: self.plan[k] for k in self.v.IDENTITY}, "status": "ready",
                 "reasons": [], "reused": [], "invalidated": [], "missing": self.ids}
        old_decision = Draft202012Validator(
            json.loads(blob(ORIGINAL, V1 + "decision.schema.json")))
        self.assertTrue(old_decision.is_valid(ready))
        self.invalid("decision", ready)
        base = self.result("rust.lib")
        for label, change in {
            "passed with failure text": {"failure": "redacted"},
            "seven fraction digits": {"valid_until": "2026-12-19T11:00:00.0000001Z"},
            "hour 24": {"valid_until": "2026-12-19T24:00:00Z"},
            "second 60": {"valid_until": "2026-12-19T10:59:60Z"},
        }.items():
            doc = base | change
            with self.subTest(label=label):
                self.assertTrue(old.is_valid(doc))
                self.invalid("result", doc)
                decision = self.decide(self.plan, [doc])
                self.assertEqual(decision["status"], "requires_verification")
                self.assertEqual((decision["reused"], decision["invalidated"],
                                  decision["missing"]), ([], self.ids, []))


class AdapterPlan(Boundary):
    """The adapter's published plan, consumed by the published observer."""

    def test_plan_is_accepted_and_grants_nothing(self):
        self.v.validate("plan", self.plan)
        self.assertEqual(len(self.ids), 10)
        self.assertEqual(self.plan["exclusions"], [])
        expected = {**{k: self.plan[k] for k in self.v.IDENTITY},
                    "status": "requires_verification", "reasons": ["No result"],
                    "reused": [], "invalidated": [], "missing": self.ids}
        self.assertEqual(self.decide(self.plan), expected)
        # Well-formed results for every check still confer no trust.
        full = self.decide(self.plan, [self.result(cid) for cid in self.ids])
        self.assertEqual(full, expected | {"reasons": ["No independent executor attestation"]})

    def test_published_cli_reads_the_adapter_plan_bytes(self):
        raw = blob(T214, ADAPTER + "examples/plan.json")
        out, err = io.StringIO(), io.StringIO()
        with patch("pathlib.Path.read_bytes", return_value=raw), \
                redirect_stdout(out), redirect_stderr(err):
            self.assertEqual(self.v.main(["validate", "plan", "adapter-plan"]), 0)
            self.assertEqual(self.v.main(["decide", "adapter-plan"]), 0)
        decision = self.v.decode(out.getvalue().encode())
        self.v.validate("decision", decision)
        self.assertEqual((decision["status"], decision["missing"]),
                         ("requires_verification", self.ids))
        self.assertEqual(err.getvalue(), "")

    def test_adapter_emits_exactly_the_mandatory_fields(self):
        schema = self.schemas["plan"]
        self.assertEqual(sorted(self.plan), sorted(schema["required"]))
        for check in self.plan["required_checks"]:
            self.assertEqual(sorted(check), sorted(schema["$defs"]["check"]["required"]))

    def test_each_omitted_mandatory_field_stops_the_plan(self):
        schema = self.schemas["plan"]
        broken = list(mutations(self.plan, schema))
        for index, check in enumerate(self.plan["required_checks"]):
            for field, changed in mutations(check, schema["$defs"]["check"]):
                plan = deepcopy(self.plan)
                plan["required_checks"][index] = changed
                broken.append((f"{check['check_id']}.{field}", plan))
        self.assertEqual(len(broken), 8 + 10 * 7)
        for label, plan in broken:
            with self.subTest(omitted=label):
                self.invalid("plan", plan)
                out = io.StringIO()
                raw = json.dumps(plan).encode()
                with patch("pathlib.Path.read_bytes", return_value=raw), \
                        redirect_stdout(out), redirect_stderr(io.StringIO()):
                    self.assertEqual(self.v.main(["decide", "incomplete"]), 2)
                self.assertEqual(out.getvalue(), "")

    def test_exclusions_need_both_fields(self):
        # The pinned adapter plan excludes nothing. Its real last check stands in.
        moved = self.plan["required_checks"][-1]["check_id"]
        self.assertEqual(moved, "release.verify")
        plan = dict(self.plan, required_checks=self.plan["required_checks"][:-1],
                    exclusions=[{"check_id": moved, "reason": "Outside this selection"}])
        self.v.validate("plan", plan)
        exclusion = self.schemas["plan"]["$defs"]["exclusion"]
        for field, changed in mutations(plan["exclusions"][0], exclusion):
            with self.subTest(omitted=field):
                self.invalid("plan", plan | {"exclusions": [changed]})

    def test_dropping_or_excluding_a_prerequisite_blocks(self):
        needed = {dep for check in self.plan["required_checks"] for dep in check["dependencies"]}
        self.assertIn("remote.dispatch", needed)
        for cid in sorted(needed):
            kept = [c for c in self.plan["required_checks"] if c["check_id"] != cid]
            for label, plan in (
                ("dropped", self.plan | {"required_checks": kept}),
                ("excluded", self.plan | {"required_checks": kept, "exclusions": [
                    {"check_id": cid, "reason": "Moved to complete the plan"}]}),
            ):
                with self.subTest(check=cid, change=label):
                    self.invalid("plan", plan)
                    decision = self.decide(plan)
                    self.assertEqual(decision["status"], "blocked")
                    self.assertEqual(decision["reused"], [])


class Versions(Boundary):
    UNKNOWN = (0, 2, -1, 10, "1", "v1", True, None, [1], {"major": 1})

    def test_unknown_plan_versions_are_never_read_as_v1(self):
        for value in self.UNKNOWN:
            with self.subTest(version=value):
                self.invalid("plan", self.plan | {"schema_version": value})
        raw = blob(T214, ADAPTER + "examples/plan.json")
        self.assertEqual(raw.count(b'"schema_version": 1,'), 1)
        for text in (b"2", b"1.0", b"1e0", b'"1"', b"01", b"true"):
            wire = raw.replace(b'"schema_version": 1,', b'"schema_version": ' + text + b",")
            out = io.StringIO()
            with self.subTest(wire=text), patch("pathlib.Path.read_bytes", return_value=wire), \
                    redirect_stdout(out), redirect_stderr(io.StringIO()):
                self.assertEqual(self.v.main(["validate", "plan", "future"]), 2)
                self.assertEqual(self.v.main(["decide", "future"]), 2)
                self.assertEqual(out.getvalue(), "")

    def test_unknown_result_version_invalidates_the_whole_batch(self):
        good = self.result("remote.dispatch")
        clean = self.decide(self.plan, [good])
        self.assertEqual((clean["invalidated"], clean["missing"]), ([], self.ids))
        for value in self.UNKNOWN:
            future = self.result("rust.lib") | {"schema_version": value}
            for batch in ([good, future], [future, good]):
                with self.subTest(version=value, first=batch[0]["check_id"]):
                    self.invalid("result", future)
                    decision = self.decide(self.plan, batch)
                    self.assertEqual(decision["status"], "requires_verification")
                    self.assertEqual((decision["reused"], decision["invalidated"],
                                      decision["missing"]), ([], self.ids, []))

    def test_result_cannot_claim_a_different_plan_version_or_identity(self):
        # A v1 result whose plan identity differs is unusable even before trust.
        for field in self.v.IDENTITY[1:]:
            other = "sha256:" + "2" * 64 if field == "policy_revision" else "d" * 40
            doc = self.result("remote.dispatch") | {field: other}
            self.v.validate("result", doc)
            with self.subTest(field=field):
                decision = self.decide(self.plan, [doc])
                self.assertEqual(decision["invalidated"], ["remote.dispatch"])
                self.assertEqual(decision["status"], "requires_verification")

    def test_adapter_local_documents_are_outside_v1(self):
        # These carry their own contract names such as council.shadow.v1.
        local = [name for name in names(T214, ADAPTER + "examples") if name != "plan.json"]
        self.assertEqual(local, ["deferred.json", "pr4-checks.json", "pr5-input.json",
                                 "pr5-output.json", "t208-input.json", "t208-output.json"])
        for name in local:
            doc = self.v.decode(blob(T214, ADAPTER + "examples/" + name))
            for kind in KINDS:
                with self.subTest(name=name, kind=kind):
                    self.invalid(kind, doc)
            if isinstance(doc, dict):  # pr4-checks.json is a bare list
                self.assertNotIn("schema_version", doc)
                embedded = [doc.get("plan"), (doc.get("shadow") or {}).get("plan")]
                self.assertEqual([p for p in embedded if p is not None], [], name)
        # A deferral must not become a plan by adding the version alone.
        deferred = self.v.decode(blob(T214, ADAPTER + "examples/deferred.json"))
        self.assertEqual(deferred["required_checks"], self.ids)
        self.invalid("plan", deferred | {"schema_version": 1})


class ResultFields(Boundary):
    def test_each_omitted_mandatory_result_field_invalidates_the_batch(self):
        schema = self.schemas["result"]
        base = self.result("frontend.build")
        broken = list(mutations(base, schema))
        for name in ("actual_inputs", "provenance"):
            section = "inputs" if name == "actual_inputs" else name
            for field, changed in mutations(base[name], schema["$defs"][section]):
                broken.append((f"{name}.{field}", base | {name: changed}))
        self.assertEqual(len(broken), 18 + 6 + 2)
        good = self.result("frontend.check")
        for label, doc in broken:
            with self.subTest(omitted=label):
                self.invalid("result", doc)
                decision = self.decide(self.plan, [good, doc])
                self.assertEqual(decision["status"], "requires_verification")
                self.assertEqual((decision["reused"], decision["invalidated"],
                                  decision["missing"]), ([], self.ids, []))

    def test_artifact_records_need_every_field(self):
        # The adapter requires frontend.dist. Describe it with the published mock record.
        check = next(c for c in self.plan["required_checks"] if c["check_id"] == "frontend.build")
        self.assertEqual(check["required_artifacts"], ["frontend.dist"])
        record = self.v.decode(blob(T199, V1 + "conformance/results/build.json"))["artifacts"][0]
        record = record | {"id": "frontend.dist"}
        base = self.result("frontend.build") | {"artifacts": [record]}
        self.v.validate("result", base)
        for field, changed in mutations(record, self.schemas["result"]["$defs"]["artifact"]):
            with self.subTest(omitted=field):
                self.invalid("result", base | {"artifacts": [changed]})

    def test_each_omitted_mandatory_decision_field_is_rejected(self):
        decision = self.decide(self.plan)
        for field, changed in mutations(decision, self.schemas["decision"]):
            with self.subTest(omitted=field):
                self.invalid("decision", changed)
        for value in Versions.UNKNOWN:
            with self.subTest(version=value):
                self.invalid("decision", decision | {"schema_version": value})


if __name__ == "__main__":
    unittest.main()
