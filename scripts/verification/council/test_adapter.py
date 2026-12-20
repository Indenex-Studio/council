"""Bounded offline tests on local Studio history and in-memory snapshots."""

from contextlib import redirect_stderr, redirect_stdout
from dataclasses import replace
import hashlib
import io
import json
from pathlib import Path
import statistics
import sys
import time
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE))
import adapter as a


BASE = "7c9a3479147d88c45d78f40d99be3422bbfe44b5"
HEAD = "5d08f5ff7a878800d5ebf2ef093b08dcb53c5abd"
MERGE = "6100034d5ae56d49ed46d9d32964db4b0dc84d05"
TREE = "4f58fd8f745d31bcc8086fc4d0a20f295fa390f5"
ANCESTOR = "6e9e121435fa98126f341ca1e4dcf2f07d52d0b8"
T199 = "8190d326fa1348724210f754a79a8094839ee63b"
ALL = set(a.RECIPES)
# Linear Ask UI change including its mounted test, from Studio history.
UI_HEAD = "67c8cb6546f8c47b4c832d4aaa2aa53fd54fbf17"
UI = {"base": "5b401fa4319ff06df166abde5acfbee4d8d5ce5e",
      "head": UI_HEAD, "candidate": UI_HEAD}


def fixture(name):
    return a.digest({"fixture": "council-pr3", "input": name})


PINS = {"base": BASE, "head": HEAD, "candidate": MERGE, "policy-revision": fixture("policy"),
        **{key: fixture(key) for key in a.PROFILE_KEYS}}


def blob_entry(text):
    data = text.encode()
    oid = hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()
    return b"100644 blob " + oid.encode()


def invoke(*args):
    out, err = io.StringIO(), io.StringIO()
    with redirect_stdout(out), redirect_stderr(err):
        code = a.main(list(args))
    return code, out.getvalue(), err.getvalue()


def observe(command="plan", **changes):
    flags = [arg for key, value in (PINS | changes).items()
             if value is not None for arg in ("--" + key, value)]
    return invoke(command, "--repo", str(ROOT), *flags)


def fingerprints(plan):
    return {c["check_id"]: c["input_fingerprint"] for c in plan["required_checks"]}


class Selection(unittest.TestCase):
    def test_areas_and_dependency_closure(self):
        backend = {"remote.dispatch", "rust.lib", "rust.integration", "security.review"}
        client = {"frontend.check", "frontend.test", "security.review"}
        native = {"native.build", "frontend.check", "frontend.test", "rust.lib",
                  "remote.dispatch", "security.review"}
        cases = {
            "README.md": ALL,
            "docs/samples/claude-chat.jsonl": backend,
            "src-tauri/tests/fakes/fake_gh.sh": backend,
            "src/lib/chat.mounted.test.ts": client,
            "src/views/Ask.svelte": native | {"frontend.build"},
            "src-tauri/src/chats.rs": native | backend,
            "src-tauri/src/store/schema.rs": ALL - {"release.verify"},
        }
        for path, expected in cases.items():
            with self.subTest(path=path):
                reasons = a.select_checks({path})
                self.assertEqual(set(reasons), expected)
                for name, reason in reasons.items():
                    self.assertTrue(reason)
                    self.assertLessEqual(set(a.RECIPES[name].dependencies), expected)
        combined = a.select_checks({"src/lib/csv.test.ts", "src-tauri/tests/devices.rs"})
        self.assertEqual(set(combined), backend | client)

    def test_full_on_packaging_policy_and_uncertainty(self):
        for path in (*a.REMOTE, "src-tauri/tauri.conf.json", "src-tauri/capabilities/main.json",
                     "src-tauri/build.rs", "src-tauri/Cargo.toml", "src-tauri/Cargo.lock",
                     "package-lock.json", "vite.config.ts", "src-tauri/src/updater.rs",
                     "src/lib/api.svelte.ts", "src/lib/devmock.ts", "src/views/Settings.svelte",
                     "src-tauri/src/settings.rs", "src-tauri/src/mcp/tools.rs",
                     "scripts/release.sh", ".github/workflows/release.yml", "unknown.file",
                     "src-tauri/src/projects/routine.rs", "src-tauri/src/projects/worker.rs",
                     "src-tauri/src/remote/mod.rs", "src-tauri/src/store/signoff.rs",
                     "src/lib/remote.svelte.ts", "src/lib/Markdown.svelte",
                     "docs/verification/v1/verify.py", "docs/AGENTS.md",
                     "scripts/verification/council/adapter.py", "src-tauri/src/remote/foo.bin"):
            with self.subTest(path=path):
                self.assertEqual(set(a.select_checks({path})), ALL)
        self.assertEqual(set(a.select_checks(set())), ALL)

    def test_recipes_are_descriptions(self):
        with patch.object(a.subprocess, "Popen", side_effect=AssertionError):
            code, stdout, stderr = invoke("recipes")
        self.assertEqual((code, stderr), (0, ""))
        recipes = json.loads(stdout)
        self.assertEqual(set(recipes), ALL)
        self.assertEqual(recipes["remote.dispatch"]["argv"][-1], "--check")
        self.assertIn("--no-bundle", recipes["native.build"]["argv"])
        self.assertEqual(recipes["store.migrations"]["argv"][-1], "store::schema::tests")
        seen = set()
        for name, recipe in recipes.items():
            self.assertLessEqual(set(recipe["dependencies"]), seen)
            self.assertTrue(recipe["inputs"])
            self.assertEqual(recipe["platform"], "linux-x86_64")
            if name in ("security.review", "release.verify"):
                self.assertIsNone(recipe["argv"])
                self.assertTrue(recipe["required_artifacts"])
            else:
                self.assertIsInstance(recipe["argv"], list)
                self.assertNotIn("--ignored", recipe["argv"])
            seen.add(name)

    def test_six_input_binding_and_gate_propagation(self):
        source = {"base": BASE, "head": HEAD, "candidate": MERGE, "git_tree": TREE}
        policy = fixture("policy")
        profile = {key: fixture(key) for key in a.PROFILE_KEYS}

        def inputs(name, **gates):
            return a.inputs_for(name, source, policy, profile, gates)

        original = inputs("remote.dispatch")
        self.assertEqual(set(original), {"source_tree", "dependencies", "environment",
                                         "toolchain", "flags", "recipe"})
        gate = a.digest(original)
        consumer = inputs("rust.lib", **{"remote.dispatch": gate})
        changed = replace(a.RECIPES["remote.dispatch"], recipe_version="2")
        with patch.dict(a.RECIPES, {"remote.dispatch": changed}):
            new_gate = a.digest(inputs("remote.dispatch"))
            self.assertNotEqual(gate, new_gate)
            updated = inputs("rust.lib", **{"remote.dispatch": new_gate})
            self.assertNotEqual(consumer["dependencies"], updated["dependencies"])
        artifact_gate = replace(changed, required_artifacts=("generated",))
        with patch.dict(a.RECIPES, {"remote.dispatch": artifact_gate}):
            with self.assertRaises(a.Deferred):
                inputs("rust.lib", **{"remote.dispatch": gate})


class Planner(unittest.TestCase):
    def successful(self, **changes):
        code, stdout, stderr = observe(**changes)
        self.assertEqual((code, stderr), (0, ""))
        plan = json.loads(stdout)
        required = fingerprints(plan)
        excluded = {e["check_id"] for e in plan["exclusions"] if e["reason"]}
        self.assertEqual(len(required), len(plan["required_checks"]))
        self.assertEqual(len(excluded), len(plan["exclusions"]))
        self.assertFalse(required.keys() & excluded)
        self.assertEqual(required.keys() | excluded, ALL)
        return plan

    def deferred(self, **changes):
        code, stdout, stderr = observe(**changes)
        self.assertEqual((code, stdout), (2, ""))
        info = json.loads(stderr)
        self.assertTrue(info["deferred"])
        self.assertEqual(set(info["required_checks"]), ALL)
        return info

    def test_pr3_commit_tree_and_deferral_fixtures(self):
        plan = self.successful()
        self.assertEqual(plan, json.loads((HERE / "examples/plan.json").read_bytes()))
        self.assertEqual(set(fingerprints(plan)), ALL)
        self.assertEqual(plan["policy_revision"], fixture("policy"))
        self.assertEqual(self.deferred(candidate=None),
                         json.loads((HERE / "examples/deferred.json").read_bytes()))
        tree_plan = self.successful(candidate=TREE)
        self.assertEqual(tree_plan["integration_candidate"], TREE)
        self.assertEqual(set(fingerprints(tree_plan)), ALL)
        self.assertTrue(set(fingerprints(plan).values()).isdisjoint(fingerprints(tree_plan).values()))

    def test_incomplete_or_unrelated_objects(self):
        for pin in ("HEAD", HEAD[:7], "0" * 40, "a" * 64, "--help", HEAD.upper(),
                    HEAD, BASE, "f" * 40, "6b002d0979d14d424160387f7c2c129e4acd9691"):
            with self.subTest(candidate=pin):
                self.deferred(candidate=pin)
        self.deferred(base=TREE)
        self.deferred(base=ANCESTOR)  # wrong merge parents
        self.deferred(head=None)
        self.deferred(base=None)
        self.assertEqual(invoke("plan", "--head", HEAD, "--head", HEAD)[0:2], (2, ""))

    def test_profile_is_independent_and_required(self):
        original = fingerprints(self.successful())
        for name in ("policy-revision", *a.PROFILE_KEYS):
            with self.subTest(name=name):
                self.deferred(**{name: None})
                self.deferred(**{name: "sha256:" + "0" * 64})
                updated = fingerprints(self.successful(**{name: fixture("different")}))
                self.assertTrue(all(updated[k] != v for k, v in original.items()))
        self.deferred(**{"policy-revision": "local-branch"})

    def test_linear_candidate_and_exclusions(self):
        plan = self.successful(**UI)
        self.assertEqual(set(fingerprints(plan)), set(a.select_checks({"src/views/Ask.svelte"})))
        self.assertTrue(plan["exclusions"])

    def test_candidate_cannot_remove_proposal_or_supply_policy(self):
        # Use real IDs with in-memory ls-tree records for simulated changes.
        real = a.snapshot(ROOT, TREE)

        def entry(path, source=b"README.md", mode=b"100644"):
            oid = real[source].split()[2]
            return mode + b" blob " + oid + b"\t" + path + b"\0"

        test = b"src/lib/csv.test.ts"
        policy = b"scripts/verification/council/adapter.py"
        old = entry(test) + entry(policy)
        proposal = entry(test, b"package.json") + entry(policy)
        trees = {BASE: old, HEAD: proposal, TREE: old}

        def metadata(repo, *args, **kwargs):
            if args[0] == "ls-tree":
                return trees[args[-1]]
            if args[0] == "merge-base":
                return BASE.encode()
            return a_git(repo, *args, **kwargs)

        a_git = a.git
        with patch.object(a, "git", side_effect=metadata):
            plan = self.successful(candidate=TREE)
            self.assertEqual(set(fingerprints(plan)), set(a.select_checks({test.decode()})))
            for candidate in (entry(test) + entry(policy, b"index.html"), entry(test),
                              old + entry(b"README.md"), entry(test, mode=b"100755") + entry(policy),
                              entry(test, mode=b"120000") + entry(policy),
                              old + entry(b"new\nname\xff")):
                trees[TREE] = candidate
                plan = self.successful(candidate=TREE)
                self.assertEqual(plan["policy_revision"], fixture("policy"))
                self.assertEqual(set(fingerprints(plan)), ALL)

    def test_missing_blob_with_complete_history(self):
        # Keep real commits, ancestry, trees and the offline cat-file subprocess.
        # Substitute one nonexistent blob reference in each ls-tree view in turn.
        self.assertEqual(a.git(ROOT, "rev-parse", "--is-shallow-repository"), b"false\n")
        read_snapshot = a.snapshot
        absent = b"100644 blob " + b"f" * 40

        for pin in (BASE, HEAD, ANCESTOR, TREE):
            def incomplete(repo, revision):
                entries = read_snapshot(repo, revision)
                if revision == pin:
                    entries[b"README.md"] = absent
                return entries

            with self.subTest(pin=pin), patch.object(a, "snapshot", incomplete):
                self.assertIn("blob", self.deferred()["reason"])

        # An unchanged, unreadable build hook must also prevent both outputs.
        def unchanged(repo, revision):
            return read_snapshot(repo, revision) | {b"src-tauri/build.rs": absent}

        with patch.object(a, "snapshot", unchanged):
            for command in ("plan", "advisory"):
                code, out, err = observe(command, **UI)
                self.assertEqual((code, out), (2, ""))
                self.assertEqual(set(json.loads(err)["required_checks"]), ALL)

    def test_blob_batch_rejects_incomplete_or_corrupt_content(self):
        entry = blob_entry("one\ntwo\0")
        oid = entry.split()[2]
        views = [{b"a": entry, b"b": entry}]
        header = oid + b" blob 8\n"
        record = header + b"one\ntwo\0\n"
        with patch.object(a, "git", return_value=record):
            a.verify_blobs(ROOT, views, 40)
        for bad in (b"", record[:-1], record + b"extra", header + b"bad data\n",
                    record.replace(b" blob ", b" tree "), oid + b" missing\n"):
            with patch.object(a, "git", return_value=bad), self.assertRaises(a.Deferred):
                a.verify_blobs(ROOT, views, 40)

    def test_only_local_git_is_invoked(self):
        with patch.object(a.subprocess, "Popen", wraps=a.subprocess.Popen) as calls:
            self.successful()
        self.assertTrue(any("--batch" in call.args[0] for call in calls.call_args_list))
        for call in calls.call_args_list:
            command, = call.args
            self.assertEqual(command[0], "git")
            self.assertIn("--no-lazy-fetch", command)
            self.assertIn("--no-replace-objects", command)
            self.assertEqual(call.kwargs["env"]["GIT_ALLOW_PROTOCOL"], "")
            self.assertFalse(call.kwargs.get("shell"))
            self.assertTrue(set(command) & {"rev-parse", "cat-file", "merge-base",
                                            "rev-list", "ls-tree"})

    def test_git_inspection_limits(self):
        with patch.object(a, "select", return_value=([], [], [])):
            self.assertIn("timed out", self.deferred()["reason"])
        with patch.object(a, "git", return_value=b"true\nsha1\n\n"):
            self.assertIn("complete", self.deferred()["reason"])
        with patch.object(a, "git", return_value=b"false\nsha256\n\n"):
            self.assertIn("format", self.deferred()["reason"])

    def test_pinned_schema_when_available(self):
        try:
            from jsonschema import Draft202012Validator
            schema = a.git(ROOT, "show", T199 + ":docs/verification/v1/plan.schema.json")
        except (ImportError, a.Deferred):
            self.skipTest("Optional local T199 object and jsonschema are needed")
        validator = Draft202012Validator(json.loads(schema))
        validator.validate(self.successful())
        validator.validate(self.successful(candidate=TREE))
        validator.validate(self.successful(**UI))


class ShadowInputs(unittest.TestCase):
    def setUp(self):
        self.entries = a.snapshot(ROOT, TREE)
        self.profile = {name: PINS[name] for name in a.PROFILE_KEYS}

    def key(self, entries):
        return a.dispatch_key(ROOT, entries, PINS["policy-revision"], self.profile)

    def report(self, **pins):
        code, out, err = observe("advisory", **pins)
        self.assertEqual((code, err), (0, ""))
        return json.loads(out)

    def test_markdown_content_cannot_establish_an_exemption(self):
        for path in (b"README.md", b"docs/PLAN.md", b"docs/MEETINGS.md", b"docs/cli-notes.md"):
            before = {path: blob_entry("# Overview\n")}
            for text in ("# Revised overview\n", "# Example\n```python\nprint(42)\n```\n",
                         "<script>console.log(42)</script>\n"):
                after = {path: blob_entry(text)}
                with self.subTest(path=path, text=text):
                    self.assertEqual(set(a.select_snapshots([(before, after)])), ALL)

    def test_unchanged_markdown_consumers_do_not_narrow_selection(self):
        for path, source in ((b"src-tauri/build.rs", 'const DOC: &str = include_str!("../README.md");'),
                             (b"src/main.ts", 'import doc from "../README.md?raw"')):
            before = {path: blob_entry(source), b"README.md": blob_entry("First edition.")}
            after = before | {b"README.md": blob_entry("Second edition.")}
            with self.subTest(consumer=path):
                self.assertEqual(set(a.select_snapshots([(before, after)])), ALL)

    def test_prose_controls_and_mixed_changes(self):
        # In-memory Git entries. No commands, embedded code or executable bits.
        old = self.entries | {b"README.md": blob_entry("# Council\n\nCouncil runs on Linux.\n")}
        edit = old | {b"README.md": blob_entry("# Council\n\nCouncil is a Linux desktop app.\n")}
        added = old | {b"docs/overview.md": blob_entry("# Overview\n\nChats belong to projects.\n")}
        self.assertEqual(set(a.select_snapshots([(old, edit)])), ALL)
        # The addition stays mandatory under the structural fallback.
        self.assertEqual(set(a.select_snapshots([(old, added)])), ALL)
        original = self.key(old)
        self.assertIsNotNone(original)
        self.assertEqual(self.key(edit), original)
        self.assertEqual(self.key(added), original)
        for path in (b"package.json", b".github/workflows/release.yml",
                     b"src-tauri/src/projects/routine.rs", b"scripts/verification/policy.py"):
            mixed = edit | {path: edit[b"README.md"]}
            self.assertEqual(set(a.select_snapshots([(old, mixed)])), ALL)
        for path, mode in ((b"README.md", b"100755"), (b"README.md", b"120000"),
                           (b"docs/samples/example.jsonl", b"100755")):
            before = {path: mode + old[b"README.md"][6:]}
            after = {path: mode + edit[b"README.md"][6:]}
            self.assertEqual(set(a.select_snapshots([(before, after)])), ALL)

    def test_exact_aggregate_does_not_follow_component_key(self):
        commit, tree = self.report(), self.report(candidate=TREE)
        self.assertTrue(commit["advisory_only"])
        self.assertEqual(set(commit["required_checks"]), ALL)
        self.assertNotEqual(commit["aggregate"], tree["aggregate"])
        keys = commit["independent_input_keys"]
        self.assertEqual(set(keys), {"remote.dispatch"})
        self.assertEqual(keys, tree["independent_input_keys"])
        for name in ("policy-revision", *a.PROFILE_KEYS):
            altered = self.report(**{name: fixture("different")})
            self.assertNotEqual(altered["independent_input_keys"], keys)
            self.assertNotEqual(altered["aggregate"], commit["aggregate"])
        self.assertEqual(observe("advisory", environment=None)[:2], (2, ""))

    def test_remote_inputs_must_be_complete_and_reviewed(self):
        original = self.key(self.entries)
        self.assertIsNotNone(original)
        other = self.entries[b"README.md"]
        generator, commands, output = (p.encode() for p in a.REMOTE)
        for path in (commands, output):
            changed = self.key(self.entries | {path: other})
            self.assertIsNotNone(changed)
            self.assertNotEqual(changed, original)
        for path in (generator, commands, output):
            missing = self.entries.copy()
            del missing[path]
            self.assertIsNone(self.key(missing))
            self.assertIsNone(self.key(self.entries | {path: b"120000" + other[6:]}))
        self.assertIsNone(self.key(self.entries | {generator: other}))
        self.assertIsNone(self.key(self.entries | {b"src-tauri/.gitattributes": other}))
        changed = replace(a.RECIPES["remote.dispatch"], argv=("python3", "other.py"))
        with patch.dict(a.RECIPES, {"remote.dispatch": changed}):
            self.assertIsNone(self.key(self.entries))

    def test_release_inputs_keep_all_requirements(self):
        # Use real older manifest blobs. The standalone Remote input set is
        # unchanged even though these inputs invalidate build assumptions.
        old = a.snapshot(ROOT, "ea0dd3bcac0f9624b780dae28efd5b1d54af4ef5")
        manifests = (b"package.json", b"package-lock.json", b"src-tauri/Cargo.toml",
                     b"src-tauri/Cargo.lock", b"src-tauri/tauri.conf.json")
        changed = self.entries | {p: old[p] for p in manifests}
        self.assertTrue(all(changed[p] != self.entries[p] for p in manifests))
        self.assertEqual(set(a.select_snapshots([(self.entries, changed)])), ALL)
        self.assertEqual(self.key(self.entries), self.key(changed))

    def test_real_prose_edit(self):
        edit = "77bd4e9b37ce36975ee5af24e943d4e952fdab38"
        report = self.report(base="7e9935325e13cd02dc03faa2890535a3ef5396bb",
                             head=edit, candidate=edit)
        self.assertEqual(set(report["required_checks"]), ALL)
        plan = json.loads(observe(base="7e9935325e13cd02dc03faa2890535a3ef5396bb",
                                  head=edit, candidate=edit)[1])
        self.assertEqual(set(fingerprints(plan)), ALL)
        self.assertEqual(plan["exclusions"], [])

    def test_t199_when_local(self):
        try:
            a.git(ROOT, "cat-file", "-t", T199)
        except a.Deferred:
            self.skipTest("Optional local T199 history is needed")
        report = self.report(base=BASE, head=T199, candidate=T199)
        self.assertEqual(set(report["required_checks"]), ALL)


def measure():
    """Time only local planning with the synthetic profile. No execution."""
    for label, changes in (("pr3", {}), ("linear_ui", UI)):
        samples = []
        for iteration in range(22):
            start = time.perf_counter()
            code, out, err = observe(**changes)
            elapsed = (time.perf_counter() - start) * 1000
            if code or err:
                raise RuntimeError("Expected a complete fixture plan")
            if iteration >= 2:
                samples.append(elapsed)
        print(label, "checks", len(json.loads(out)["required_checks"]),
              "median_ms", round(statistics.median(samples), 2),
              "p95_ms", round(sorted(samples)[18], 2))


if __name__ == "__main__":
    if sys.argv[1:] == ["--measure"]:
        measure()
    else:
        unittest.main()
